//! CLI entrypoint for `kiln-branchfs-fuse`:
//! - `init-pijul`: initialize a native `.pijul` repository + `main` channel.
//! - `seed-pijul`: import a source tree into the Pijul `main` channel.
//! - `mount`: mount a live capability-fenced FUSE-3 workspace + UDS control plane.
//! - `export-delta`: export a branch delta over UDS and record it into Pijul.
//! - `compose`: compose Pijul changes commutatively on a staging channel (and
//!   optionally project a deterministic 1-way Git mirror).
//! - `abort`: discard a speculative branch over the UDS control plane.

#![forbid(unsafe_code)]
#![deny(
    clippy::dbg_macro,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::todo,
    clippy::unimplemented,
    clippy::unwrap_used
)]

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Write};
use std::num::NonZeroU64;
use std::path::{Component, Path, PathBuf};
use std::process;

use kiln_adapter_pijul::{PijulDeltaBridge, PijulSourceProfile};
use kiln_core::source::{PijulSnapshotEntry, PijulSnapshotLimits};
use kiln_provider_api::PortFailure;
use kiln_provider_api::workspace_branch::{
    BranchCreateRequest, BranchDeltaManifest, DeltaFileEntry, PijulComposeRequest, PijulDeltaPort,
    SplitViewPolicy, WorkspaceMountPort, WriteScopePolicySpec,
};
use kiln_workspace_branchfs::storage::{blake3_entry, entry_mode};
use kiln_workspace_branchfs::{
    BranchConfig, BranchManager, BranchVfs, BuildCacheConfig, BuildCacheDriver, ControlClient,
    ControlServer,
};
use serde_json::{Value, json};

const DEFAULT_BASE_CHANNEL: &str = "main";
const DEFAULT_GIT_REF: &str = "refs/heads/main";
const DEFAULT_GIT_VIEW_NAME: &str = "canonical-mirror";
const DEFAULT_SEED_MESSAGE: &str = "seed repository into Pijul main channel";
const SEED_BRANCH_ID: &str = "seed-main";
const SEED_BASE_SNAPSHOT_LABEL: &str = "pijul-seed-genesis";
const BUILD_CACHE_KIND_CARGO: &str = "cargo-target";

const WORKSPACE_MAX_ENTRIES: usize = 65_536;
const WORKSPACE_MAX_FILE_BYTES: usize = 16 * 1024 * 1024;
const WORKSPACE_MAX_TOTAL_BYTES: usize = 512 * 1024 * 1024;

const SEED_SKIP_NAMES: &[&str] = &[
    ".git",
    ".jj",
    ".pijul",
    ".kiln",
    ".pi",
    ".worktrees",
    "node_modules",
    "target",
    ".kiln-target",
    "result",
];
const NIX_RESULT_PREFIX: &str = "result-";

