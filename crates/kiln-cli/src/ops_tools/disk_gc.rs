//! Safe disk garbage collection for stale scratch Cargo targets (`kiln disk-gc`).
//!
//! Scratch `CARGO_TARGET_DIR`s under `/tmp` and dated target directories under
//! `~/.cargo-target` accumulate until a host reaches `0B` free. This tool removes
//! only entries that pass every armor check below; it never runs an arbitrary
//! `rm -rf`.
//!
//! # Armor
//!
//! * [`AllowedRoot`] canonicalizes its root, rejects the filesystem root, and carries
//!   a `&'static` allowlist of name patterns, so patterns cannot come from user input.
//! * [`ValidatedGcTarget`] has private fields and exactly one constructor,
//!   [`ValidatedGcTarget::validate`]. A target exists only if the candidate is not a
//!   symlink, canonicalizes to a direct child of the root (never the root itself),
//!   matches an allowlisted pattern, and its newest mtime anywhere in the tree is at
//!   least `min_age_secs` old.
//! * [`ValidatedGcTarget::delete`] re-checks symlink status and canonical containment
//!   immediately before removal to narrow the scan-to-delete race.
//! * Dry-run is the default; nothing is deleted without `--apply`.

use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;

use super::common::{expand_tilde, sanitize_single_line};

/// Schema identifier of the JSON report.
pub const SCHEMA: &str = "kiln.disk-gc.v1";

/// Name patterns of scratch Cargo target directories under `/tmp`.
pub const TMP_SAFE_PATTERNS: &[&str] = &[
    "kiln-octet-*",
    "octet-w*",
    "cairn-audit-*",
    "cargo-target-*",
    "witness-core-*",
    "kiln-qual*",
    "kiln-hot-ship*",
];

/// Name patterns of dated Cargo target directories under `~/.cargo-target`.
/// The live `debug` and `release` directories are deliberately not matched.
pub const CARGO_TARGET_SAFE_PATTERNS: &[&str] = &["parity-*", "mc-perf-*", "sg-eval*"];

/// Name patterns of stale build artifacts inside `<target>/{debug,release}/deps`,
/// pruned only under `--prune-debug-deps`.
pub const DEPS_SAFE_PATTERNS: &[&str] = &["*.rlib", "*.rmeta", "*.d", "*.o", "*.so"];

/// Default minimum age of `/tmp` scratch targets.
pub const DEFAULT_TMP_MAX_AGE_HOURS: u64 = 24;
/// Default minimum age of dated `~/.cargo-target` directories.
pub const DEFAULT_CARGO_TARGET_MAX_AGE_HOURS: u64 = 72;
/// Default scratch root.
pub const DEFAULT_TMP_ROOT: &str = "/tmp";
/// Default Cargo target root.
pub const DEFAULT_CARGO_TARGET_ROOT: &str = "~/.cargo-target";
/// No root may be configured to delete anything younger than this; an active build
/// must never lose its target.
pub const MIN_ALLOWED_AGE_SECS: u64 = 3_600;
/// Age threshold applied to a root whose filesystem is under free-space pressure.
pub const PRESSURE_MIN_AGE_SECS: u64 = MIN_ALLOWED_AGE_SECS;

const SECS_PER_HOUR: u64 = 3_600;
const BYTES_PER_GIB: u64 = 1 << 30;
const WORKTREE_GC_BINARY: &str = "onix-worktree-gc";
const WORKTREE_SUMMARY_BYTES: usize = 400;

const HELP_TEXT: &str = "\
usage: kiln disk-gc [options]

Remove stale scratch Cargo targets. Dry-run unless --apply is given.

