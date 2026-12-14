mod probe;
mod vcs;

const MAX_SCAN_DEPTH: usize = 4;
const MAX_SCAN_ENTRIES_PER_DIR: usize = 256;
const MAX_SCAN_STACK_DIRS: usize = 4096;

#[derive(Clone, Debug)]
struct LocalScanTarget {
    path: std::path::PathBuf,
    hint_kind: Option<kiln_ci_core::repository_catalog::LocalVcs>,
}

struct TargetCollector {
    seen_paths: std::collections::BTreeSet<std::path::PathBuf>,
    targets: Vec<LocalScanTarget>,
    ci_paths: std::collections::BTreeSet<String>,
    source_paths: std::collections::BTreeSet<String>,
    is_truncated: bool,
    root_errors: Vec<String>,
}

pub(super) fn observe_local_checkouts(
    machine: &str,
    projects: &[super::model::ConfiguredProject],
    sources: &[super::model::ConfiguredSource],
    scan_roots: &[std::path::PathBuf],
    now_ms: u64,
) -> super::model::LocalObservation {
    let mut collector = TargetCollector {
        seen_paths: std::collections::BTreeSet::new(),
        targets: Vec::with_capacity(super::MAX_LOCAL_SCAN),
        ci_paths: std::collections::BTreeSet::new(),
        source_paths: std::collections::BTreeSet::new(),
        is_truncated: false,
        root_errors: Vec::with_capacity(scan_roots.len()),
    };
    collect_configured_targets(&mut collector, projects, sources);
    collect_root_targets(&mut collector, scan_roots);

    if collector.targets.len() > super::MAX_LOCAL_SCAN {
        collector.targets.truncate(super::MAX_LOCAL_SCAN);
        collector.is_truncated = true;
    }

    let mut copies = Vec::with_capacity(collector.targets.len());
    for target in &collector.targets {
        let copy = probe::inspect_checkout(machine, &target.path, target.hint_kind, now_ms);
        if kiln_ci_core::repository_catalog::validate_local_copy(&copy).is_ok() {
            copies.push(copy);
        }
    }

    let error = if collector.root_errors.is_empty() {
        None
    } else {
        Some(super::truncate_text(
            &collector.root_errors.join("; "),
            super::MAX_ERROR_BYTES,
        ))
    };

    super::model::LocalObservation {
        copies,
        ci_paths: collector.ci_paths,
        source_paths: collector.source_paths,
        truncated: collector.is_truncated,
        error,
    }
}

fn collect_configured_targets(
    collector: &mut TargetCollector,
    projects: &[super::model::ConfiguredProject],
    sources: &[super::model::ConfiguredSource],
) {
    for project in projects {
        collector
            .ci_paths
            .insert(normalized_path_string(&project.repository_path));
        if collector.targets.len() < super::MAX_LOCAL_SCAN
            && collector.seen_paths.insert(project.repository_path.clone())
        {
            collector.targets.push(LocalScanTarget {
                path: project.repository_path.clone(),
                hint_kind: None,
            });
        }
    }
    for source in sources {
        collector
            .source_paths
            .insert(normalized_path_string(&source.path));
        let hint = match source.kind.as_str() {
            "git" => Some(kiln_ci_core::repository_catalog::LocalVcs::Git),
            "jj" => Some(kiln_ci_core::repository_catalog::LocalVcs::Jj),
            "pijul" => Some(kiln_ci_core::repository_catalog::LocalVcs::Pijul),
            _ => None,
        };
        if collector.targets.len() < super::MAX_LOCAL_SCAN
            && collector.seen_paths.insert(source.path.clone())
        {
            collector.targets.push(LocalScanTarget {
                path: source.path.clone(),
                hint_kind: hint,
            });
        }
    }
}