fn workspace_pijul_limits() -> PijulSnapshotLimits {
    let mut limits = PijulSourceProfile::pinned_local().limits;
    limits.max_entries = limits.max_entries.max(WORKSPACE_MAX_ENTRIES);
    limits.max_file_bytes = limits.max_file_bytes.max(WORKSPACE_MAX_FILE_BYTES);
    limits.max_total_bytes = limits.max_total_bytes.max(WORKSPACE_MAX_TOTAL_BYTES);
    limits
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum CliError {
    Usage(String),
    Runtime(String),
}

impl CliError {
    fn exit_code(&self) -> i32 {
        match self {
            Self::Usage(_) => 2,
            Self::Runtime(_) => 1,
        }
    }

    fn message(&self) -> &str {
        match self {
            Self::Usage(msg) | Self::Runtime(msg) => msg,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct GitProjectionOptions {
    target_git_repo: PathBuf,
    target_ref: String,
    view_name: String,
    allowed_prefixes: Vec<String>,
    denied_prefixes: Vec<String>,
    strip_prefix: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct MountArgs {
    base: PathBuf,
    storage: PathBuf,
    mountpoint: PathBuf,
    socket: PathBuf,
    branch: String,
    fence: NonZeroU64,
    allowed_prefixes: Vec<String>,
    quota_bytes: Option<u64>,
    cache_root: Option<PathBuf>,
    base_digest: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum CliCommand {
    Help,
    InitPijul {
        repo: PathBuf,
    },
    SeedPijul {
        repo: PathBuf,
        from: PathBuf,
        message: String,
    },
    Mount(MountArgs),
    ExportDelta {
        socket: PathBuf,
        branch: String,
        pijul_repo: PathBuf,
        base_channel: String,
        channel: String,
        message: String,
    },
    Compose {
        pijul_repo: PathBuf,
        base_channel: String,
        staging: String,
        changes: Vec<String>,
        project_git: Option<GitProjectionOptions>,
    },
    Abort {
        socket: PathBuf,
        branch: String,
    },
}

fn usage_text() -> &'static str {
    "Usage:\n\
     \tkiln-branchfs-fuse init-pijul --repo <DIR>\n\
     \tkiln-branchfs-fuse seed-pijul --repo <DIR> --from <DIR> [--message <MSG>]\n\
     \tkiln-branchfs-fuse mount --base <DIR> --storage <DIR> --mountpoint <DIR> --socket <UDS> --branch <ID> --fence <N> [--allow <PREFIX>]... [--quota-bytes <N>] [--cache-root <DIR>]\n\
     \tkiln-branchfs-fuse export-delta --socket <UDS> --branch <ID> --pijul-repo <DIR> [--channel <CH>] [--base-channel <CH>] [--message <MSG>]\n\
     \tkiln-branchfs-fuse compose --pijul-repo <DIR> --staging <CH> --changes <H1,H2,...> [--base-channel <CH>] [--project-git <DIR> [--allow-prefix <PFX>]... [--deny-prefix <PFX>]... [--strip-prefix <PFX>] [--git-ref <REF>] [--view-name <NAME>]]\n\
     \tkiln-branchfs-fuse abort --socket <UDS> --branch <ID>"
}

fn parse_args(args: &[String]) -> Result<CliCommand, CliError> {
    let Some(subcommand) = args.first().map(String::as_str) else {
        return Ok(CliCommand::Help);
    };
    let rest = args.get(1..).unwrap_or_default();
    match subcommand {
        "--help" | "-h" | "help" => Ok(CliCommand::Help),
        "init-pijul" => parse_init_pijul(rest),
        "seed-pijul" => parse_seed_pijul(rest),
        "mount" => parse_mount(rest),
        "export-delta" => parse_export_delta(rest),
        "compose" => parse_compose(rest),
        "abort" => parse_abort(rest),
        other => Err(CliError::Usage(format!(
            "unsupported subcommand '{other}'; expected one of: init-pijul, seed-pijul, mount, export-delta, compose, abort"
        ))),
    }
}

fn next_flag_value<'a>(
    args: &'a [String],
    idx: usize,
    flag: &str,
) -> Result<&'a str, CliError> {
    args.get(idx + 1)
        .map(String::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| CliError::Usage(format!("flag '{flag}' requires a non-empty value")))
}

fn parse_init_pijul(args: &[String]) -> Result<CliCommand, CliError> {
    let mut repo: Option<PathBuf> = None;
    let mut idx = 0usize;
    while let Some(flag) = args.get(idx).map(String::as_str) {
        match flag {
            "--repo" => {
                repo = Some(PathBuf::from(next_flag_value(args, idx, flag)?));
                idx += 2;
            }
            _ => return Err(CliError::Usage(format!("unknown flag for init-pijul: {flag}"))),
        }
    }
    let repo = repo.ok_or_else(|| CliError::Usage("init-pijul requires --repo <DIR>".to_string()))?;
    Ok(CliCommand::InitPijul { repo })
}

fn parse_seed_pijul(args: &[String]) -> Result<CliCommand, CliError> {
    let mut repo: Option<PathBuf> = None;
    let mut from: Option<PathBuf> = None;
    let mut message: Option<String> = None;
    let mut idx = 0usize;
    while let Some(flag) = args.get(idx).map(String::as_str) {
        match flag {
            "--repo" => {
                repo = Some(PathBuf::from(next_flag_value(args, idx, flag)?));
                idx += 2;
            }
            "--from" => {
                from = Some(PathBuf::from(next_flag_value(args, idx, flag)?));
                idx += 2;
            }
            "--message" => {
                message = Some(next_flag_value(args, idx, flag)?.to_string());
                idx += 2;
            }
            _ => return Err(CliError::Usage(format!("unknown flag for seed-pijul: {flag}"))),
        }
    }
    let (Some(repo), Some(from)) = (repo, from) else {
        return Err(CliError::Usage(
            "seed-pijul requires --repo <DIR> and --from <DIR>".to_string(),
        ));
    };
    Ok(CliCommand::SeedPijul {
        repo,
        from,
        message: message.unwrap_or_else(|| DEFAULT_SEED_MESSAGE.to_string()),
    })
}

fn parse_mount(args: &[String]) -> Result<CliCommand, CliError> {
    let mut base: Option<PathBuf> = None;
    let mut storage: Option<PathBuf> = None;
    let mut mountpoint: Option<PathBuf> = None;
    let mut socket: Option<PathBuf> = None;
    let mut branch: Option<String> = None;
    let mut fence: Option<NonZeroU64> = None;
    let mut allowed_prefixes: Vec<String> = Vec::new();
    let mut quota_bytes: Option<u64> = None;
    let mut cache_root: Option<PathBuf> = None;
    let mut base_digest: Option<String> = None;

    let mut idx = 0usize;
    while let Some(flag) = args.get(idx).map(String::as_str) {
        match flag {
            "--base" => {
                base = Some(PathBuf::from(next_flag_value(args, idx, flag)?));
                idx += 2;
            }
            "--storage" => {
                storage = Some(PathBuf::from(next_flag_value(args, idx, flag)?));
                idx += 2;
            }
            "--mountpoint" => {
                mountpoint = Some(PathBuf::from(next_flag_value(args, idx, flag)?));
                idx += 2;
            }
            "--socket" => {
                socket = Some(PathBuf::from(next_flag_value(args, idx, flag)?));
                idx += 2;
            }
            "--branch" => {
                branch = Some(next_flag_value(args, idx, flag)?.to_string());
                idx += 2;
            }
            "--fence" => {
                let raw = next_flag_value(args, idx, flag)?;
                let parsed: u64 = raw.parse().map_err(|_| {
                    CliError::Usage(format!("invalid --fence integer: {raw}"))
                })?;
                let non_zero = NonZeroU64::new(parsed).ok_or_else(|| {
                    CliError::Usage("--fence must be a positive integer (>= 1)".to_string())
                })?;
                fence = Some(non_zero);
                idx += 2;
            }
            "--allow" => {
                allowed_prefixes.push(next_flag_value(args, idx, flag)?.to_string());
                idx += 2;
            }
            "--quota-bytes" => {
                let raw = next_flag_value(args, idx, flag)?;
                let parsed: u64 = raw.parse().map_err(|_| {
                    CliError::Usage(format!("invalid --quota-bytes integer: {raw}"))
                })?;
                quota_bytes = Some(parsed);
                idx += 2;
            }
            "--cache-root" => {
                cache_root = Some(PathBuf::from(next_flag_value(args, idx, flag)?));
                idx += 2;
            }
            "--base-digest" => {
                base_digest = Some(next_flag_value(args, idx, flag)?.to_string());
                idx += 2;
            }
            _ => return Err(CliError::Usage(format!("unknown flag for mount: {flag}"))),
        }
    }

    let (Some(base), Some(storage), Some(mountpoint), Some(socket), Some(branch), Some(fence)) =
        (base, storage, mountpoint, socket, branch, fence)
    else {
        return Err(CliError::Usage(
            "mount requires --base, --storage, --mountpoint, --socket, --branch, and --fence"
                .to_string(),
        ));
    };

    Ok(CliCommand::Mount(MountArgs {
        base,
        storage,
        mountpoint,
        socket,
        branch,
        fence,
        allowed_prefixes,
        quota_bytes,
        cache_root,
        base_digest,
    }))
}

fn parse_export_delta(args: &[String]) -> Result<CliCommand, CliError> {
    let mut socket: Option<PathBuf> = None;
    let mut branch: Option<String> = None;
    let mut pijul_repo: Option<PathBuf> = None;
    let mut base_channel: Option<String> = None;
    let mut channel: Option<String> = None;
    let mut message: Option<String> = None;

    let mut idx = 0usize;
    while let Some(flag) = args.get(idx).map(String::as_str) {
        match flag {
            "--socket" => {
                socket = Some(PathBuf::from(next_flag_value(args, idx, flag)?));
                idx += 2;
            }
            "--branch" => {
                branch = Some(next_flag_value(args, idx, flag)?.to_string());
                idx += 2;
            }
            "--pijul-repo" => {
                pijul_repo = Some(PathBuf::from(next_flag_value(args, idx, flag)?));
                idx += 2;
            }
            "--base-channel" => {
                base_channel = Some(next_flag_value(args, idx, flag)?.to_string());
                idx += 2;
            }
            "--channel" => {
                channel = Some(next_flag_value(args, idx, flag)?.to_string());
                idx += 2;
            }
            "--message" => {
                message = Some(next_flag_value(args, idx, flag)?.to_string());
                idx += 2;
            }
            _ => {
                return Err(CliError::Usage(format!(
                    "unknown flag for export-delta: {flag}"
                )));
            }
        }
    }

    let (Some(socket), Some(branch), Some(pijul_repo)) = (socket, branch, pijul_repo) else {
        return Err(CliError::Usage(
            "export-delta requires --socket <UDS>, --branch <ID>, and --pijul-repo <DIR>"
                .to_string(),
        ));
    };

    let channel = channel.unwrap_or_else(|| branch.clone());
    let message = message.unwrap_or_else(|| format!("export workspace delta for branch {branch}"));

    Ok(CliCommand::ExportDelta {
        socket,
        branch,
        pijul_repo,
        base_channel: base_channel.unwrap_or_else(|| DEFAULT_BASE_CHANNEL.to_string()),
        channel,
        message,
    })
}

fn parse_compose(args: &[String]) -> Result<CliCommand, CliError> {
    let mut pijul_repo: Option<PathBuf> = None;
    let mut base_channel: Option<String> = None;
    let mut staging: Option<String> = None;
    let mut changes: Vec<String> = Vec::new();
    let mut project_git_dir: Option<PathBuf> = None;
    let mut allow_prefixes: Vec<String> = Vec::new();
    let mut deny_prefixes: Vec<String> = Vec::new();
    let mut strip_prefix: Option<String> = None;
    let mut git_ref: Option<String> = None;
    let mut view_name: Option<String> = None;

    let mut idx = 0usize;
    while let Some(flag) = args.get(idx).map(String::as_str) {
        match flag {
            "--pijul-repo" => {
                pijul_repo = Some(PathBuf::from(next_flag_value(args, idx, flag)?));
                idx += 2;
            }
            "--base-channel" => {
                base_channel = Some(next_flag_value(args, idx, flag)?.to_string());
                idx += 2;
            }
            "--staging" => {
                staging = Some(next_flag_value(args, idx, flag)?.to_string());
                idx += 2;
            }
            "--changes" => {
                let raw = next_flag_value(args, idx, flag)?;
                for segment in raw.split(',') {
                    let trimmed = segment.trim();
                    if trimmed.is_empty() {
                        return Err(CliError::Usage(
                            "--changes contains an empty change hash entry".to_string(),
                        ));
                    }
                    changes.push(trimmed.to_string());
                }
                idx += 2;
            }
            "--project-git" => {
                project_git_dir = Some(PathBuf::from(next_flag_value(args, idx, flag)?));
                idx += 2;
            }
            "--allow-prefix" => {
                allow_prefixes.push(next_flag_value(args, idx, flag)?.to_string());
                idx += 2;
            }
            "--deny-prefix" => {
                deny_prefixes.push(next_flag_value(args, idx, flag)?.to_string());
                idx += 2;
            }
            "--strip-prefix" => {
                strip_prefix = Some(next_flag_value(args, idx, flag)?.to_string());
                idx += 2;
            }
            "--git-ref" => {
                git_ref = Some(next_flag_value(args, idx, flag)?.to_string());
                idx += 2;
            }
            "--view-name" => {
                view_name = Some(next_flag_value(args, idx, flag)?.to_string());
                idx += 2;
            }
            _ => return Err(CliError::Usage(format!("unknown flag for compose: {flag}"))),
        }
    }

    let (Some(pijul_repo), Some(staging)) = (pijul_repo, staging) else {
        return Err(CliError::Usage(
            "compose requires --pijul-repo <DIR>, --staging <CH>, and --changes <H1,H2,...>"
                .to_string(),
        ));
    };
    if changes.is_empty() {
        return Err(CliError::Usage(
            "compose requires at least one change hash via --changes <H1,H2,...>".to_string(),
        ));
    }

    let has_git_subflags = !allow_prefixes.is_empty()
        || !deny_prefixes.is_empty()
        || strip_prefix.is_some()
        || git_ref.is_some()
        || view_name.is_some();

    let project_git = match project_git_dir {
        Some(target_git_repo) => Some(GitProjectionOptions {
            target_git_repo,
            target_ref: git_ref.unwrap_or_else(|| DEFAULT_GIT_REF.to_string()),
            view_name: view_name.unwrap_or_else(|| DEFAULT_GIT_VIEW_NAME.to_string()),
            allowed_prefixes: allow_prefixes,
            denied_prefixes: deny_prefixes,
            strip_prefix,
        }),
        None if has_git_subflags => {
            return Err(CliError::Usage(
                "Git projection flags (--allow-prefix, --deny-prefix, --strip-prefix, --git-ref, --view-name) require --project-git <DIR>"
                    .to_string(),
            ));
        }
        None => None,
    };

    Ok(CliCommand::Compose {
        pijul_repo,
        base_channel: base_channel.unwrap_or_else(|| DEFAULT_BASE_CHANNEL.to_string()),
        staging,
        changes,
        project_git,
    })
}

fn parse_abort(args: &[String]) -> Result<CliCommand, CliError> {
    let mut socket: Option<PathBuf> = None;
    let mut branch: Option<String> = None;

    let mut idx = 0usize;
    while let Some(flag) = args.get(idx).map(String::as_str) {
        match flag {
            "--socket" => {
                socket = Some(PathBuf::from(next_flag_value(args, idx, flag)?));
                idx += 2;
            }
            "--branch" => {
                branch = Some(next_flag_value(args, idx, flag)?.to_string());
                idx += 2;
            }
            _ => return Err(CliError::Usage(format!("unknown flag for abort: {flag}"))),
        }
    }

    let (Some(socket), Some(branch)) = (socket, branch) else {
        return Err(CliError::Usage(
            "abort requires --socket <UDS> and --branch <ID>".to_string(),
        ));
    };

    Ok(CliCommand::Abort { socket, branch })
}

fn should_skip_seed_entry(name: &str) -> bool {
    SEED_SKIP_NAMES.contains(&name) || name.starts_with(NIX_RESULT_PREFIX)
}

fn normalize_relative_path(relative: &Path) -> Result<String, CliError> {
    let mut segments = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(segment) => {
                let text = segment.to_str().ok_or_else(|| {
                    CliError::Runtime(format!(
                        "non-UTF-8 path segment while seeding: {}",
                        relative.display()
                    ))
                })?;
                segments.push(text);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(CliError::Runtime(format!(
                    "unsafe path escaped seed root: {}",
                    relative.display()
                )));
            }
        }
    }
    if segments.is_empty() {
        return Err(CliError::Runtime("empty relative path in seed tree".to_string()));
    }
    Ok(segments.join("/"))
}

fn derive_allowed_prefixes(
    entries: &[PijulSnapshotEntry],
    denied_prefixes: &[String],
) -> Vec<String> {
    let denied: BTreeSet<&str> = denied_prefixes
        .iter()
        .map(|prefix| prefix.trim_matches('/'))
        .filter(|prefix| !prefix.is_empty())
        .collect();
    let mut roots: BTreeSet<String> = BTreeSet::new();
    for entry in entries {
        let trimmed = entry.path.trim_start_matches('/');
        if let Some(first) = trimmed.split('/').next()
            && !first.is_empty()
            && !denied.contains(first)
        {
            roots.insert(first.to_string());
        }
    }
    roots.into_iter().collect()
}

fn format_port_failure(context: &str, failure: &PortFailure) -> CliError {
    match failure {
        PortFailure::Domain(diag) => CliError::Runtime(format!(
            "{context}: domain error [{}] {}: {}",
            diag.code, diag.field, diag.message
        )),
        PortFailure::Infrastructure(info)
        | PortFailure::Retryable(info)
        | PortFailure::TimedOut(info)
        | PortFailure::Cancelled(info)
        | PortFailure::Unknown(info) => {
            CliError::Runtime(format!("{context}: [{}] {}", info.code, info.message))
        }
    }
}

fn emit_json(payload: &Value) -> Result<(), CliError> {
    let encoded = serde_json::to_string(payload)
        .map_err(|err| CliError::Runtime(format!("failed to serialize JSON output: {err}")))?;
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{encoded}")
        .map_err(|err| CliError::Runtime(format!("failed to write stdout: {err}")))?;
    stdout
        .flush()
        .map_err(|err| CliError::Runtime(format!("failed to flush stdout: {err}")))
}

fn collect_seed_entries(
    root: &Path,
    current: &Path,
    limits: &PijulSnapshotLimits,
    total_bytes: &mut usize,
    out: &mut Vec<DeltaFileEntry>,
) -> Result<(), CliError> {
    let dir_iter = fs::read_dir(current).map_err(|err| {
        CliError::Runtime(format!(
            "failed to read directory '{}': {err}",
            current.display()
        ))
    })?;
    let mut children: Vec<PathBuf> = Vec::new();
    for entry in dir_iter {
        let entry = entry.map_err(|err| {
            CliError::Runtime(format!(
                "failed to read directory entry in '{}': {err}",
                current.display()
            ))
        })?;
        children.push(entry.path());
    }
    children.sort();

    for path in children {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            return Err(CliError::Runtime(format!(
                "non-UTF-8 entry name under seed root: {}",
                path.display()
            )));
        };
        if should_skip_seed_entry(name) {
            continue;
        }
        let meta = fs::symlink_metadata(&path).map_err(|err| {
            CliError::Runtime(format!(
                "failed to inspect metadata for '{}': {err}",
                path.display()
            ))
        })?;
        let file_type = meta.file_type();
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            collect_seed_entries(root, &path, limits, total_bytes, out)?;
        } else if file_type.is_file() {
            if out.len() >= limits.max_entries {
                return Err(CliError::Runtime(format!(
                    "seed source tree exceeds maximum entry limit ({})",
                    limits.max_entries
                )));
            }
            let file_size = usize::try_from(meta.len()).unwrap_or(usize::MAX);
            if file_size > limits.max_file_bytes {
                return Err(CliError::Runtime(format!(
                    "file '{}' ({} bytes) exceeds max_file_bytes ({})",
                    path.display(),
                    meta.len(),
                    limits.max_file_bytes
                )));
            }
            let next_total = total_bytes.saturating_add(file_size);
            if next_total > limits.max_total_bytes {
                return Err(CliError::Runtime(format!(
                    "seed source tree exceeds max_total_bytes ({})",
                    limits.max_total_bytes
                )));
            }
            *total_bytes = next_total;

            let rel = path.strip_prefix(root).map_err(|_| {
                CliError::Runtime(format!(
                    "path '{}' escaped seed root '{}'",
                    path.display(),
                    root.display()
                ))
            })?;
            let manifest_path = normalize_relative_path(rel)?;
            let blake3 = blake3_entry(&path).map_err(|err| {
                CliError::Runtime(format!("failed to hash '{}': {err}", path.display()))
            })?;
            let mode = entry_mode(&path).map_err(|err| {
                CliError::Runtime(format!("failed to read mode for '{}': {err}", path.display()))
            })?;
            out.push(DeltaFileEntry {
                path: manifest_path,
                mode,
                size_bytes: meta.len(),
                blake3,
                symlink_target: None,
                delta_backing_path: path,
            });
        }
    }
    Ok(())
}