options:
  --apply                         delete the listed entries (default: dry-run)
  --json                          print a `kiln.disk-gc.v1` JSON report
  --tmp-root PATH                 scratch root, repeatable (default: /tmp)
  --cargo-target-root PATH        Cargo target root, repeatable (default: ~/.cargo-target)
  --max-age-hours N               minimum age of scratch targets (default: 24, min 1)
  --cargo-target-max-age-hours N  minimum age of dated cargo targets (default: 72, min 1)
  --prune-debug-deps              also prune stale artifacts in <cargo-root>/{debug,release}/deps
  --min-free-gib N                under pressure (free space below N GiB on a root's
                                  filesystem) lower that root's age threshold to 1 hour
  --worktree-gc                   also run `onix-worktree-gc` (with --apply iff --apply)
  --no-default-tmp-roots          do not fall back to /tmp when no --tmp-root is given
  --no-default-cargo-roots        do not fall back to ~/.cargo-target when no
                                  --cargo-target-root is given (scan zero cargo roots)
  -h, --help                      print this text";

/// Why a candidate was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GcRefusal {
    /// Candidate is a symlink.
    Symlink,
    /// Candidate canonicalizes to the root itself.
    RootItself,
    /// Candidate canonicalizes outside the root.
    OutsideRoot,
    /// Candidate is not a direct child of the root.
    NotDirectChild,
    /// Candidate name is not valid UTF-8.
    NonUtf8Name,
    /// Candidate name matches no allowlisted pattern.
    PatternMismatch,
    /// Candidate is neither a regular file nor a directory.
    UnsupportedFileType,
    /// Candidate's newest mtime is younger than the threshold.
    TooYoung {
        /// Age of the newest entry in the candidate tree.
        age_secs: u64,
        /// Required minimum age.
        min_age_secs: u64,
    },
    /// Root path is not a directory.
    RootNotDirectory,
    /// Root canonicalizes to the filesystem root.
    RootIsFilesystemRoot,
    /// Configured minimum age is below [`MIN_ALLOWED_AGE_SECS`].
    MinAgeTooLow,
    /// Filesystem error while inspecting or removing.
    Io(String),
}

impl GcRefusal {
    /// Stable machine-readable reason code.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Symlink => "symlink",
            Self::RootItself => "root-itself",
            Self::OutsideRoot => "outside-root",
            Self::NotDirectChild => "not-direct-child",
            Self::NonUtf8Name => "non-utf8-name",
            Self::PatternMismatch => "pattern-mismatch",
            Self::UnsupportedFileType => "unsupported-file-type",
            Self::TooYoung { .. } => "too-young",
            Self::RootNotDirectory => "root-not-directory",
            Self::RootIsFilesystemRoot => "root-is-filesystem-root",
            Self::MinAgeTooLow => "min-age-too-low",
            Self::Io(_) => "io-error",
        }
    }
}

impl fmt::Display for GcRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooYoung {
                age_secs,
                min_age_secs,
            } => write!(
                f,
                "too-young: age {age_secs}s is below the {min_age_secs}s threshold"
            ),
            Self::Io(message) => write!(f, "io-error: {message}"),
            other => f.write_str(other.code()),
        }
    }
}

/// Match `name` against a glob where `*` matches any (possibly empty) run of bytes.
#[must_use]
pub fn glob_match(pattern: &str, name: &str) -> bool {
    glob_match_bytes(pattern.as_bytes(), name.as_bytes())
}

fn glob_match_bytes(pattern: &[u8], name: &[u8]) -> bool {
    match pattern.split_first() {
        None => name.is_empty(),
        Some((b'*', rest)) => (0..=name.len()).any(|skip| {
            name.get(skip..)
                .is_some_and(|tail| glob_match_bytes(rest, tail))
        }),
        Some((expected, rest)) => name
            .split_first()
            .is_some_and(|(actual, tail)| actual == expected && glob_match_bytes(rest, tail)),
    }
}

/// A canonicalized directory in which entries matching `patterns` may be collected.
#[derive(Debug, Clone)]
pub struct AllowedRoot {
    path: PathBuf,
    patterns: &'static [&'static str],
    min_age_secs: u64,
}