fn collect_root_targets(collector: &mut TargetCollector, scan_roots: &[std::path::PathBuf]) {
    for root in scan_roots {
        if collector.targets.len() >= super::MAX_LOCAL_SCAN {
            collector.is_truncated = true;
            break;
        }
        let budget = super::MAX_LOCAL_SCAN.saturating_sub(collector.targets.len());
        match discover_scan_root(root, budget, &mut collector.seen_paths) {
            Ok((found, is_root_truncated)) => {
                collector.targets.extend(found);
                if is_root_truncated {
                    collector.is_truncated = true;
                }
            }
            Err(err) => {
                if collector.root_errors.len() < scan_roots.len() {
                    collector.root_errors.push(err);
                }
            }
        }
    }
}

fn discover_scan_root(
    root: &std::path::Path,
    budget: usize,
    seen: &mut std::collections::BTreeSet<std::path::PathBuf>,
) -> Result<(Vec<LocalScanTarget>, bool), String> {
    let meta = std::fs::symlink_metadata(root)
        .map_err(|_| format!("scan root unreadable: {}", root.display()))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(format!(
            "scan root is not a plain directory: {}",
            root.display()
        ));
    }
    let mut is_truncated = false;
    let mut out = Vec::with_capacity(budget);
    let mut stack: Vec<(std::path::PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        if out.len() >= budget {
            is_truncated = true;
            break;
        }
        if depth > 0 && detect_vcs_kind(&dir).is_some() {
            if seen.insert(dir.clone()) {
                out.push(LocalScanTarget {
                    path: dir,
                    hint_kind: None,
                });
            }
            continue;
        }
        if depth >= MAX_SCAN_DEPTH {
            continue;
        }
        let (children, is_dir_truncated) = read_child_dirs(&dir);
        if is_dir_truncated {
            is_truncated = true;
        }
        for child in children.into_iter().rev() {
            if stack.len() >= MAX_SCAN_STACK_DIRS {
                is_truncated = true;
                break;
            }
            stack.push((child, depth.saturating_add(1)));
        }
    }
    Ok((out, is_truncated))
}

fn read_child_dirs(dir: &std::path::Path) -> (Vec<std::path::PathBuf>, bool) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (Vec::new(), false);
    };
    let mut is_truncated = false;
    let mut children = Vec::with_capacity(MAX_SCAN_ENTRIES_PER_DIR);
    for (idx, entry) in entries.enumerate() {
        if idx >= MAX_SCAN_ENTRIES_PER_DIR {
            is_truncated = true;
            break;
        }
        let Ok(entry) = entry else {
            continue;
        };
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with('.') || matches!(name_str, "target" | "node_modules") {
            continue;
        }
        let child_path = entry.path();
        if is_plain_dir(&child_path) {
            children.push(child_path);
        }
    }
    children.sort();
    (children, is_truncated)
}

pub(super) fn normalized_path_string(path: &std::path::Path) -> String {
    super::truncate_text(
        &path.display().to_string(),
        kiln_ci_core::repository_catalog::MAX_PATH_BYTES,
    )
}

pub(super) fn detect_vcs_kind(
    path: &std::path::Path,
) -> Option<kiln_ci_core::repository_catalog::LocalVcs> {
    if is_plain_dir(&path.join(".jj")) {
        return Some(kiln_ci_core::repository_catalog::LocalVcs::Jj);
    }
    if is_plain_dir(&path.join(".pijul")) {
        return Some(kiln_ci_core::repository_catalog::LocalVcs::Pijul);
    }
    if is_plain_dir(&path.join(".git")) || is_plain_file(&path.join(".git")) {
        return Some(kiln_ci_core::repository_catalog::LocalVcs::Git);
    }
    if is_plain_file(&path.join("HEAD")) && is_plain_dir(&path.join("objects")) {
        return Some(kiln_ci_core::repository_catalog::LocalVcs::Git);
    }
    None
}

fn has_plain_file_type(path: &std::path::Path, predicate: fn(&std::fs::Metadata) -> bool) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| !m.file_type().is_symlink() && predicate(&m))
}

pub(super) fn is_plain_dir(path: &std::path::Path) -> bool {
    has_plain_file_type(path, std::fs::Metadata::is_dir)
}

pub(super) fn is_plain_file(path: &std::path::Path) -> bool {
    has_plain_file_type(path, std::fs::Metadata::is_file)
}