fn run_init_pijul(repo: &Path) -> Result<(), CliError> {
    PijulDeltaBridge::init_repository(repo)
        .map_err(|err| format_port_failure("failed to initialize Pijul repository", &err))?;
    emit_json(&json!({
        "status": "initialized",
        "repo": repo.display().to_string(),
    }))
}

fn run_seed_pijul(repo: &Path, from: &Path, message: &str) -> Result<(), CliError> {
    if !from.is_dir() {
        return Err(CliError::Runtime(format!(
            "seed source directory does not exist or is not a directory: {}",
            from.display()
        )));
    }
    let canonical_from = from.canonicalize().map_err(|err| {
        CliError::Runtime(format!(
            "failed to canonicalize seed source '{}': {err}",
            from.display()
        ))
    })?;
    let limits = workspace_pijul_limits();
    let bridge = PijulDeltaBridge::new(repo.to_path_buf(), limits.clone())
        .map_err(|err| format_port_failure("failed to open Pijul repository", &err))?;

    let mut entries = Vec::new();
    let mut total_bytes = 0usize;
    collect_seed_entries(
        &canonical_from,
        &canonical_from,
        &limits,
        &mut total_bytes,
        &mut entries,
    )?;
    entries.sort_by(|left, right| left.path.cmp(&right.path));

    let manifest = BranchDeltaManifest {
        branch_id: SEED_BRANCH_ID.to_string(),
        base_snapshot_blake3: SEED_BASE_SNAPSHOT_LABEL.to_string(),
        claim_fence: 0,
        added_or_modified: entries,
        deleted: Vec::new(),
        scope_violations: Vec::new(),
    };

    let recorded = bridge
        .record_branch_delta(DEFAULT_BASE_CHANNEL, DEFAULT_BASE_CHANNEL, &manifest, message)
        .map_err(|err| format_port_failure("failed to record seeded Pijul delta", &err))?;

    emit_json(&json!({
        "recorded_files": recorded.touched_paths.len(),
        "change_hash": recorded.change_hash.native_id.as_str(),
        "channel": DEFAULT_BASE_CHANNEL,
        "state_after": recorded.state_after.native_id.as_str(),
    }))
}