impl AllowedRoot {
    /// Canonicalize `path` into an allowed root.
    ///
    /// # Errors
    ///
    /// Refuses a missing or non-directory path, the filesystem root, and a
    /// `min_age_secs` below [`MIN_ALLOWED_AGE_SECS`].
    pub fn new(
        path: &Path,
        patterns: &'static [&'static str],
        min_age_secs: u64,
    ) -> Result<Self, GcRefusal> {
        if min_age_secs < MIN_ALLOWED_AGE_SECS {
            return Err(GcRefusal::MinAgeTooLow);
        }
        let canonical = fs::canonicalize(path).map_err(|e| GcRefusal::Io(e.to_string()))?;
        if !canonical.is_dir() {
            return Err(GcRefusal::RootNotDirectory);
        }
        if canonical.parent().is_none() {
            return Err(GcRefusal::RootIsFilesystemRoot);
        }
        Ok(Self {
            path: canonical,
            patterns,
            min_age_secs,
        })
    }

    /// Canonical root path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Minimum age in seconds of a collectable entry.
    #[must_use]
    pub fn min_age_secs(&self) -> u64 {
        self.min_age_secs
    }

    fn matches(&self, name: &str) -> bool {
        self.patterns
            .iter()
            .any(|pattern| glob_match(pattern, name))
    }
}

/// Kind of a collectable entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetKind {
    /// Directory tree.
    Directory,
    /// Regular file.
    File,
}

impl TargetKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Directory => "dir",
            Self::File => "file",
        }
    }
}

/// A path that has passed every containment, pattern, and age check.
///
/// Fields are private and [`ValidatedGcTarget::validate`] is the only constructor.
#[derive(Debug, Clone)]
pub struct ValidatedGcTarget {
    root: PathBuf,
    path: PathBuf,
    kind: TargetKind,
    bytes: u64,
    age_secs: u64,
}

struct TreeStats {
    bytes: u64,
    newest: SystemTime,
}

fn scan_tree(path: &Path, meta: &fs::Metadata) -> Result<TreeStats, GcRefusal> {
    let io = |e: std::io::Error| GcRefusal::Io(e.to_string());
    let mut newest = meta.modified().map_err(io)?;
    let mut bytes = meta.len();
    let mut stack = Vec::new();
    if meta.is_dir() {
        stack.push(path.to_path_buf());
    }
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).map_err(io)? {
            let entry = entry.map_err(io)?;
            let child = fs::symlink_metadata(entry.path()).map_err(io)?;
            newest = newest.max(child.modified().map_err(io)?);
            bytes = bytes.saturating_add(child.len());
            if child.is_dir() {
                stack.push(entry.path());
            }
        }
    }
    Ok(TreeStats { bytes, newest })
}

impl ValidatedGcTarget {
    /// Validate `candidate` against `root` at time `now`.
    ///
    /// # Errors
    ///
    /// Returns the first failed check as a [`GcRefusal`].
    pub fn validate(
        root: &AllowedRoot,
        candidate: &Path,
        now: SystemTime,
    ) -> Result<Self, GcRefusal> {
        let io = |e: std::io::Error| GcRefusal::Io(e.to_string());
        let meta = fs::symlink_metadata(candidate).map_err(io)?;
        if meta.file_type().is_symlink() {
            return Err(GcRefusal::Symlink);
        }
        let canonical = fs::canonicalize(candidate).map_err(io)?;
        if canonical == root.path {
            return Err(GcRefusal::RootItself);
        }
        if !canonical.starts_with(&root.path) {
            return Err(GcRefusal::OutsideRoot);
        }
        if canonical.parent() != Some(root.path.as_path()) {
            return Err(GcRefusal::NotDirectChild);
        }
        let name = canonical
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or(GcRefusal::NonUtf8Name)?;
        if !root.matches(name) {
            return Err(GcRefusal::PatternMismatch);
        }
        let kind = if meta.is_dir() {
            TargetKind::Directory
        } else if meta.is_file() {
            TargetKind::File
        } else {
            return Err(GcRefusal::UnsupportedFileType);
        };
        let stats = scan_tree(&canonical, &meta)?;
        let age_secs = now
            .duration_since(stats.newest)
            .unwrap_or(Duration::ZERO)
            .as_secs();
        if age_secs < root.min_age_secs {
            return Err(GcRefusal::TooYoung {
                age_secs,
                min_age_secs: root.min_age_secs,
            });
        }
        Ok(Self {
            root: root.path.clone(),
            path: canonical,
            kind,
            bytes: stats.bytes,
            age_secs,
        })
    }

