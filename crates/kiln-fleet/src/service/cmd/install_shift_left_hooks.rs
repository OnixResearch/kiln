//! Idempotent ambient shift-left hook installer (`kiln-fleet install-shift-left-hooks`).
//!
//! Atomically installs managed sentinel blocks (`# BEGIN KILN-SHIFT-LEFT-HOOK` ...
//! `# END KILN-SHIFT-LEFT-HOOK`) into:
//! 1. `<repo>/.git/hooks/pre-commit` (mode `0o755`) invoking `kiln-fleet pre-commit-vein-gate`
//!    with closed-loop `--ingest-mneme` rolling playbook persistence; and
//! 2. `<repo>/.kiln/post-edit-vein-guard.sh` (mode `0o755`) providing a `<30ms` agent
//!    post-edit wrapper around `vein guard "$1" --fail-on-weaker-drift --json`.
//!
//! Existing user pre-commit hook logic outside the managed sentinel block is preserved
//! verbatim, and repeated runs are 100% idempotent.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::base::atomic_file::{AtomicPublishSpec, DEFAULT_STAGE_ATTEMPTS, publish_atomic_bytes};

/// Schema identifier for `kiln-fleet install-shift-left-hooks --json` output.
pub const INSTALL_SHIFT_LEFT_HOOKS_SCHEMA_V1: &str = "kiln.install-shift-left-hooks.v1";

/// Schema identifier for `kiln-fleet install-shift-left-hooks --workspace-root ... --json` output.
pub const INSTALL_SHIFT_LEFT_HOOKS_BATCH_SCHEMA_V1: &str = "kiln.install-shift-left-hooks-batch.v1";

/// Schema identifier for `kiln-fleet install-shift-left-hooks --install-git-template --json` output.
pub const INSTALL_GIT_TEMPLATE_SCHEMA_V1: &str = "kiln.install-git-template.v1";

/// Opening sentinel marking the managed shift-left hook block.
pub const SHIFT_LEFT_HOOK_BEGIN_SENTINEL: &str = "# BEGIN KILN-SHIFT-LEFT-HOOK";

/// Closing sentinel marking the managed shift-left hook block.
pub const SHIFT_LEFT_HOOK_END_SENTINEL: &str = "# END KILN-SHIFT-LEFT-HOOK";

const HOOK_FILE_MODE: u32 = 0o755;
const MAX_HOOK_FILE_BYTES: usize = 1024 * 1024;
const MAX_GIT_STATUS_BYTES: usize = 1024 * 1024;
const DEFAULT_KILN_BIN: &str = "kiln-fleet";
const DEFAULT_VEIN_BIN: &str = "vein";
const DEFAULT_PLAYBOOK_STORE_REL: &str = ".kiln/mneme-playbook-store.json";
const DEFAULT_POST_EDIT_GUARD_REL: &str = ".kiln/post-edit-vein-guard.sh";

const INSTALL_HOOKS_USAGE: &str = "usage:
  kiln-fleet install-shift-left-hooks [--repo PATH | --workspace-root DIR | --install-git-template [--template-dir DIR] [--set-global-config]] [--only-clean] [--fleet-index PATH] [--playbook-store PATH] [--vein-bin PATH] [--octet-bin PATH] [--octet-cache-dir PATH] [--kiln-bin PATH] [--dry-run] [--json]";

/// Parsed CLI options for `kiln-fleet install-shift-left-hooks`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstallShiftLeftHooksOptions {
    pub repo: PathBuf,
    pub workspace_root: Option<PathBuf>,
    pub install_git_template: bool,
    pub template_dir: Option<PathBuf>,
    pub set_global_config: bool,
    pub only_clean: bool,
    pub fleet_index: Option<PathBuf>,
    pub playbook_store: Option<PathBuf>,
    pub vein_bin: Option<PathBuf>,
    pub octet_bin: Option<PathBuf>,
    pub octet_cache_dir: Option<PathBuf>,
    pub kiln_bin: Option<PathBuf>,
    pub dry_run: bool,
    pub json: bool,
}

/// Deterministic JSON output emitted by `kiln-fleet install-shift-left-hooks --json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallShiftLeftHooksOutput {
    pub schema: String,
    pub repo: String,
    pub pre_commit_hook: String,
    pub post_edit_hook: String,
    pub dry_run: bool,
    pub changed: bool,
}

/// Deterministic JSON output emitted by `kiln-fleet install-shift-left-hooks --install-git-template --json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallGitTemplateOutput {
    pub schema: String,
    pub template_dir: String,
    pub pre_commit_hook: String,
    pub global_config_updated: bool,
    pub dry_run: bool,
    pub changed: bool,
}

/// Per-repository rollout status in batch `--workspace-root` mode.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchRepoStatus {
    Installed,
    Unchanged,
    SkippedDirty,
    Error,
}

