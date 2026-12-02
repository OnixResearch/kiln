//! Pure project baseline + overlay merge and effective enrollment synthesis.

const MAX_MERGE_ENTRIES: usize = 4_096;

struct CanonicalBaseline {
    static_repos: std::collections::BTreeSet<String>,
    enrollment: std::collections::BTreeSet<String>,
    inventory: std::collections::BTreeMap<String, std::path::PathBuf>,
    cairn_roots: std::collections::BTreeMap<String, std::path::PathBuf>,
}

fn canonicalize_baseline(baseline: &super::model::StaticProjectBaseline) -> CanonicalBaseline {
    let mut static_repos = std::collections::BTreeSet::new();
    let mut enrollment = std::collections::BTreeSet::new();
    for raw in baseline.enrollment_repos.iter().take(MAX_MERGE_ENTRIES) {
        if let Ok(repo) = super::model::validate_repo_name(raw) {
            enrollment.insert(repo.clone());
            static_repos.insert(repo);
        }
    }
    let mut inventory = std::collections::BTreeMap::new();
    for (raw, path) in baseline.inventory_checkouts.iter().take(MAX_MERGE_ENTRIES) {
        if inventory.len() >= MAX_MERGE_ENTRIES {
            break;
        }
        if let Ok(repo) = super::model::validate_repo_name(raw)
            && super::model::validate_checkout_path(Some(path)).is_ok()
        {
            inventory.insert(repo.clone(), path.clone());
            static_repos.insert(repo);
        }
    }
    let mut cairn_roots = std::collections::BTreeMap::new();
    for (raw, path) in baseline.cairn_roots.iter().take(MAX_MERGE_ENTRIES) {
        if cairn_roots.len() >= MAX_MERGE_ENTRIES {
            break;
        }
        if let Ok(repo) = super::model::validate_repo_name(raw)
            && super::model::validate_checkout_path(Some(path)).is_ok()
        {
            cairn_roots.insert(repo.clone(), path.clone());
            static_repos.insert(repo);
        }
    }
    CanonicalBaseline {
        static_repos,
        enrollment,
        inventory,
        cairn_roots,
    }
}

/// Pure merge of the static project baseline with the dynamic overlay.
#[must_use]
pub fn merge_projects<F>(
    baseline: &super::model::StaticProjectBaseline,
    overlay: &super::model::ProjectsOverlay,
    has_cairn: F,
) -> Vec<super::model::ProjectRecord>
where
    F: Fn(&std::path::Path) -> bool,
{
    let canonical = canonicalize_baseline(baseline);
    let mut merged: std::collections::BTreeMap<String, super::model::ProjectRecord> =
        std::collections::BTreeMap::new();

    for repo in canonical.static_repos.iter().take(MAX_MERGE_ENTRIES) {
        if merged.len() >= MAX_MERGE_ENTRIES {
            break;
        }
        if overlay.removed.contains(repo) {
            continue;
        }
        let checkout = canonical
            .cairn_roots
            .get(repo)
            .cloned()
            .or_else(|| canonical.inventory.get(repo).cloned());
        let mode = if canonical.enrollment.contains(repo) {
            super::model::ProjectMode::Dispatchable
        } else {
            super::model::ProjectMode::Observed
        };
        let project =
            super::model::validate_project_slug(None, repo).unwrap_or_else(|_| repo.clone());
        let has_cairn_dir = checkout.as_deref().is_some_and(&has_cairn);
        merged.insert(
            repo.clone(),
            super::model::ProjectRecord {
                repository: repo.clone(),
                project,
                checkout,
                mode,
                source: super::model::ProjectSource::Static,
                enabled: true,
                cairn_detected: has_cairn_dir,
                added_at_ms: 0,
            },
        );
    }

    for (repo_key, entry) in overlay.entries.iter().take(MAX_MERGE_ENTRIES) {
        if merged.len() >= MAX_MERGE_ENTRIES {
            break;
        }
        let Ok(repo) = super::model::validate_repo_name(repo_key) else {
            continue;
        };
        if overlay.removed.contains(&repo) {
            continue;
        }
        let source = if canonical.static_repos.contains(&repo) {
            super::model::ProjectSource::Static
        } else {
            super::model::ProjectSource::Dynamic
        };
        let has_cairn_dir = entry.checkout.as_deref().is_some_and(&has_cairn);
        merged.insert(
            repo.clone(),
            super::model::ProjectRecord {
                repository: repo,
                project: entry.project.clone(),
                checkout: entry.checkout.clone(),
                mode: entry.mode,
                source,
                enabled: true,
                cairn_detected: has_cairn_dir,
                added_at_ms: entry.added_at_ms,
            },
        );
    }

    merged.into_values().collect()
}

/// Pure synthesis of the effective `Enrollment` passed to `Implementer`.
#[must_use]
pub fn build_effective_enrollment(
    base: &kiln_impl_core::Enrollment,
    overlay: &super::model::ProjectsOverlay,
    merged_projects: &[super::model::ProjectRecord],
) -> kiln_impl_core::Enrollment {
    let mut repositories = std::collections::BTreeSet::new();
    for raw in base.repositories.iter().take(MAX_MERGE_ENTRIES) {
        if let Ok(canonical) = super::model::validate_repo_name(raw) {
            if overlay.removed.contains(&canonical) {
                continue;
            }
            if let Some(override_entry) = overlay.entries.get(&canonical)
                && override_entry.mode != super::model::ProjectMode::Dispatchable
            {
                continue;
            }
            repositories.insert(raw.clone());
        } else {
            repositories.insert(raw.clone());
        }
    }
    for project in merged_projects.iter().take(MAX_MERGE_ENTRIES) {
        if project.enabled && project.mode == super::model::ProjectMode::Dispatchable {
            repositories.insert(project.repository.clone());
        }
    }
    kiln_impl_core::Enrollment {
        repositories,
        actors: base.actors.clone(),
    }
}

/// Check whether `checkout/.cairn` exists as a non-symlink directory.
#[must_use]
pub fn detect_cairn_dir(checkout: &std::path::Path) -> bool {
    let cairn_dir = checkout.join(".cairn");
    std::fs::symlink_metadata(&cairn_dir)
        .is_ok_and(|meta| !meta.file_type().is_symlink() && meta.is_dir())
}