    /// Canonical path of the target.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Total apparent size in bytes.
    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Age in seconds of the newest entry at validation time.
    #[must_use]
    pub fn age_secs(&self) -> u64 {
        self.age_secs
    }

    /// Remove the target, re-verifying it is still the same non-symlink direct child.
    ///
    /// # Errors
    ///
    /// Refuses when the path became a symlink or moved, or when removal fails.
    pub fn delete(&self) -> Result<(), GcRefusal> {
        let io = |e: std::io::Error| GcRefusal::Io(e.to_string());
        let meta = fs::symlink_metadata(&self.path).map_err(io)?;
        if meta.file_type().is_symlink() {
            return Err(GcRefusal::Symlink);
        }
        let canonical = fs::canonicalize(&self.path).map_err(io)?;
        if canonical != self.path || canonical.parent() != Some(self.root.as_path()) {
            return Err(GcRefusal::OutsideRoot);
        }
        match self.kind {
            TargetKind::Directory => fs::remove_dir_all(&self.path).map_err(io),
            TargetKind::File => fs::remove_file(&self.path).map_err(io),
        }
    }
}

/// One entry in a root's report.
#[derive(Debug, Clone, Serialize)]
pub struct EntryReport {
    /// Path of the entry.
    pub path: String,
    /// `dir` or `file` when known.
    pub kind: Option<&'static str>,
    /// Age in seconds when validated.
    pub age_secs: Option<u64>,
    /// Apparent size in bytes when validated.
    pub bytes: Option<u64>,
    /// `would-delete`, `deleted`, `skipped`, or `failed`.
    pub outcome: &'static str,
    /// Refusal or failure detail.
    pub reason: Option<String>,
}

/// Report of one scanned root.
#[derive(Debug, Clone, Serialize)]
pub struct RootReport {
    /// Root role label.
    pub label: &'static str,
    /// Root path as configured.
    pub path: String,
    /// `scanned`, `missing`, or `error`.
    pub status: &'static str,
    /// Root-level error.
    pub error: Option<String>,
    /// Allowlisted name patterns.
    pub patterns: Vec<&'static str>,
    /// Age threshold in force for this root.
    pub min_age_secs: u64,
    /// Available bytes on the root's filesystem, when measured.
    pub free_bytes: Option<u64>,
    /// Whether free space was below `--min-free-gib`.
    pub pressure: bool,
    /// Directory entries that matched no pattern.
    pub ignored: usize,
    /// Entries that matched a pattern.
    pub entries: Vec<EntryReport>,
}

/// Aggregate counters.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Totals {
    /// Entries eligible for deletion.
    pub candidates: usize,
    /// Bytes in eligible entries.
    pub candidate_bytes: u64,
    /// Entries deleted.
    pub deleted: usize,
    /// Bytes freed.
    pub freed_bytes: u64,
    /// Pattern-matching entries refused.
    pub skipped: usize,
    /// Deletions or roots that failed.
    pub failed: usize,
}

/// Outcome of the optional `onix-worktree-gc` hook.
#[derive(Debug, Clone, Serialize)]
pub struct WorktreeGcReport {
    /// Whether the binary was launched.
    pub ran: bool,
    /// Whether `--apply` was passed to it.
    pub apply: bool,
    /// Exit code when it ran to completion.
    pub exit_code: Option<i32>,
    /// Launch error.
    pub error: Option<String>,
    /// Tail of its standard output.
    pub summary: String,
}

