//! Local checkout discovery, VCS detection, Cairn counting, and tool resolution.

struct CandidateSet {
    candidates: Vec<std::path::PathBuf>,
    seen: std::collections::BTreeSet<std::path::PathBuf>,
}

impl CandidateSet {
    const fn new() -> Self {
        Self {
            candidates: Vec::new(),
            seen: std::collections::BTreeSet::new(),
        }
    }

    fn is_at_limit(&self) -> bool {
        self.candidates.len() >= super::types::MAX_LOCAL_COPIES_PER_HOST
    }

    fn insert_unique(&mut self, path: std::path::PathBuf) {
        let key = canonical_or_owned(&path);
        if self.seen.insert(key) && !self.is_at_limit() {
            self.candidates.push(path);
        }
    }
}

pub(super) fn discover_local_checkouts(
    coordinator_inventory: Option<&kiln_adapter_herdr::HerdrMachine>,
    scan_roots: &[std::path::PathBuf],
) -> (Vec<std::path::PathBuf>, bool) {
    let mut set = CandidateSet::new();
    let mut is_truncated = false;

    if let Some(machine) = coordinator_inventory {
        for raw_path in machine.repositories.values() {
            if set.is_at_limit() {
                is_truncated = true;
                break;
            }
            set.insert_unique(std::path::PathBuf::from(raw_path));
        }
    }

    for root in scan_roots {
        if set.is_at_limit() {
            is_truncated = true;
            break;
        }
        let Ok(meta) = std::fs::symlink_metadata(root) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        if scan_shallow_root(root, &mut set) {
            is_truncated = true;
        }
    }

    (set.candidates, is_truncated)
}

fn scan_shallow_root(root: &std::path::Path, set: &mut CandidateSet) -> bool {
    let mut is_truncated = false;
    for depth1 in sorted_dir_entries(root, &mut is_truncated) {
        if set.is_at_limit() {
            return true;
        }
        if detect_vcs(&depth1).is_some() {
            set.insert_unique(depth1);
            continue;
        }
        if super::types::MAX_SCAN_DEPTH >= 2 && scan_depth_two(&depth1, set, &mut is_truncated) {
            return true;
        }
    }
    is_truncated
}

fn scan_depth_two(
    parent: &std::path::Path,
    set: &mut CandidateSet,
    is_truncated: &mut bool,
) -> bool {
    for depth2 in sorted_dir_entries(parent, is_truncated) {
        if set.is_at_limit() {
            return true;
        }
        if detect_vcs(&depth2).is_some() {
            set.insert_unique(depth2);
        }
    }
    false
}

fn sorted_dir_entries(dir: &std::path::Path, is_truncated: &mut bool) -> Vec<std::path::PathBuf> {
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for (index, entry) in read_dir.enumerate() {
        if index >= super::types::MAX_SCAN_ENTRIES_PER_DIR {
            *is_truncated = true;
            break;
        }
        let Ok(entry) = entry else {
            continue;
        };
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let rel_bytes = name.as_encoded_bytes().to_vec();
        let Ok(rel_path) = bounded_tree_core::RelativePath::new(vec![rel_bytes]) else {
            continue;
        };
        if rel_path.encoded_bytes() > 255 {
            continue;
        }
        let path = entry.path();
        if is_plain_dir(&path) && entries.len() < super::types::MAX_SCAN_ENTRIES_PER_DIR {
            entries.push(path);
        }
    }
    entries.sort();
    entries
}

fn canonical_or_owned(path: &std::path::Path) -> std::path::PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Detect VCS kind in priority order: `.jj` -> `jj`, `.pijul` -> `pijul`, `.git` -> `git`.
#[must_use]
pub fn detect_vcs(path: &std::path::Path) -> Option<kiln_ci_core::repository_catalog::LocalVcs> {
    if is_plain_dir(&path.join(".jj")) {
        return Some(kiln_ci_core::repository_catalog::LocalVcs::Jj);
    }
    if is_plain_dir(&path.join(".pijul")) {
        return Some(kiln_ci_core::repository_catalog::LocalVcs::Pijul);
    }
    if is_git_marker(&path.join(".git")) {
        return Some(kiln_ci_core::repository_catalog::LocalVcs::Git);
    }
    None
}

pub(super) use crate::base::is_non_symlink_dir as is_plain_dir;

pub(super) fn is_git_marker(path: &std::path::Path) -> bool {
    std::fs::symlink_metadata(path)
        .is_ok_and(|meta| !meta.file_type().is_symlink() && (meta.is_dir() || meta.is_file()))
}

/// Count immediate subdirectories under `<repo>/.cairn/changes/` (read-only).
#[must_use]
pub fn count_cairn_changes(repo_path: &std::path::Path) -> Option<u32> {
    let changes_dir = repo_path.join(".cairn").join("changes");
    let meta = match std::fs::symlink_metadata(&changes_dir) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Some(0),
        Err(_) => return None,
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return None;
    }
    let Ok(entries) = std::fs::read_dir(&changes_dir) else {
        return None;
    };
    let mut count = 0_u32;
    for (index, entry) in entries.enumerate() {
        if index >= super::types::MAX_CAIRN_CHANGES {
            break;
        }
        let Ok(entry) = entry else {
            continue;
        };
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        if is_plain_dir(&entry.path()) {
            count = count.saturating_add(1);
        }
    }
    Some(count)
}

pub(super) fn resolve_tools(
    config: &crate::config::FleetConfig,
    inventory: Option<&kiln_adapter_herdr::HerdrInventory>,
) -> super::types::VcsTools {
    let mut environment: Vec<(std::ffi::OsString, std::ffi::OsString)> = Vec::new();
    let mut search_paths: Vec<std::path::PathBuf> = Vec::new();

    if let Some(inv) = inventory {
        for (key, value) in inv
            .environment
            .entries()
            .into_iter()
            .take(super::types::MAX_TOOL_ENV_ENTRIES)
        {
            environment.push((
                std::ffi::OsString::from(key),
                std::ffi::OsString::from(value),
            ));
        }
        search_paths.extend(
            std::env::split_paths(&inv.environment.path).take(super::types::MAX_TOOL_SEARCH_PATHS),
        );
    } else {
        if let Some(home) = crate::runtime::env_var_os("HOME") {
            environment.push((std::ffi::OsString::from("HOME"), home));
        }
        if let Some(path) = crate::runtime::env_var_os("PATH") {
            environment.push((std::ffi::OsString::from("PATH"), path));
        }
    }
    if let Some(env_path) = crate::runtime::env_var_os("PATH") {
        let remaining = super::types::MAX_TOOL_SEARCH_PATHS.saturating_sub(search_paths.len());
        search_paths.extend(std::env::split_paths(&env_path).take(remaining));
    }

    let git = config
        .capture
        .as_ref()
        .map(|capture| capture.git.clone())
        .filter(|path| path.is_file())
        .or_else(|| find_binary("git", &search_paths));
    let jj = find_binary("jj", &search_paths);
    let pijul = find_binary("pijul", &search_paths);

    super::types::VcsTools {
        git,
        jj,
        pijul,
        environment,
    }
}

fn find_binary(name: &str, search_paths: &[std::path::PathBuf]) -> Option<std::path::PathBuf> {
    for dir in search_paths {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    for fallback in [
        "/run/current-system/sw/bin",
        "/usr/local/bin",
        "/usr/bin",
        "/bin",
    ] {
        let candidate = std::path::Path::new(fallback).join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}
