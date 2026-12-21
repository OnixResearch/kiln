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

/// Opening sentinel marking the managed shift-left hook block.
pub const SHIFT_LEFT_HOOK_BEGIN_SENTINEL: &str = "# BEGIN KILN-SHIFT-LEFT-HOOK";

/// Closing sentinel marking the managed shift-left hook block.
pub const SHIFT_LEFT_HOOK_END_SENTINEL: &str = "# END KILN-SHIFT-LEFT-HOOK";

const HOOK_FILE_MODE: u32 = 0o755;
const MAX_HOOK_FILE_BYTES: usize = 1024 * 1024;
const DEFAULT_KILN_BIN: &str = "kiln-fleet";
const DEFAULT_VEIN_BIN: &str = "vein";
const DEFAULT_PLAYBOOK_STORE_REL: &str = ".kiln/mneme-playbook-store.json";

const INSTALL_HOOKS_USAGE: &str = "usage:
  kiln-fleet install-shift-left-hooks [--repo PATH] [--fleet-index PATH] [--playbook-store PATH] [--vein-bin PATH] [--kiln-bin PATH] [--dry-run] [--json]";

/// Parsed CLI options for `kiln-fleet install-shift-left-hooks`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstallShiftLeftHooksOptions {
    pub repo: PathBuf,
    pub fleet_index: Option<PathBuf>,
    pub playbook_store: Option<PathBuf>,
    pub vein_bin: Option<PathBuf>,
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
    let mut fleet_index: Option<PathBuf> = None;
    let mut playbook_store: Option<PathBuf> = None;
    let mut vein_bin: Option<PathBuf> = None;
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

    Ok(InstallShiftLeftHooksOptions {
        repo: repo.unwrap_or_else(|| PathBuf::from(".")),
        fleet_index,
        playbook_store,
        vein_bin,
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

    let pre_commit_block = render_pre_commit_block(options);
    let post_edit_block = render_post_edit_block(options);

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

fn resolve_pre_commit_hook_path(repo: &Path) -> Result<PathBuf, String> {
    let dot_git = repo.join(".git");
    if dot_git.is_file() {
        let raw = read_bounded_utf8(&dot_git)?;
        if let Some(gitdir_raw) = raw.lines().find_map(|line| {
            line.trim()
                .strip_prefix("gitdir:")
                .map(str::trim)
                .filter(|path| !path.is_empty())
        }) {
            let gitdir = PathBuf::from(gitdir_raw);
            let resolved = if gitdir.is_absolute() {
                gitdir
            } else {
                repo.join(gitdir)
            };
            return Ok(resolved.join("hooks").join("pre-commit"));
        }
    }
    Ok(dot_git.join("hooks").join("pre-commit"))
}

fn render_pre_commit_block(options: &InstallShiftLeftHooksOptions) -> String {
    let kiln_bin = options
        .kiln_bin
        .as_deref()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| DEFAULT_KILN_BIN.to_owned());
    let kiln_bin_quoted = shell_single_quote(&kiln_bin);

    let store_expr = match options.playbook_store.as_deref() {
        Some(path) => shell_single_quote(&path.display().to_string()),
        None => format!("\"$REPO_ROOT/{DEFAULT_PLAYBOOK_STORE_REL}\""),
    };

    let vein_flag = match options.vein_bin.as_deref() {
        Some(path) => format!(
            " --vein-bin {}",
            shell_single_quote(&path.display().to_string())
        ),
        None => String::new(),
    };

    format!(
        "{SHIFT_LEFT_HOOK_BEGIN_SENTINEL}\n\
REPO_ROOT=\"$(git rev-parse --show-toplevel 2>/dev/null || pwd)\"\n\
{kiln_bin_quoted} pre-commit-vein-gate --repo \"$REPO_ROOT\" --diff-base HEAD --ingest-mneme {store_expr}{vein_flag} || exit $?\n\
{SHIFT_LEFT_HOOK_END_SENTINEL}"
    )
}

fn render_post_edit_block(options: &InstallShiftLeftHooksOptions) -> String {
    let vein_bin = options
        .vein_bin
        .as_deref()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| DEFAULT_VEIN_BIN.to_owned());
    let vein_bin_quoted = shell_single_quote(&vein_bin);

    let fleet_index_line = match options.fleet_index.as_deref() {
        Some(path) => format!(
            "FLEET_INDEX=\"${{VEIN_FLEET_INDEX:-{}}}\"",
            shell_double_quote_inner(&path.display().to_string())
        ),
        None => "FLEET_INDEX=\"${VEIN_FLEET_INDEX:-}\"".to_owned(),
    };

    format!(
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
    )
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

fn shell_single_quote(value: &str) -> String {
    let escaped = value.replace('\'', "'\"'\"'");
    format!("'{escaped}'")
}

fn shell_double_quote_inner(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if matches!(ch, '\\' | '"' | '$' | '`') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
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
}