fn run_mount(args: MountArgs) -> Result<(), CliError> {
    let policy = if args.allowed_prefixes.is_empty() {
        WriteScopePolicySpec::whole_repository()
    } else {
        WriteScopePolicySpec::for_prefixes(args.allowed_prefixes)
    };

    let mut manager = BranchManager::new(BranchConfig {
        base_root: args.base,
        storage_root: args.storage,
        base_snapshot_blake3: args.base_digest,
        default_quota_bytes: args.quota_bytes,
    })
    .map_err(|err| format_port_failure("failed to initialize BranchManager", &err))?;

    let summary = manager
        .create_branch(BranchCreateRequest {
            branch_id: Some(args.branch.clone()),
            claim_fence: args.fence.get(),
            policy,
            quota_bytes: args.quota_bytes,
        })
        .map_err(|err| format_port_failure("failed to create branch", &err))?;

    let build_cache = match args.cache_root {
        Some(root) => {
            let cfg = BuildCacheConfig {
                cache_root: root,
                seed_dir: None,
                driver: BuildCacheDriver::IsolatedDir,
            };
            let handle = cfg
                .provision(&summary.branch_id, BUILD_CACHE_KIND_CARGO)
                .map_err(|err| {
                    CliError::Runtime(format!("failed to provision off-FUSE build cache: {err}"))
                })?;
            Some(handle)
        }
        None => None,
    };

    let vfs = BranchVfs::new(manager);
    let _server = ControlServer::bind(args.socket.clone(), vfs.shared_manager())
        .map_err(|err| CliError::Runtime(format!("failed to bind UDS control socket: {err}")))?;

    let session = kiln_branchfs_fuse::spawn_branch_mount(vfs, args.branch, &args.mountpoint)
        .map_err(|err| CliError::Runtime(format!("failed to mount FUSE-3 workspace: {err}")))?;

    emit_json(&json!({
        "status": "mounted",
        "branch_id": summary.branch_id,
        "claim_fence": summary.claim_fence,
        "mountpoint": args.mountpoint.display().to_string(),
        "socket": args.socket.display().to_string(),
        "build_cache_dir": build_cache.as_ref().map(|handle| handle.path.display().to_string()),
    }))?;

    session
        .join()
        .map_err(|err| CliError::Runtime(format!("FUSE session ended with error: {err}")))
}