/// `kiln.disk-gc.v1` report.
#[derive(Debug, Clone, Serialize)]
pub struct DiskGcReport {
    /// Always [`SCHEMA`].
    pub schema: &'static str,
    /// `dry-run` or `apply`.
    pub mode: &'static str,
    /// Wall-clock seconds since the Unix epoch.
    pub now_unix_secs: u64,
    /// Per-root results.
    pub roots: Vec<RootReport>,
    /// Aggregates.
    pub totals: Totals,
    /// Optional worktree hygiene hook result.
    pub worktree_gc: Option<WorktreeGcReport>,
}

/// Parsed command line.
#[derive(Debug, Clone)]
pub struct DiskGcConfig {
    /// Delete instead of reporting.
    pub apply: bool,
    /// Emit JSON.
    pub json: bool,
    /// Scratch roots.
    pub tmp_roots: Vec<PathBuf>,
    /// Cargo target roots.
    pub cargo_target_roots: Vec<PathBuf>,
    /// Scratch minimum age in hours.
    pub tmp_max_age_hours: u64,
    /// Cargo target minimum age in hours.
    pub cargo_target_max_age_hours: u64,
    /// Prune stale `debug/deps` and `release/deps` artifacts.
    pub prune_debug_deps: bool,
    /// Free-space pressure threshold in GiB; `0` disables.
    pub min_free_gib: u64,
    /// Run `onix-worktree-gc`.
    pub worktree_gc: bool,
}

/// Result of argument parsing.
#[derive(Debug)]
pub enum ParsedArgs {
    /// Run with this configuration.
    Run(DiskGcConfig),
    /// Print help.
    Help,
}

struct RootSpec {
    label: &'static str,
    path: PathBuf,
    patterns: &'static [&'static str],
    min_age_secs: u64,
}

fn parse_hours(flag: &str, value: Option<&String>) -> Result<u64, String> {
    let raw = value.ok_or_else(|| format!("{flag} requires a value"))?;
    let hours: u64 = raw
        .parse()
        .map_err(|_| format!("{flag} expects a whole number of hours, got {raw:?}"))?;
    if hours == 0 {
        return Err(format!("{flag} must be at least 1"));
    }
    Ok(hours)
}

/// Parse `kiln disk-gc` arguments.
///
/// # Errors
///
/// Returns a usage message for unknown flags or malformed values.
pub fn parse_args(args: &[String]) -> Result<ParsedArgs, String> {
    let mut cfg = DiskGcConfig {
        apply: false,
        json: false,
        tmp_roots: Vec::new(),
        cargo_target_roots: Vec::new(),
        tmp_max_age_hours: DEFAULT_TMP_MAX_AGE_HOURS,
        cargo_target_max_age_hours: DEFAULT_CARGO_TARGET_MAX_AGE_HOURS,
        prune_debug_deps: false,
        min_free_gib: 0,
        worktree_gc: false,
    };
    let mut no_default_tmp = false;
    let mut no_default_cargo = false;
    let mut idx = 0usize;
    while let Some(arg) = args.get(idx) {
        let value = args.get(idx.saturating_add(1));
        let mut consumed = 2usize;
        match arg.as_str() {
            "-h" | "--help" => return Ok(ParsedArgs::Help),
            "--apply" => {
                cfg.apply = true;
                consumed = 1;
            }
            "--json" => {
                cfg.json = true;
                consumed = 1;
            }
            "--prune-debug-deps" => {
                cfg.prune_debug_deps = true;
                consumed = 1;
            }
            "--worktree-gc" => {
                cfg.worktree_gc = true;
                consumed = 1;
            }
            "--no-default-tmp-roots" => {
                no_default_tmp = true;
                consumed = 1;
            }
            "--no-default-cargo-roots" => {
                no_default_cargo = true;
                consumed = 1;
            }
            "--tmp-root" => cfg.tmp_roots.push(PathBuf::from(
                value.ok_or_else(|| String::from("--tmp-root requires a path"))?,
            )),
            "--cargo-target-root" => cfg.cargo_target_roots.push(expand_tilde(
                value.ok_or_else(|| String::from("--cargo-target-root requires a path"))?,
            )),
            "--max-age-hours" => cfg.tmp_max_age_hours = parse_hours("--max-age-hours", value)?,
            "--cargo-target-max-age-hours" => {
                cfg.cargo_target_max_age_hours =
                    parse_hours("--cargo-target-max-age-hours", value)?;
            }
            "--min-free-gib" => {
                let raw = value.ok_or_else(|| String::from("--min-free-gib requires a value"))?;
                cfg.min_free_gib = raw
                    .parse()
                    .map_err(|_| format!("--min-free-gib expects a whole number, got {raw:?}"))?;
            }
            other => return Err(format!("unknown argument {other:?}")),
        }
        idx = idx.saturating_add(consumed);
    }
    if cfg.tmp_roots.is_empty() && !no_default_tmp {
        cfg.tmp_roots.push(PathBuf::from(DEFAULT_TMP_ROOT));
    }
    if cfg.cargo_target_roots.is_empty() && !no_default_cargo {
        cfg.cargo_target_roots
            .push(expand_tilde(DEFAULT_CARGO_TARGET_ROOT));
    }
    Ok(ParsedArgs::Run(cfg))
}