/// Per-repository outcome entry in [`InstallShiftLeftHooksBatchOutput`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchRepoInstallOutcome {
    pub name: String,
    pub repo: String,
    pub status: BatchRepoStatus,
    pub changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pre_commit_hook: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_edit_hook: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Deterministic JSON output emitted by `kiln-fleet install-shift-left-hooks --workspace-root ... --json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallShiftLeftHooksBatchOutput {
    pub schema: String,
    pub workspace_root: String,
    pub dry_run: bool,
    pub only_clean: bool,
    pub total_repos: usize,
    pub installed_count: usize,
    pub unchanged_count: usize,
    pub skipped_count: usize,
    pub error_count: usize,
    pub repos: Vec<BatchRepoInstallOutcome>,
}

/// Entry point wired from `kiln_fleet::cli::dispatch`.
pub(super) fn handle(arguments: &[String]) -> Result<i32, super::args::Usage> {
    if arguments
        .first()
        .is_some_and(|arg| matches!(arg.as_str(), "--help" | "-h" | "help"))
    {
        println!("{INSTALL_HOOKS_USAGE}");
        return Ok(super::EXIT_OK);
    }

    let options = parse_options(arguments)?;
    let mut stdout = std::io::stdout().lock();
    let mut stderr = std::io::stderr().lock();
    Ok(execute(&options, &mut stdout, &mut stderr))
}

fn parse_options(arguments: &[String]) -> Result<InstallShiftLeftHooksOptions, super::args::Usage> {
    let mut repo: Option<PathBuf> = None;
    let mut workspace_root: Option<PathBuf> = None;
    let mut install_git_template = false;
    let mut template_dir: Option<PathBuf> = None;
    let mut set_global_config = false;
    let mut only_clean = false;
    let mut fleet_index: Option<PathBuf> = None;
    let mut playbook_store: Option<PathBuf> = None;
    let mut vein_bin: Option<PathBuf> = None;
    let mut octet_bin: Option<PathBuf> = None;
    let mut octet_cache_dir: Option<PathBuf> = None;
    let mut kiln_bin: Option<PathBuf> = None;
    let mut dry_run = false;
    let mut json = false;

    let mut index = 0usize;
    while let Some(arg) = arguments.get(index) {
        index = index.saturating_add(1);
        match arg.as_str() {
            "--repo" => {
                let value = next_value(arguments, &mut index, "--repo")?;
                if repo.replace(PathBuf::from(value)).is_some() {
                    return Err(super::args::Usage("--repo is repeated".to_owned()));
                }
            }
            "--workspace-root" => {
                let value = next_value(arguments, &mut index, "--workspace-root")?;
                if workspace_root.replace(PathBuf::from(value)).is_some() {
                    return Err(super::args::Usage(
                        "--workspace-root is repeated".to_owned(),
                    ));
                }
            }
            "--install-git-template" => {
                install_git_template = true;
            }
            "--template-dir" => {
                let value = next_value(arguments, &mut index, "--template-dir")?;
                if template_dir.replace(PathBuf::from(value)).is_some() {
                    return Err(super::args::Usage("--template-dir is repeated".to_owned()));
                }
            }
            "--set-global-config" => {
                set_global_config = true;
            }
            "--only-clean" => {
                only_clean = true;
            }
            "--fleet-index" => {
                let value = next_value(arguments, &mut index, "--fleet-index")?;
                if fleet_index.replace(PathBuf::from(value)).is_some() {
                    return Err(super::args::Usage("--fleet-index is repeated".to_owned()));
                }
            }
            "--playbook-store" => {
                let value = next_value(arguments, &mut index, "--playbook-store")?;
                if playbook_store.replace(PathBuf::from(value)).is_some() {
                    return Err(super::args::Usage(
                        "--playbook-store is repeated".to_owned(),
                    ));
                }
            }
            "--vein-bin" => {
                let value = next_value(arguments, &mut index, "--vein-bin")?;
                if vein_bin.replace(PathBuf::from(value)).is_some() {
                    return Err(super::args::Usage("--vein-bin is repeated".to_owned()));
                }
            }
            "--octet-bin" => {
                let value = next_value(arguments, &mut index, "--octet-bin")?;
                if octet_bin.replace(PathBuf::from(value)).is_some() {
                    return Err(super::args::Usage("--octet-bin is repeated".to_owned()));
                }
            }
            "--octet-cache-dir" => {
                let value = next_value(arguments, &mut index, "--octet-cache-dir")?;
                if octet_cache_dir.replace(PathBuf::from(value)).is_some() {
                    return Err(super::args::Usage(
                        "--octet-cache-dir is repeated".to_owned(),
                    ));
                }
            }
            "--kiln-bin" => {
                let value = next_value(arguments, &mut index, "--kiln-bin")?;
                if kiln_bin.replace(PathBuf::from(value)).is_some() {
                    return Err(super::args::Usage("--kiln-bin is repeated".to_owned()));
                }
            }
            "--dry-run" => {
                dry_run = true;
            }
            "--json" => {
                json = true;
            }
            other => {
                return Err(super::args::Usage(format!("unknown argument {other}")));
            }
        }
    }

    if repo.is_some() && workspace_root.is_some() {
        return Err(super::args::Usage(
            "--repo and --workspace-root are mutually exclusive".to_owned(),
        ));
    }
    if install_git_template && (repo.is_some() || workspace_root.is_some()) {
        return Err(super::args::Usage(
            "--install-git-template is mutually exclusive with --repo and --workspace-root"
                .to_owned(),
        ));
    }
    if !install_git_template && (template_dir.is_some() || set_global_config) {
        return Err(super::args::Usage(
            "--template-dir and --set-global-config require --install-git-template".to_owned(),
        ));
    }

    Ok(InstallShiftLeftHooksOptions {
        repo: repo.unwrap_or_else(|| PathBuf::from(".")),
        workspace_root,
        install_git_template,
        template_dir,
        set_global_config,
        only_clean,
        fleet_index,
        playbook_store,
        vein_bin,
        octet_bin,
        octet_cache_dir,
        kiln_bin,
        dry_run,
        json,
    })
}

fn next_value<'a>(
    arguments: &'a [String],
    index: &mut usize,
    flag: &str,
) -> Result<&'a str, super::args::Usage> {
    let value = arguments
        .get(*index)
        .ok_or_else(|| super::args::Usage(format!("{flag} needs a value")))?;
    if value.starts_with("--") {
        return Err(super::args::Usage(format!("{flag} needs a value")));
    }
    *index = index.saturating_add(1);
    Ok(value.as_str())
}

/// Executes the idempotent shift-left hook installation and writes output to `stdout`/`stderr`.
pub fn execute(
    options: &InstallShiftLeftHooksOptions,
    stdout: &mut dyn std::io::Write,
    stderr: &mut dyn std::io::Write,
) -> i32 {
    if options.install_git_template {
        return execute_git_template(options, stdout, stderr);
    }
    if let Some(workspace_root) = options.workspace_root.as_deref() {
        return execute_batch(workspace_root, options, stdout, stderr);
    }

    match install_hooks(options) {
        Ok(output) => {
            if options.json {
                match serde_json::to_string_pretty(&output) {
                    Ok(rendered) => {
                        if writeln!(stdout, "{rendered}").is_err() {
                            return super::EXIT_REFUSED;
                        }
                    }
                    Err(err) => {
                        let _ = writeln!(
                            stderr,
                            "install-shift-left-hooks: failed to render JSON: {err}"
                        );
                        return super::EXIT_REFUSED;
                    }
                }
            } else {
                let status = if output.dry_run {
                    if output.changed {
                        "DRY-RUN (would update)"
                    } else {
                        "DRY-RUN (up-to-date)"
                    }
                } else if output.changed {
                    "INSTALLED"
                } else {
                    "UP-TO-DATE"
                };
                let _ = writeln!(
                    stdout,
                    "install-shift-left-hooks: {status}\n  repo: {}\n  pre-commit: {}\n  post-edit: {}",
                    output.repo, output.pre_commit_hook, output.post_edit_hook
                );
            }
            super::EXIT_OK
        }
        Err(error) => {
            if options.json {
                let payload = serde_json::json!({
                    "schema": INSTALL_SHIFT_LEFT_HOOKS_SCHEMA_V1,
                    "error": error,
                });
                let _ = writeln!(stderr, "{payload}");
            } else {
                let _ = writeln!(stderr, "install-shift-left-hooks: error: {error}");
            }
            super::EXIT_REFUSED
        }
    }
}

fn execute_git_template(
    options: &InstallShiftLeftHooksOptions,
    stdout: &mut dyn std::io::Write,
    stderr: &mut dyn std::io::Write,
) -> i32 {
    match install_git_template(options) {
        Ok(output) => {
            if options.json {
                match serde_json::to_string_pretty(&output) {
                    Ok(rendered) => {
                        if writeln!(stdout, "{rendered}").is_err() {
                            return super::EXIT_REFUSED;
                        }
                    }
                    Err(err) => {
                        let _ = writeln!(
                            stderr,
                            "install-shift-left-hooks: failed to render git-template JSON: {err}"
                        );
                        return super::EXIT_REFUSED;
                    }
                }
            } else {
                let status = if output.dry_run {
                    if output.changed {
                        "DRY-RUN (would update)"
                    } else {
                        "DRY-RUN (up-to-date)"
                    }
                } else if output.changed {
                    "INSTALLED"
                } else {
                    "UP-TO-DATE"
                };
                let _ = writeln!(
                    stdout,
                    "install-shift-left-hooks (git-template): {status}\n  template-dir: {}\n  pre-commit: {}\n  global-config-updated: {}",
                    output.template_dir, output.pre_commit_hook, output.global_config_updated
                );
            }
            super::EXIT_OK
        }
        Err(error) => {
            if options.json {
                let payload = serde_json::json!({
                    "schema": INSTALL_GIT_TEMPLATE_SCHEMA_V1,
                    "error": error,
                });
                let _ = writeln!(stderr, "{payload}");
            } else {
                let _ = writeln!(stderr, "install-shift-left-hooks: error: {error}");
            }
            super::EXIT_REFUSED
        }
    }
}

fn install_git_template(
    options: &InstallShiftLeftHooksOptions,
) -> Result<InstallGitTemplateOutput, String> {
    let template_dir = resolve_template_dir(options.template_dir.as_deref())?;
    let pre_commit_path = template_dir.join("hooks").join("pre-commit");
    let pre_commit_block = render_pre_commit_block(options)?;

    let hook_changed = sync_hook_file(
        &pre_commit_path,
        &pre_commit_block,
        options.dry_run,
        ".kiln-template-pre-commit",
    )?;

    let mut global_config_updated = false;
    if options.set_global_config && !options.dry_run {
        set_global_git_template_dir(&template_dir)?;
        global_config_updated = true;
    }

    Ok(InstallGitTemplateOutput {
        schema: INSTALL_GIT_TEMPLATE_SCHEMA_V1.to_owned(),
        template_dir: template_dir.display().to_string(),
        pre_commit_hook: pre_commit_path.display().to_string(),
        global_config_updated,
        dry_run: options.dry_run,
        changed: hook_changed || global_config_updated,
    })
}

fn resolve_template_dir(explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(dir) = explicit {
        return Ok(dir.to_path_buf());
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME")
        && !xdg.is_empty()
    {
        return Ok(PathBuf::from(xdg).join("kiln").join("git-template"));
    }
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        return Ok(PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("kiln")
            .join("git-template"));
    }
    Err(
        "cannot determine default git template directory: neither --template-dir, XDG_DATA_HOME, nor HOME is set"
            .to_owned(),
    )
}

fn set_global_git_template_dir(template_dir: &Path) -> Result<(), String> {
    let output = std::process::Command::new("git")
        .args(["config", "--global", "init.templateDir"])
        .arg(template_dir)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|err| format!("failed to run git config --global init.templateDir: {err}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "git config --global init.templateDir failed: {}",
            stderr.trim()
        ));
    }
    Ok(())
}

fn execute_batch(
    workspace_root: &Path,
    options: &InstallShiftLeftHooksOptions,
    stdout: &mut dyn std::io::Write,
    stderr: &mut dyn std::io::Write,
) -> i32 {
    match install_hooks_batch(workspace_root, options) {
        Ok(output) => {
            if options.json {
                match serde_json::to_string_pretty(&output) {
                    Ok(rendered) => {
                        if writeln!(stdout, "{rendered}").is_err() {
                            return super::EXIT_REFUSED;
                        }
                    }
                    Err(err) => {
                        let _ = writeln!(
                            stderr,
                            "install-shift-left-hooks: failed to render batch JSON: {err}"
                        );
                        return super::EXIT_REFUSED;
                    }
                }
            } else if write_batch_human_summary(&output, stdout).is_err() {
                return super::EXIT_REFUSED;
            }
            if output.error_count > 0 {
                super::EXIT_REFUSED
            } else {
                super::EXIT_OK
            }
        }
        Err(error) => {
            if options.json {
                let payload = serde_json::json!({
                    "schema": INSTALL_SHIFT_LEFT_HOOKS_BATCH_SCHEMA_V1,
                    "error": error,
                });
                let _ = writeln!(stderr, "{payload}");
            } else {
                let _ = writeln!(stderr, "install-shift-left-hooks: error: {error}");
            }
            super::EXIT_REFUSED
        }
    }
}

fn write_batch_human_summary(
    output: &InstallShiftLeftHooksBatchOutput,
    stdout: &mut dyn std::io::Write,
) -> std::io::Result<()> {
    writeln!(
        stdout,
        "install-shift-left-hooks (batch, dry-run={}, only-clean={}):",
        output.dry_run, output.only_clean
    )?;
    writeln!(stdout, "  workspace: {}", output.workspace_root)?;
    writeln!(
        stdout,
        "  summary: total={} installed={} unchanged={} skipped={} errors={}",
        output.total_repos,
        output.installed_count,
        output.unchanged_count,
        output.skipped_count,
        output.error_count
    )?;
    if output.repos.is_empty() {
        writeln!(stdout, "  (no direct child git repositories found)")?;
        return Ok(());
    }
    let name_width = output
        .repos
        .iter()
        .map(|entry| entry.name.len())
        .max()
        .unwrap_or(4)
        .max(4);
    writeln!(
        stdout,
        "  {:<width$}  {:<13}  DETAIL",
        "REPO",
        "STATUS",
        width = name_width
    )?;
    for entry in &output.repos {
        let status_label = match entry.status {
            BatchRepoStatus::Installed if output.dry_run => "WOULD-INSTALL",
            BatchRepoStatus::Installed => "INSTALLED",
            BatchRepoStatus::Unchanged => "UNCHANGED",
            BatchRepoStatus::SkippedDirty => "SKIPPED-DIRTY",
            BatchRepoStatus::Error => "ERROR",
        };
        let detail = match entry.status {
            BatchRepoStatus::Installed | BatchRepoStatus::Unchanged => {
                ".git/hooks/pre-commit + .kiln/post-edit-vein-guard.sh"
            }
            BatchRepoStatus::SkippedDirty => "dirty working tree",
            BatchRepoStatus::Error => entry.error.as_deref().unwrap_or("unknown error"),
        };
        writeln!(
            stdout,
            "  {:<width$}  {:<13}  {}",
            entry.name,
            status_label,
            detail,
            width = name_width
        )?;
    }
    Ok(())
}

fn install_hooks_batch(
    workspace_root: &Path,
    options: &InstallShiftLeftHooksOptions,
) -> Result<InstallShiftLeftHooksBatchOutput, String> {
    let discovered = discover_workspace_repos(workspace_root)?;
    let mut repos = Vec::with_capacity(discovered.len());
    let mut installed_count = 0usize;
    let mut unchanged_count = 0usize;
    let mut skipped_count = 0usize;
    let mut error_count = 0usize;

    for (name, repo_path) in discovered {
        if options.only_clean {
            match is_git_working_tree_dirty(&repo_path) {
                Ok(true) => {
                    skipped_count = skipped_count.saturating_add(1);
                    repos.push(BatchRepoInstallOutcome {
                        name,
                        repo: repo_path.display().to_string(),
                        status: BatchRepoStatus::SkippedDirty,
                        changed: false,
                        pre_commit_hook: None,
                        post_edit_hook: None,
                        error: None,
                    });
                    continue;
                }
                Ok(false) => {}
                Err(err) => {
                    error_count = error_count.saturating_add(1);
                    repos.push(BatchRepoInstallOutcome {
                        name,
                        repo: repo_path.display().to_string(),
                        status: BatchRepoStatus::Error,
                        changed: false,
                        pre_commit_hook: None,
                        post_edit_hook: None,
                        error: Some(err),
                    });
                    continue;
                }
            }
        }

        let single_options = InstallShiftLeftHooksOptions {
            repo: repo_path.clone(),
            workspace_root: None,
            install_git_template: false,
            template_dir: None,
            set_global_config: false,
            only_clean: false,
            fleet_index: options.fleet_index.clone(),
            playbook_store: options.playbook_store.clone(),
            vein_bin: options.vein_bin.clone(),
            octet_bin: options.octet_bin.clone(),
            octet_cache_dir: options.octet_cache_dir.clone(),
            kiln_bin: options.kiln_bin.clone(),
            dry_run: options.dry_run,
            json: options.json,
        };
        match install_hooks(&single_options) {
            Ok(out) => {
                let status = if out.changed {
                    installed_count = installed_count.saturating_add(1);
                    BatchRepoStatus::Installed
                } else {
                    unchanged_count = unchanged_count.saturating_add(1);
                    BatchRepoStatus::Unchanged
                };
                repos.push(BatchRepoInstallOutcome {
                    name,
                    repo: out.repo,
                    status,
                    changed: out.changed,
                    pre_commit_hook: Some(out.pre_commit_hook),
                    post_edit_hook: Some(out.post_edit_hook),
                    error: None,
                });
            }
            Err(err) => {
                error_count = error_count.saturating_add(1);
                repos.push(BatchRepoInstallOutcome {
                    name,
                    repo: repo_path.display().to_string(),
                    status: BatchRepoStatus::Error,
                    changed: false,
                    pre_commit_hook: None,
                    post_edit_hook: None,
                    error: Some(err),
                });
            }
        }
    }

    Ok(InstallShiftLeftHooksBatchOutput {
        schema: INSTALL_SHIFT_LEFT_HOOKS_BATCH_SCHEMA_V1.to_owned(),
        workspace_root: workspace_root.display().to_string(),
        dry_run: options.dry_run,
        only_clean: options.only_clean,
        total_repos: repos.len(),
        installed_count,
        unchanged_count,
        skipped_count,
        error_count,
        repos,
    })
}

/// Discovers direct child git repositories (`<dir>/<repo>/.git`), skipping hidden
/// directories and symlinks, in deterministic lexicographical order.
pub fn discover_workspace_repos(workspace_root: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let meta = std::fs::metadata(workspace_root).map_err(|err| {
        format!(
            "workspace root {} is not accessible: {err}",
            workspace_root.display()
        )
    })?;
    if !meta.is_dir() {
        return Err(format!(
            "workspace root {} is not a directory",
            workspace_root.display()
        ));
    }

    let entries = std::fs::read_dir(workspace_root).map_err(|err| {
        format!(
            "failed to read workspace root {}: {err}",
            workspace_root.display()
        )
    })?;

    let mut repos = Vec::new();
    for entry_result in entries {
        let entry = entry_result.map_err(|err| {
            format!(
                "failed to enumerate entry in {}: {err}",
                workspace_root.display()
            )
        })?;
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() || !file_type.is_dir() {
            continue;
        }
        let path = entry.path();
        let dot_git = path.join(".git");
        let Ok(git_meta) = std::fs::symlink_metadata(&dot_git) else {
            continue;
        };
        if git_meta.file_type().is_symlink() || (!git_meta.is_dir() && !git_meta.is_file()) {
            continue;
        }
        repos.push((name.to_owned(), path));
    }

    repos.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(repos)
}

fn is_git_working_tree_dirty(repo: &Path) -> Result<bool, String> {
    let output = std::process::Command::new("git")
        .args(["status", "--porcelain=v1", "--untracked-files=all"])
        .current_dir(repo)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|err| format!("failed to run git status in {}: {err}", repo.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "git status failed in {}: {}",
            repo.display(),
            stderr.trim()
        ));
    }
    if output.stdout.len() > MAX_GIT_STATUS_BYTES {
        return Ok(true);
    }
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(porcelain_status_is_dirty(&text))
}

/// Pure helper that decides whether `git status --porcelain=v1 --untracked-files=all`
/// reports user WIP, ignoring untracked managed shift-left hook artifacts under `.kiln/`.
fn porcelain_status_is_dirty(porcelain: &str) -> bool {
    porcelain.lines().any(|line| {
        if line.trim().is_empty() {
            return false;
        }
        if let Some(untracked_path) = line.strip_prefix("?? ") {
            let trimmed = untracked_path.trim();
            if trimmed == DEFAULT_POST_EDIT_GUARD_REL || trimmed == DEFAULT_PLAYBOOK_STORE_REL {
                return false;
            }
        }
        true
    })
}

fn install_hooks(
    options: &InstallShiftLeftHooksOptions,
) -> Result<InstallShiftLeftHooksOutput, String> {
    if !options.repo.exists() {
        return Err(format!(
            "repository path {} does not exist",
            options.repo.display()
        ));
    }

    let pre_commit_path = resolve_pre_commit_hook_path(&options.repo)?;
    let post_edit_path = options.repo.join(".kiln").join("post-edit-vein-guard.sh");

    let pre_commit_block = render_pre_commit_block(options)?;
    let post_edit_block = render_post_edit_block(options)?;

    let pre_commit_changed = sync_hook_file(
        &pre_commit_path,
        &pre_commit_block,
        options.dry_run,
        ".kiln-pre-commit",
    )?;
    let post_edit_changed = sync_hook_file(
        &post_edit_path,
        &post_edit_block,
        options.dry_run,
        ".kiln-post-edit-guard",
    )?;

    Ok(InstallShiftLeftHooksOutput {
        schema: INSTALL_SHIFT_LEFT_HOOKS_SCHEMA_V1.to_owned(),
        repo: options.repo.display().to_string(),
        pre_commit_hook: pre_commit_path.display().to_string(),
        post_edit_hook: post_edit_path.display().to_string(),
        dry_run: options.dry_run,
        changed: pre_commit_changed || post_edit_changed,
    })
}

fn reject_symlink_if_present(path: &Path, label: &str) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            Err(format!("refusing symlink at {label} {}", path.display()))
        }
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!(
            "failed to inspect {label} {}: {err}",
            path.display()
        )),
    }
}

fn is_verified_git_worktree_dir(canon_gitdir: &Path, canon_dot_git_file: &Path) -> bool {
    let Some(parent) = canon_gitdir.parent() else {
        return false;
    };
    if parent.file_name().and_then(|n| n.to_str()) != Some("worktrees") {
        return false;
    }
    let back_pointer = canon_gitdir.join("gitdir");
    if !back_pointer.is_file() {
        return false;
    }
    let Ok(raw_back) = read_bounded_utf8(&back_pointer) else {
        return false;
    };
    let back_trimmed = raw_back.trim();
    if back_trimmed.is_empty() || back_trimmed.contains('\0') {
        return false;
    }
    let back_path = Path::new(back_trimmed);
    let resolved_back = if back_path.is_absolute() {
        back_path.to_path_buf()
    } else {
        canon_gitdir.join(back_path)
    };
    std::fs::canonicalize(&resolved_back).is_ok_and(|canon_back| canon_back == canon_dot_git_file)
}

fn resolve_pre_commit_hook_path(repo: &Path) -> Result<PathBuf, String> {
    let canon_repo = std::fs::canonicalize(repo).map_err(|err| {
        format!(
            "failed to canonicalize repository path {}: {err}",
            repo.display()
        )
    })?;
    let dot_git = repo.join(".git");
    reject_symlink_if_present(&dot_git, ".git")?;

    let gitdir_root = if dot_git.is_file() {
        let canon_dot_git_file = std::fs::canonicalize(&dot_git).map_err(|err| {
            format!(
                "failed to canonicalize .git file {}: {err}",
                dot_git.display()
            )
        })?;
        let raw = read_bounded_utf8(&dot_git)?;
        let Some(gitdir_raw) = raw.lines().find_map(|line| {
            line.trim()
                .strip_prefix("gitdir:")
                .map(str::trim)
                .filter(|path| !path.is_empty())
        }) else {
            return Err(format!(
                ".git file {} missing valid 'gitdir:' entry",
                dot_git.display()
            ));
        };
        if gitdir_raw.contains('\0') || gitdir_raw.chars().any(char::is_control) {
            return Err(format!(
                ".git file {} contains control characters in gitdir",
                dot_git.display()
            ));
        }
        let gitdir = PathBuf::from(gitdir_raw);
        let resolved = if gitdir.is_absolute() {
            gitdir
        } else {
            canon_repo.join(gitdir)
        };
        reject_symlink_if_present(&resolved, "gitdir target")?;
        let canon_gitdir = std::fs::canonicalize(&resolved).map_err(|err| {
            format!(
                "gitdir target {} does not exist or cannot be canonicalized: {err}",
                resolved.display()
            )
        })?;
        if !canon_gitdir.is_dir() {
            return Err(format!(
                "gitdir target {} is not a directory",
                canon_gitdir.display()
            ));
        }
        let confined_in_repo = canon_gitdir.starts_with(&canon_repo);
        let valid_worktree = is_verified_git_worktree_dir(&canon_gitdir, &canon_dot_git_file);
        if !confined_in_repo && !valid_worktree {
            return Err(format!(
                "refusing gitdir '{}' escaping repository root '{}' (not a verified .git/worktrees entry)",
                canon_gitdir.display(),
                canon_repo.display()
            ));
        }
        canon_gitdir
    } else if dot_git.is_dir() {
        let canon_dot_git = std::fs::canonicalize(&dot_git).map_err(|err| {
            format!(
                "failed to canonicalize .git directory {}: {err}",
                dot_git.display()
            )
        })?;
        if !canon_dot_git.starts_with(&canon_repo) {
            return Err(format!(
                "refusing .git directory {} outside repository root {}",
                canon_dot_git.display(),
                canon_repo.display()
            ));
        }
        dot_git
    } else {
        dot_git
    };

    let hooks_dir = gitdir_root.join("hooks");
    reject_symlink_if_present(&hooks_dir, "hooks directory")?;
    let hook_path = hooks_dir.join("pre-commit");
    reject_symlink_if_present(&hook_path, "pre-commit hook")?;
    Ok(hook_path)
}

fn resolve_executable_in_path_env(
    program: &str,
    path_env: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    let env_val = path_env?;
    for dir in std::env::split_paths(env_val) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join(program);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn resolve_effective_vein_bin_with_path(
    options: &InstallShiftLeftHooksOptions,
    path_env: Option<&std::ffi::OsStr>,
) -> Result<Option<PathBuf>, String> {
    if let Some(ref explicit) = options.vein_bin {
        return Ok(Some(explicit.clone()));
    }
    if let Some(found) = resolve_executable_in_path_env(DEFAULT_VEIN_BIN, path_env) {
        return Ok(Some(found));
    }
    if options.octet_bin.is_some() {
        return Ok(None);
    }
    Err(
        "cannot install shift-left hooks: --vein-bin was omitted and 'vein' was not found on PATH; pass --vein-bin PATH or --octet-bin PATH"
            .to_owned(),
    )
}

fn render_pre_commit_block(options: &InstallShiftLeftHooksOptions) -> Result<String, String> {
    let path_env = std::env::var_os("PATH");
    render_pre_commit_block_with_path(options, path_env.as_deref())
}

fn render_pre_commit_block_with_path(
    options: &InstallShiftLeftHooksOptions,
    path_env: Option<&std::ffi::OsStr>,
) -> Result<String, String> {
    let effective_vein_bin = resolve_effective_vein_bin_with_path(options, path_env)?;
    let kiln_bin = options
        .kiln_bin
        .as_deref()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| DEFAULT_KILN_BIN.to_owned());
    let kiln_bin_quoted = shell_single_quote(&kiln_bin)?;

    let store_expr = match options.playbook_store.as_deref() {
        Some(path) => shell_single_quote(&path.display().to_string())?,
        None => format!("\"$REPO_ROOT/{DEFAULT_PLAYBOOK_STORE_REL}\""),
    };

    let fleet_index_flag = match options.fleet_index.as_deref() {
        Some(path) => format!(
            " --fleet-index {}",
            shell_single_quote(&path.display().to_string())?
        ),
        None => String::new(),
    };

    let vein_flag = match effective_vein_bin.as_deref() {
        Some(path) => format!(
            " --vein-bin {}",
            shell_single_quote(&path.display().to_string())?
        ),
        None => String::new(),
    };

    let octet_flag = match options.octet_bin.as_deref() {
        Some(path) => format!(
            " --octet-bin {}",
            shell_single_quote(&path.display().to_string())?
        ),
        None => String::new(),
    };

    let octet_cache_flag = match options.octet_cache_dir.as_deref() {
        Some(path) => format!(
            " --octet-cache-dir {}",
            shell_single_quote(&path.display().to_string())?
        ),
        None => String::new(),
    };

    Ok(format!(
        "{SHIFT_LEFT_HOOK_BEGIN_SENTINEL}\n\
REPO_ROOT=\"$(git rev-parse --show-toplevel 2>/dev/null || pwd)\"\n\
{kiln_bin_quoted} pre-commit-vein-gate --repo \"$REPO_ROOT\" --diff-base HEAD --ingest-mneme {store_expr}{fleet_index_flag}{vein_flag}{octet_flag}{octet_cache_flag} || exit $?\n\
{SHIFT_LEFT_HOOK_END_SENTINEL}"
    ))
}

fn render_post_edit_block(options: &InstallShiftLeftHooksOptions) -> Result<String, String> {
    let path_env = std::env::var_os("PATH");
    let resolved_vein = options
        .vein_bin
        .clone()
        .or_else(|| resolve_executable_in_path_env(DEFAULT_VEIN_BIN, path_env.as_deref()));
    let vein_bin = resolved_vein
        .as_deref()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| DEFAULT_VEIN_BIN.to_owned());
    let vein_bin_quoted = shell_single_quote(&vein_bin)?;

    let fleet_index_line = match options.fleet_index.as_deref() {
        Some(path) => format!(
            "FLEET_INDEX=\"${{VEIN_FLEET_INDEX:-{}}}\"",
            shell_double_quote_inner(&path.display().to_string())?
        ),
        None => "FLEET_INDEX=\"${VEIN_FLEET_INDEX:-}\"".to_owned(),
    };

    Ok(format!(
        "{SHIFT_LEFT_HOOK_BEGIN_SENTINEL}\n\
if [ \"$#\" -lt 1 ] || [ -z \"$1\" ]; then\n\
  echo \"usage: post-edit-vein-guard.sh <file>\" >&2\n\
  exit 2\n\
fi\n\
{fleet_index_line}\n\
if [ -n \"$FLEET_INDEX\" ]; then\n\
  {vein_bin_quoted} guard \"$1\" --fleet-index \"$FLEET_INDEX\" --fail-on-weaker-drift --json || exit $?\n\
else\n\
  {vein_bin_quoted} guard \"$1\" --fail-on-weaker-drift --json || exit $?\n\
fi\n\
{SHIFT_LEFT_HOOK_END_SENTINEL}"
    ))
}

/// Pure helper that inserts or replaces the managed sentinel block while preserving
/// any existing user script lines outside the sentinels.
pub fn upsert_managed_hook_block(
    existing: Option<&str>,
    managed_block: &str,
) -> Result<String, String> {
    let Some(content) = existing else {
        return Ok(format!("#!/usr/bin/env sh\nset -eu\n\n{managed_block}\n"));
    };

    if content.trim().is_empty() {
        return Ok(format!("#!/usr/bin/env sh\nset -eu\n\n{managed_block}\n"));
    }

    let lines: Vec<&str> = content.lines().collect();
    let begin_positions: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter_map(|(idx, line)| (line.trim() == SHIFT_LEFT_HOOK_BEGIN_SENTINEL).then_some(idx))
        .collect();
    let end_positions: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter_map(|(idx, line)| (line.trim() == SHIFT_LEFT_HOOK_END_SENTINEL).then_some(idx))
        .collect();

    if begin_positions.is_empty() && end_positions.is_empty() {
        let mut rendered = content.to_owned();
        if !rendered.ends_with('\n') {
            rendered.push('\n');
        }
        if !rendered.ends_with("\n\n") {
            rendered.push('\n');
        }
        rendered.push_str(managed_block);
        rendered.push('\n');
        return Ok(rendered);
    }

    let (&[begin_idx], &[end_idx]) = (begin_positions.as_slice(), end_positions.as_slice()) else {
        return Err(
            "existing hook contains duplicate or unbalanced KILN-SHIFT-LEFT-HOOK sentinel markers"
                .to_owned(),
        );
    };
    if end_idx < begin_idx {
        return Err(
            "existing hook has KILN-SHIFT-LEFT-HOOK end sentinel before begin sentinel".to_owned(),
        );
    }

    let mut out = String::new();
    for line in lines.iter().take(begin_idx) {
        out.push_str(line);
        out.push('\n');
    }
    out.push_str(managed_block);
    out.push('\n');
    for line in lines.iter().skip(end_idx.saturating_add(1)) {
        out.push_str(line);
        out.push('\n');
    }
    Ok(out)
}

fn sync_hook_file(
    path: &Path,
    managed_block: &str,
    dry_run: bool,
    stage_prefix: &'static str,
) -> Result<bool, String> {
    let existing = if path.exists() {
        Some(read_bounded_utf8(path)?)
    } else {
        None
    };

    let rendered = upsert_managed_hook_block(existing.as_deref(), managed_block)?;
    let content_matches = existing.as_deref() == Some(rendered.as_str());
    let mode_matches = existing.is_some() && has_executable_mode(path);

    if content_matches && mode_matches {
        return Ok(false);
    }

    if dry_run {
        return Ok(true);
    }

    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create {}: {err}", parent.display()))?;
    }

    let spec = AtomicPublishSpec {
        stage_prefix,
        stage_seq: None,
        file_mode: HOOK_FILE_MODE,
        stage_attempts: DEFAULT_STAGE_ATTEMPTS,
        max_payload_bytes: MAX_HOOK_FILE_BYTES,
        max_payload_label: u64::try_from(MAX_HOOK_FILE_BYTES).unwrap_or(u64::MAX),
        invalid_leaf_prefix: "hook path",
        open_dir_prefix: "failed to open hook directory",
        prepare_dir_prefix: "failed to prepare hook directory",
        persist_prefix: "failed to persist hook script",
    };
    publish_atomic_bytes(path, rendered.as_bytes(), &spec)?;
    Ok(true)
}

fn has_executable_mode(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::metadata(path)
            .map(|meta| (meta.permissions().mode() & 0o777) == HOOK_FILE_MODE)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        true
    }
}

fn read_bounded_utf8(path: &Path) -> Result<String, String> {
    let file = std::fs::File::open(path)
        .map_err(|err| format!("failed to open {}: {err}", path.display()))?;
    let limit = u64::try_from(MAX_HOOK_FILE_BYTES).unwrap_or(u64::MAX);
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
    if bytes.len() > MAX_HOOK_FILE_BYTES {
        return Err(format!(
            "{} exceeds {MAX_HOOK_FILE_BYTES} byte bound",
            path.display()
        ));
    }
    String::from_utf8(bytes).map_err(|_| format!("{} is not valid UTF-8", path.display()))
}

fn shell_single_quote(value: &str) -> Result<String, String> {
    if value.chars().any(char::is_control) {
        return Err("hook option path must not contain control characters or newlines".to_owned());
    }
    let escaped = value.replace('\'', "'\"'\"'");
    Ok(format!("'{escaped}'"))
}

fn shell_double_quote_inner(value: &str) -> Result<String, String> {
    if value.chars().any(char::is_control) {
        return Err("hook option path must not contain control characters or newlines".to_owned());
    }
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if matches!(ch, '\\' | '"' | '$' | '`' | '}') {
            out.push('\\');
        }
        out.push(ch);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upsert_managed_hook_block_preserves_user_lines_and_is_idempotent() -> Result<(), String> {
        let block_v1 =
            format!("{SHIFT_LEFT_HOOK_BEGIN_SENTINEL}\necho v1\n{SHIFT_LEFT_HOOK_END_SENTINEL}");
        let block_v2 =
            format!("{SHIFT_LEFT_HOOK_BEGIN_SENTINEL}\necho v2\n{SHIFT_LEFT_HOOK_END_SENTINEL}");

        let user_hook = "#!/usr/bin/env sh\necho user-check\n";
        let first = upsert_managed_hook_block(Some(user_hook), &block_v1)?;
        assert!(first.contains("echo user-check"));
        assert_eq!(first.matches(SHIFT_LEFT_HOOK_BEGIN_SENTINEL).count(), 1);
        assert_eq!(first.matches(SHIFT_LEFT_HOOK_END_SENTINEL).count(), 1);

        let second = upsert_managed_hook_block(Some(&first), &block_v1)?;
        assert_eq!(first, second);

        let updated = upsert_managed_hook_block(Some(&second), &block_v2)?;
        assert!(updated.contains("echo user-check"));
        assert!(updated.contains("echo v2"));
        assert!(!updated.contains("echo v1"));
        assert_eq!(updated.matches(SHIFT_LEFT_HOOK_BEGIN_SENTINEL).count(), 1);
        Ok(())
    }

    #[test]
    fn upsert_managed_hook_block_rejects_unbalanced_sentinels() {
        let block =
            format!("{SHIFT_LEFT_HOOK_BEGIN_SENTINEL}\necho ok\n{SHIFT_LEFT_HOOK_END_SENTINEL}");
        let broken = format!("#!/usr/bin/env sh\n{SHIFT_LEFT_HOOK_BEGIN_SENTINEL}\necho orphan\n");
        assert!(upsert_managed_hook_block(Some(&broken), &block).is_err());
    }

    #[test]
    fn parse_options_rejects_mutually_exclusive_repo_and_workspace_root() {
        let args: Vec<String> = ["--repo", "/tmp/a", "--workspace-root", "/tmp/ws"]
            .into_iter()
            .map(ToOwned::to_owned)
            .collect();
        let err = parse_options(&args);
        assert!(err.is_err());
    }

    #[test]
    fn parse_options_validates_install_git_template_combinations() -> Result<(), String> {
        let ok_args: Vec<String> = [
            "--install-git-template",
            "--template-dir",
            "/tmp/kiln-tmpl",
            "--fleet-index",
            "/tmp/fleet.bin",
            "--vein-bin",
            "/usr/bin/vein",
            "--octet-bin",
            "/usr/bin/cargo-octet",
            "--octet-cache-dir",
            "/tmp/octet-cache",
            "--dry-run",
            "--json",
        ]
        .into_iter()
        .map(ToOwned::to_owned)
        .collect();
        let parsed = parse_options(&ok_args).map_err(|err| err.0)?;
        assert!(parsed.install_git_template);
        assert_eq!(parsed.template_dir, Some(PathBuf::from("/tmp/kiln-tmpl")));
        assert_eq!(
            parsed.octet_bin,
            Some(PathBuf::from("/usr/bin/cargo-octet"))
        );
        assert_eq!(
            parsed.octet_cache_dir,
            Some(PathBuf::from("/tmp/octet-cache"))
        );
        let block = render_pre_commit_block(&parsed)?;
        assert!(block.contains("--fleet-index '/tmp/fleet.bin'"));
        assert!(block.contains("--vein-bin '/usr/bin/vein'"));
        assert!(block.contains("--octet-bin '/usr/bin/cargo-octet'"));
        assert!(block.contains("--octet-cache-dir '/tmp/octet-cache'"));

        let conflict: Vec<String> = ["--install-git-template", "--repo", "/tmp/a"]
            .into_iter()
            .map(ToOwned::to_owned)
            .collect();
        assert!(parse_options(&conflict).is_err());

        let orphan_tmpl: Vec<String> = ["--template-dir", "/tmp/a"]
            .into_iter()
            .map(ToOwned::to_owned)
            .collect();
        assert!(parse_options(&orphan_tmpl).is_err());
        Ok(())
    }

    #[test]
    fn porcelain_status_ignores_managed_kiln_untracked_files_only() {
        assert!(!porcelain_status_is_dirty(""));
        assert!(!porcelain_status_is_dirty(
            "?? .kiln/post-edit-vein-guard.sh\n?? .kiln/mneme-playbook-store.json\n"
        ));
        assert!(porcelain_status_is_dirty(" M src/lib.rs\n"));
        assert!(porcelain_status_is_dirty("?? wip.rs\n"));
        assert!(porcelain_status_is_dirty(
            "?? .kiln/post-edit-vein-guard.sh\n?? .kiln/user-notes.txt\n"
        ));
        assert!(porcelain_status_is_dirty(
            " M .kiln/post-edit-vein-guard.sh\n"
        ));
    }

    #[test]
    fn resolve_pre_commit_hook_path_rejects_escaping_gitdir_and_allows_verified_worktree()
    -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|err| format!("tempdir failed: {err}"))?;
        let outside = dir.path().join("outside");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&outside).map_err(|err| err.to_string())?;
        std::fs::create_dir_all(&repo).map_err(|err| err.to_string())?;

        // 1. Absolute gitdir outside repo MUST fail closed!
        std::fs::write(
            repo.join(".git"),
            format!("gitdir: {}\n", outside.display()),
        )
        .map_err(|err| err.to_string())?;
        assert!(
            resolve_pre_commit_hook_path(&repo).is_err(),
            "absolute gitdir outside repo must be rejected"
        );

        // 2. Relative `../outside` traversal gitdir MUST fail closed!
        std::fs::write(repo.join(".git"), "gitdir: ../outside\n").map_err(|err| err.to_string())?;
        assert!(
            resolve_pre_commit_hook_path(&repo).is_err(),
            "relative escaping gitdir must be rejected"
        );

        // 3. Genuine bidirectional worktree under `<main>/.git/worktrees/wt1` MUST succeed!
        let wt_gitdir = dir.path().join("main-repo/.git/worktrees/wt1");
        std::fs::create_dir_all(&wt_gitdir).map_err(|err| err.to_string())?;
        std::fs::write(
            repo.join(".git"),
            format!("gitdir: {}\n", wt_gitdir.display()),
        )
        .map_err(|err| err.to_string())?;
        std::fs::write(
            wt_gitdir.join("gitdir"),
            format!("{}\n", repo.join(".git").display()),
        )
        .map_err(|err| err.to_string())?;
        let resolved = resolve_pre_commit_hook_path(&repo)?;
        assert!(resolved.ends_with("hooks/pre-commit"));
        Ok(())
    }

    #[test]
    fn shell_quoting_escapes_closing_brace_rejects_control_chars_and_requires_vein_bin()
    -> Result<(), String> {
        let escaped = shell_double_quote_inner("/tmp/a}b$c`d\"e\\f")?;
        assert_eq!(escaped, r#"/tmp/a\}b\$c\`d\"e\\f"#);
        assert!(shell_double_quote_inner("/tmp/bad\nline").is_err());
        assert!(shell_double_quote_inner("/tmp/bad\0nul").is_err());
        assert!(shell_single_quote("/tmp/bad\nline").is_err());

        // When --vein-bin and --octet-bin are omitted AND PATH has no vein, install fails closed!
        let opts = InstallShiftLeftHooksOptions {
            repo: PathBuf::from("/tmp/repo"),
            workspace_root: None,
            install_git_template: false,
            template_dir: None,
            set_global_config: false,
            only_clean: false,
            fleet_index: None,
            playbook_store: None,
            vein_bin: None,
            octet_bin: None,
            octet_cache_dir: None,
            kiln_bin: None,
            dry_run: false,
            json: false,
        };
        assert!(
            render_pre_commit_block_with_path(&opts, Some(std::ffi::OsStr::new("/nonexistent")))
                .is_err(),
            "omitting --vein-bin with no vein on PATH must fail closed instead of writing broken hook"
        );
        Ok(())
    }
}