fn run_export_delta(
    socket: PathBuf,
    branch: &str,
    pijul_repo: PathBuf,
    base_channel: &str,
    channel: &str,
    message: &str,
) -> Result<(), CliError> {
    let client = ControlClient::new(socket);
    let manifest = client
        .export_delta(branch)
        .map_err(|err| format_port_failure("failed to export branch delta over UDS", &err))?;

    let limits = workspace_pijul_limits();
    let bridge = PijulDeltaBridge::new(pijul_repo, limits)
        .map_err(|err| format_port_failure("failed to open Pijul repository", &err))?;

    let recorded = bridge
        .record_branch_delta(base_channel, channel, &manifest, message)
        .map_err(|err| format_port_failure("failed to record branch delta in Pijul", &err))?;

    emit_json(&json!({
        "branch_id": manifest.branch_id,
        "channel": channel,
        "claim_fence": manifest.claim_fence,
        "change_hash": recorded.change_hash.native_id.as_str(),
        "upserts": manifest.added_or_modified.len(),
        "deletes": manifest.deleted.len(),
        "state_after": recorded.state_after.native_id.as_str(),
    }))
}

fn run_compose(
    pijul_repo: PathBuf,
    base_channel: String,
    staging: String,
    changes: Vec<String>,
    project_git: Option<GitProjectionOptions>,
) -> Result<(), CliError> {
    let limits = workspace_pijul_limits();
    let bridge = PijulDeltaBridge::new(pijul_repo, limits)
        .map_err(|err| format_port_failure("failed to open Pijul repository", &err))?;

    let observation = bridge
        .compose_staging_channel(&PijulComposeRequest {
            base_channel,
            staging_channel: staging.clone(),
            change_hashes: changes,
        })
        .map_err(|err| format_port_failure("failed to compose staging channel", &err))?;

    let git_projection_json = match project_git {
        Some(opts) => {
            let allowed_prefixes = if opts.allowed_prefixes.is_empty() {
                derive_allowed_prefixes(&observation.entries, &opts.denied_prefixes)
            } else {
                opts.allowed_prefixes
            };
            let policy = SplitViewPolicy {
                name: opts.view_name,
                allowed_prefixes,
                denied_prefixes: opts.denied_prefixes,
                strip_prefix: opts.strip_prefix,
            };
            let projected = bridge
                .project_git_view(&staging, &policy, &opts.target_git_repo, &opts.target_ref)
                .map_err(|err| format_port_failure("failed to project 1-way Git mirror", &err))?;
            let included_changes: Vec<&str> = projected
                .included_changes
                .iter()
                .map(|r| r.native_id.as_str())
                .collect();
            Some(json!({
                "view_name": projected.view_name,
                "target_git_repo": opts.target_git_repo.display().to_string(),
                "target_ref": opts.target_ref,
                "git_commit_oid": projected.git_commit_oid,
                "projected_files": projected.projected_files,
                "included_changes": included_changes,
            }))
        }
        None => None,
    };

    let applied_changes: Vec<&str> = observation
        .applied_changes
        .iter()
        .map(|r| r.native_id.as_str())
        .collect();

    emit_json(&json!({
        "staging_channel": observation.staging_channel.native_id.as_str(),
        "state_hash": observation.state_hash.native_id.as_str(),
        "applied_changes": applied_changes,
        "entry_count": observation.entries.len(),
        "git_projection": git_projection_json,
    }))
}