fn build_specs(cfg: &DiskGcConfig) -> Vec<RootSpec> {
    let tmp_age = cfg.tmp_max_age_hours.saturating_mul(SECS_PER_HOUR);
    let cargo_age = cfg.cargo_target_max_age_hours.saturating_mul(SECS_PER_HOUR);
    let mut specs = Vec::new();
    for path in &cfg.tmp_roots {
        specs.push(RootSpec {
            label: "tmp-scratch",
            path: path.clone(),
            patterns: TMP_SAFE_PATTERNS,
            min_age_secs: tmp_age,
        });
    }
    for path in &cfg.cargo_target_roots {
        specs.push(RootSpec {
            label: "cargo-target-dated",
            path: path.clone(),
            patterns: CARGO_TARGET_SAFE_PATTERNS,
            min_age_secs: cargo_age,
        });
        if cfg.prune_debug_deps {
            for profile in ["debug", "release"] {
                specs.push(RootSpec {
                    label: "cargo-target-deps",
                    path: path.join(profile).join("deps"),
                    patterns: DEPS_SAFE_PATTERNS,
                    min_age_secs: cargo_age,
                });
            }
        }
    }
    specs
}

fn skipped_entry(path: &Path, refusal: &GcRefusal) -> EntryReport {
    EntryReport {
        path: path.display().to_string(),
        kind: None,
        age_secs: match refusal {
            GcRefusal::TooYoung { age_secs, .. } => Some(*age_secs),
            _ => None,
        },
        bytes: None,
        outcome: "skipped",
        reason: Some(refusal.to_string()),
    }
}

fn scan_root(
    spec: &RootSpec,
    cfg: &DiskGcConfig,
    now: SystemTime,
    totals: &mut Totals,
) -> RootReport {
    let mut report = RootReport {
        label: spec.label,
        path: spec.path.display().to_string(),
        status: "scanned",
        error: None,
        patterns: spec.patterns.to_vec(),
        min_age_secs: spec.min_age_secs,
        free_bytes: None,
        pressure: false,
        ignored: 0,
        entries: Vec::new(),
    };
    if !spec.path.exists() {
        report.status = "missing";
        return report;
    }
    if cfg.min_free_gib > 0
        && let Ok(free) = fs2::available_space(&spec.path)
    {
        report.free_bytes = Some(free);
        if free < cfg.min_free_gib.saturating_mul(BYTES_PER_GIB) {
            report.pressure = true;
            report.min_age_secs = report.min_age_secs.min(PRESSURE_MIN_AGE_SECS);
        }
    }
    let root = match AllowedRoot::new(&spec.path, spec.patterns, report.min_age_secs) {
        Ok(root) => root,
        Err(refusal) => {
            report.status = "error";
            report.error = Some(refusal.to_string());
            totals.failed = totals.failed.saturating_add(1);
            return report;
        }
    };
    let read = match fs::read_dir(root.path()) {
        Ok(read) => read,
        Err(e) => {
            report.status = "error";
            report.error = Some(format!("read_dir: {e}"));
            totals.failed = totals.failed.saturating_add(1);
            return report;
        }
    };
    let mut children: Vec<PathBuf> = read.filter_map(Result::ok).map(|e| e.path()).collect();
    children.sort();
    for child in children {
        let matched = child
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(|name| root.matches(name));
        if !matched {
            report.ignored = report.ignored.saturating_add(1);
            continue;
        }
        match ValidatedGcTarget::validate(&root, &child, now) {
            Err(refusal) => {
                totals.skipped = totals.skipped.saturating_add(1);
                report.entries.push(skipped_entry(&child, &refusal));
            }
            Ok(target) => {
                totals.candidates = totals.candidates.saturating_add(1);
                totals.candidate_bytes = totals.candidate_bytes.saturating_add(target.bytes);
                report
                    .entries
                    .push(process_target(&target, cfg.apply, totals));
            }
        }
    }
    report
}

fn process_target(target: &ValidatedGcTarget, apply: bool, totals: &mut Totals) -> EntryReport {
    let mut entry = EntryReport {
        path: target.path.display().to_string(),
        kind: Some(target.kind.as_str()),
        age_secs: Some(target.age_secs),
        bytes: Some(target.bytes),
        outcome: "would-delete",
        reason: None,
    };
    if !apply {
        return entry;
    }
    match target.delete() {
        Ok(()) => {
            entry.outcome = "deleted";
            totals.deleted = totals.deleted.saturating_add(1);
            totals.freed_bytes = totals.freed_bytes.saturating_add(target.bytes);
        }
        Err(refusal) => {
            entry.outcome = "failed";
            entry.reason = Some(refusal.to_string());
            totals.failed = totals.failed.saturating_add(1);
        }
    }
    entry
}

/// Scan every configured root and, when `cfg.apply`, delete validated targets.
#[must_use]
pub fn run_gc(cfg: &DiskGcConfig, now: SystemTime) -> DiskGcReport {
    let mut totals = Totals::default();
    let roots = build_specs(cfg)
        .iter()
        .map(|spec| scan_root(spec, cfg, now, &mut totals))
        .collect();
    DiskGcReport {
        schema: SCHEMA,
        mode: if cfg.apply { "apply" } else { "dry-run" },
        now_unix_secs: now.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()),
        roots,
        totals,
        worktree_gc: None,
    }
}

fn worktree_gc_candidates(current_exe: Option<&Path>) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(dir) = current_exe.and_then(Path::parent)
        && !dir.as_os_str().is_empty()
    {
        candidates.push(dir.join(WORKTREE_GC_BINARY));
    }
    candidates.push(PathBuf::from(WORKTREE_GC_BINARY));
    candidates
}

/// Run `onix-worktree-gc` (beside `current_exe`, then on `PATH`).
#[must_use]
pub fn run_worktree_gc(apply: bool, current_exe: Option<&Path>) -> WorktreeGcReport {
    let mut report = WorktreeGcReport {
        ran: false,
        apply,
        exit_code: None,
        error: None,
        summary: String::new(),
    };
    for candidate in worktree_gc_candidates(current_exe) {
        let mut command = Command::new(&candidate);
        if apply {
            command.arg("--apply");
        }
        match command.output() {
            Ok(output) => {
                report.ran = true;
                report.exit_code = output.status.code();
                let stdout = String::from_utf8_lossy(&output.stdout);
                let tail_start = stdout
                    .char_indices()
                    .map(|(i, _)| i)
                    .find(|&i| stdout.len().saturating_sub(i) <= WORKTREE_SUMMARY_BYTES)
                    .unwrap_or(stdout.len());
                report.summary = sanitize_single_line(
                    stdout.get(tail_start..).unwrap_or_default(),
                    WORKTREE_SUMMARY_BYTES,
                );
                report.error = None;
                return report;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                report.error = Some(format!("{WORKTREE_GC_BINARY} not found"));
            }
            Err(e) => {
                report.error = Some(format!("{}: {e}", candidate.display()));
                return report;
            }
        }
    }
    report
}