fn run_abort(socket: PathBuf, branch: &str) -> Result<(), CliError> {
    let mut client = ControlClient::new(socket);
    client
        .abort_branch(branch)
        .map_err(|err| format_port_failure("failed to abort branch over UDS", &err))?;
    emit_json(&json!({
        "status": "aborted",
        "branch_id": branch,
    }))
}

fn run(command: CliCommand) -> Result<(), CliError> {
    match command {
        CliCommand::Help => {
            println!("{}", usage_text());
            Ok(())
        }
        CliCommand::InitPijul { repo } => run_init_pijul(&repo),
        CliCommand::SeedPijul {
            repo,
            from,
            message,
        } => run_seed_pijul(&repo, &from, &message),
        CliCommand::Mount(mount_args) => run_mount(mount_args),
        CliCommand::ExportDelta {
            socket,
            branch,
            pijul_repo,
            base_channel,
            channel,
            message,
        } => run_export_delta(socket, &branch, pijul_repo, &base_channel, &channel, &message),
        CliCommand::Compose {
            pijul_repo,
            base_channel,
            staging,
            changes,
            project_git,
        } => run_compose(pijul_repo, base_channel, staging, changes, project_git),
        CliCommand::Abort { socket, branch } => run_abort(socket, &branch),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = parse_args(&args).and_then(run);
    if let Err(err) = result {
        eprintln!("{}", err.message());
        process::exit(err.exit_code());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kiln_core::source::PijulEntryKind;

    fn vec_s(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn parses_all_subcommands_cleanly() {
        assert_eq!(
            parse_args(&vec_s(&["init-pijul", "--repo", "/tmp/r"])),
            Ok(CliCommand::InitPijul {
                repo: PathBuf::from("/tmp/r"),
            })
        );
        assert_eq!(
            parse_args(&vec_s(&[
                "seed-pijul",
                "--repo",
                "/tmp/r",
                "--from",
                "/tmp/src",
                "--message",
                "seed",
            ])),
            Ok(CliCommand::SeedPijul {
                repo: PathBuf::from("/tmp/r"),
                from: PathBuf::from("/tmp/src"),
                message: "seed".to_string(),
            })
        );
        assert_eq!(
            parse_args(&vec_s(&[
                "mount",
                "--base",
                "/b",
                "--storage",
                "/s",
                "--mountpoint",
                "/m",
                "--socket",
                "/u.sock",
                "--branch",
                "br-1",
                "--fence",
                "42",
                "--allow",
                "crates/alpha",
                "--quota-bytes",
                "1024",
                "--cache-root",
                "/cache",
            ])),
            Ok(CliCommand::Mount(MountArgs {
                base: PathBuf::from("/b"),
                storage: PathBuf::from("/s"),
                mountpoint: PathBuf::from("/m"),
                socket: PathBuf::from("/u.sock"),
                branch: "br-1".to_string(),
                fence: NonZeroU64::MIN.saturating_add(41),
                allowed_prefixes: vec!["crates/alpha".to_string()],
                quota_bytes: Some(1024),
                cache_root: Some(PathBuf::from("/cache")),
                base_digest: None,
            }))
        );
        assert_eq!(
            parse_args(&vec_s(&[
                "export-delta",
                "--socket",
                "/u.sock",
                "--branch",
                "br-1",
                "--pijul-repo",
                "/repo",
                "--channel",
                "cand-1",
                "--message",
                "done",
            ])),
            Ok(CliCommand::ExportDelta {
                socket: PathBuf::from("/u.sock"),
                branch: "br-1".to_string(),
                pijul_repo: PathBuf::from("/repo"),
                base_channel: "main".to_string(),
                channel: "cand-1".to_string(),
                message: "done".to_string(),
            })
        );
        assert_eq!(
            parse_args(&vec_s(&[
                "compose",
                "--pijul-repo",
                "/repo",
                "--staging",
                "stage-1",
                "--changes",
                "H1,H2",
                "--project-git",
                "/git-out",
            ])),
            Ok(CliCommand::Compose {
                pijul_repo: PathBuf::from("/repo"),
                base_channel: "main".to_string(),
                staging: "stage-1".to_string(),
                changes: vec!["H1".to_string(), "H2".to_string()],
                project_git: Some(GitProjectionOptions {
                    target_git_repo: PathBuf::from("/git-out"),
                    target_ref: "refs/heads/main".to_string(),
                    view_name: "canonical-mirror".to_string(),
                    allowed_prefixes: Vec::new(),
                    denied_prefixes: Vec::new(),
                    strip_prefix: None,
                }),
            })
        );
        assert_eq!(
            parse_args(&vec_s(&["abort", "--socket", "/u.sock", "--branch", "br-1"])),
            Ok(CliCommand::Abort {
                socket: PathBuf::from("/u.sock"),
                branch: "br-1".to_string(),
            })
        );
    }

    #[test]
    fn rejects_invalid_and_missing_arguments() {
        assert!(matches!(
            parse_args(&vec_s(&["unknown"])),
            Err(CliError::Usage(_))
        ));
        assert!(matches!(
            parse_args(&vec_s(&["init-pijul"])),
            Err(CliError::Usage(_))
        ));
        assert!(matches!(
            parse_args(&vec_s(&["seed-pijul", "--repo", "/r"])),
            Err(CliError::Usage(_))
        ));
        assert!(matches!(
            parse_args(&vec_s(&[
                "mount",
                "--base",
                "/b",
                "--storage",
                "/s",
                "--mountpoint",
                "/m",
                "--socket",
                "/u",
                "--branch",
                "br",
                "--fence",
                "0",
            ])),
            Err(CliError::Usage(_))
        ));
        assert!(matches!(
            parse_args(&vec_s(&[
                "mount",
                "--base",
                "/b",
                "--storage",
                "/s",
                "--mountpoint",
                "/m",
                "--socket",
                "/u",
                "--branch",
                "br",
                "--fence",
                "abc",
            ])),
            Err(CliError::Usage(_))
        ));
        assert!(matches!(
            parse_args(&vec_s(&[
                "compose",
                "--pijul-repo",
                "/r",
                "--staging",
                "s",
                "--changes",
                "H1,,H2",
            ])),
            Err(CliError::Usage(_))
        ));
        assert!(matches!(
            parse_args(&vec_s(&[
                "compose",
                "--pijul-repo",
                "/r",
                "--staging",
                "s",
                "--changes",
                "H1",
                "--allow-prefix",
                "crates",
            ])),
            Err(CliError::Usage(_))
        ));
    }

    #[test]
    fn seed_skip_filter_and_prefix_derivation_behave_deterministically() {
        for skipped in [
            ".git",
            ".jj",
            ".pijul",
            ".kiln",
            "target",
            ".kiln-target",
            "result",
            "result-bin",
        ] {
            assert!(should_skip_seed_entry(skipped));
        }
        assert!(!should_skip_seed_entry("crates"));
        assert!(!should_skip_seed_entry("Cargo.toml"));

        let entries = vec![
            PijulSnapshotEntry {
                path: "crates/alpha/lib.rs".to_string(),
                kind: PijulEntryKind::Regular,
                bytes: Vec::new(),
            },
            PijulSnapshotEntry {
                path: "private/secret.txt".to_string(),
                kind: PijulEntryKind::Regular,
                bytes: Vec::new(),
            },
            PijulSnapshotEntry {
                path: "Cargo.toml".to_string(),
                kind: PijulEntryKind::Regular,
                bytes: Vec::new(),
            },
        ];
        assert_eq!(
            derive_allowed_prefixes(&entries, &["private".to_string()]),
            vec!["Cargo.toml".to_string(), "crates".to_string()]
        );
    }
}