fn render_text(report: &DiskGcReport, out: &mut dyn Write) -> std::io::Result<()> {
    writeln!(out, "kiln disk-gc ({})", report.mode)?;
    for root in &report.roots {
        writeln!(
            out,
            "[{}] {} status={} min_age={}s{}",
            root.label,
            root.path,
            root.status,
            root.min_age_secs,
            if root.pressure { " PRESSURE" } else { "" }
        )?;
        if let Some(error) = &root.error {
            writeln!(out, "  error: {error}")?;
        }
        for entry in &root.entries {
            writeln!(
                out,
                "  {} {} bytes={} age={}s{}",
                entry.outcome,
                entry.path,
                entry.bytes.unwrap_or(0),
                entry.age_secs.unwrap_or(0),
                entry
                    .reason
                    .as_ref()
                    .map_or_else(String::new, |r| format!(" ({r})"))
            )?;
        }
    }
    let t = &report.totals;
    writeln!(
        out,
        "totals: candidates={} candidate_bytes={} deleted={} freed_bytes={} skipped={} failed={}",
        t.candidates, t.candidate_bytes, t.deleted, t.freed_bytes, t.skipped, t.failed
    )?;
    if let Some(wt) = &report.worktree_gc {
        writeln!(
            out,
            "worktree-gc: ran={} exit={:?} {}{}",
            wt.ran,
            wt.exit_code,
            wt.error.as_deref().unwrap_or_default(),
            wt.summary
        )?;
    }
    Ok(())
}

/// Execute `kiln disk-gc` with injected clock and executable path. Returns the exit code.
pub fn run_with_io(
    args: &[String],
    now: SystemTime,
    current_exe: Option<&Path>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let cfg = match parse_args(args) {
        Ok(ParsedArgs::Run(cfg)) => cfg,
        Ok(ParsedArgs::Help) => {
            return if writeln!(out, "{HELP_TEXT}").is_ok() {
                0
            } else {
                1
            };
        }
        Err(message) => {
            let _ = writeln!(err, "kiln disk-gc: {message}\n{HELP_TEXT}");
            return 2;
        }
    };
    let mut report = run_gc(&cfg, now);
    if cfg.worktree_gc {
        report.worktree_gc = Some(run_worktree_gc(cfg.apply, current_exe));
    }
    let written = if cfg.json {
        match serde_json::to_string_pretty(&report) {
            Ok(json) => writeln!(out, "{json}"),
            Err(e) => {
                let _ = writeln!(err, "kiln disk-gc: encode report: {e}");
                return 1;
            }
        }
    } else {
        render_text(&report, out)
    };
    if let Err(e) = written {
        let _ = writeln!(err, "kiln disk-gc: write report: {e}");
        return 1;
    }
    let hook_failed = report
        .worktree_gc
        .as_ref()
        .is_some_and(|wt| !wt.ran || wt.exit_code != Some(0));
    i32::from(report.totals.failed > 0 || hook_failed)
}

/// Entry for the `kiln disk-gc` subcommand (arguments after the subcommand name).
#[must_use]
pub fn run_subcommand(args: &[String]) -> i32 {
    let exe = std::env::current_exe().ok();
    let mut stdout = std::io::stdout().lock();
    let mut stderr = std::io::stderr().lock();
    run_with_io(
        args,
        SystemTime::now(),
        exe.as_deref(),
        &mut stdout,
        &mut stderr,
    )
}

#[cfg(test)]
#[path = "disk_gc_tests.rs"]
mod tests;
