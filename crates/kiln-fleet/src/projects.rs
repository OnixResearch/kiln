//! Dynamic Project Management (`kiln.fleet-projects-overlay.v1`).
//!
//! Pure functional core for canonical `owner/repo` validation, slug and
//! checkout hygiene, baseline + overlay merging, and effective `Enrollment`
//! synthesis, paired with a thin atomic temp-file + rename JSON overlay shell
//! stored beside `implementer.database` (`projects-overlay.json`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use kiln_adapter_herdr::HerdrInventory;
use kiln_impl_core::Enrollment;
use serde::{Deserialize, Serialize};

use crate::config::{FleetConfig, MAX_PATH_BYTES, MAX_REPOSITORY_BYTES, read_bounded};
use crate::repositories::MAX_INVENTORY_BYTES;

pub const PROJECTS_OVERLAY_SCHEMA: &str = "kiln.fleet-projects-overlay.v1";
pub const PROJECTS_OVERLAY_FILENAME: &str = "projects-overlay.json";
pub const MAX_PROJECTS_OVERLAY_BYTES: u64 = 512 * 1_024;
pub const MAX_ENROLLED_PROJECTS: usize = 256;
pub const MAX_PROJECT_SLUG_BYTES: usize = 64;
const OVERLAY_FILE_MODE: u32 = 0o600;

/// Operational mode of an enrolled project in `kiln-fleet`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectMode {
    Observed,
    Dispatchable,
}

/// Origin of a project entry in the merged registry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectSource {
    Static,
    Dynamic,
}

/// Effective project record returned by `GET /v1/projects` and `POST /v1/projects/enroll`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRecord {
    pub repository: String,
    pub project: String,
    pub checkout: Option<PathBuf>,
    pub mode: ProjectMode,
    pub source: ProjectSource,
    pub enabled: bool,
    pub cairn_detected: bool,
    pub added_at_ms: u64,
}

/// Persisted dynamic project entry in `projects-overlay.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DynamicProjectEntry {
    pub repository: String,
    pub project: String,
    #[serde(default)]
    pub checkout: Option<PathBuf>,
    pub mode: ProjectMode,
    pub added_at_ms: u64,
}

/// On-disk dynamic project overlay merged over the static baseline.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectsOverlay {
    pub schema: String,
    #[serde(default)]
    pub entries: BTreeMap<String, DynamicProjectEntry>,
    #[serde(default)]
    pub removed: BTreeSet<String>,
}

impl Default for ProjectsOverlay {
    fn default() -> Self {
        Self {
            schema: PROJECTS_OVERLAY_SCHEMA.to_owned(),
            entries: BTreeMap::new(),
            removed: BTreeSet::new(),
        }
    }
}

/// Typed failure returned by [`ProjectRegistry`] operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectError {
    Invalid { code: &'static str, message: String },
    NotFound { code: &'static str, message: String },
    Internal { code: &'static str, message: String },
}

impl ProjectError {
    fn invalid(code: &'static str, message: impl Into<String>) -> Self {
        Self::Invalid {
            code,
            message: message.into(),
        }
    }

    fn not_found(code: &'static str, message: impl Into<String>) -> Self {
        Self::NotFound {
            code,
            message: message.into(),
        }
    }

    fn internal(code: &'static str, message: impl Into<String>) -> Self {
        Self::Internal {
            code,
            message: message.into(),
        }
    }
}

/// Static baseline repository metadata extracted from enrollment, inventory,
/// and `config.cairn_roots`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StaticProjectBaseline {
    pub enrollment_repos: BTreeSet<String>,
    pub inventory_checkouts: BTreeMap<String, PathBuf>,
    pub cairn_roots: BTreeMap<String, PathBuf>,
}

/// Thread-safe dynamic project registry backed by `projects-overlay.json`.
#[derive(Debug)]
pub struct ProjectRegistry {
    overlay_path: PathBuf,
    enrollment_repos: BTreeSet<String>,
    cairn_roots: BTreeMap<String, PathBuf>,
    state: Mutex<RegistryState>,
}

#[derive(Debug)]
struct RegistryState {
    inventory_checkouts: BTreeMap<String, PathBuf>,
    overlay: ProjectsOverlay,
    stage_seq: u64,
}

/// Pure validation of a repository name into canonical lowercase `owner/repo`.
///
/// Rejects empty values, missing `/`, multi-slash paths, `..`, leading/trailing
/// dots on segments, whitespace, control characters, and lengths above
/// [`MAX_REPOSITORY_BYTES`].
///
/// # Errors
/// Returns a descriptive diagnostic when `raw` is not a valid `owner/repo`.
pub fn validate_repo_name(raw: &str) -> Result<String, String> {
    if raw.is_empty() || raw.len() > MAX_REPOSITORY_BYTES {
        return Err(format!(
            "repository must be 1..={MAX_REPOSITORY_BYTES} bytes"
        ));
    }
    if raw
        .bytes()
        .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace() || byte == b'\\')
    {
        return Err(
            "repository must not contain whitespace, backslashes, or control characters".to_owned(),
        );
    }
    if raw.contains("..") {
        return Err("repository must not contain `..`".to_owned());
    }
    let Some((owner, repo)) = raw.split_once('/') else {
        return Err("repository must be formatted as `owner/repo`".to_owned());
    };
    if repo.contains('/') {
        return Err("repository must contain exactly one `/`".to_owned());
    }
    if !is_valid_repo_segment(owner) || !is_valid_repo_segment(repo) {
        return Err(
            "repository owner and name must be non-empty ASCII segments `[a-z0-9._-]` without leading/trailing `.`".to_owned(),
        );
    }
    Ok(format!(
        "{}/{}",
        owner.to_ascii_lowercase(),
        repo.to_ascii_lowercase()
    ))
}

fn is_valid_repo_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && !segment.starts_with('.')
        && !segment.ends_with('.')
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// Pure validation of a short project slug. When `raw` is `None`, derives a
/// canonical slug from the repository name segment after `/`.
///
/// # Errors
/// Returns a diagnostic if the provided slug is empty, oversized, or unsafe.
pub fn validate_project_slug(raw: Option<&str>, canonical_repo: &str) -> Result<String, String> {
    let candidate = match raw {
        Some(value) => value.trim(),
        None => canonical_repo
            .split_once('/')
            .map_or(canonical_repo, |(_, name)| name),
    };
    if candidate.is_empty() || candidate.len() > MAX_PROJECT_SLUG_BYTES {
        return Err(format!(
            "project slug must be 1..={MAX_PROJECT_SLUG_BYTES} bytes"
        ));
    }
    if candidate.contains("..")
        || candidate.contains('/')
        || candidate.contains('\\')
        || !candidate
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        || !candidate
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return Err(
            "project slug must start with an ASCII alphanumeric character and contain only `[A-Za-z0-9._-]`".to_owned(),
        );
    }
    Ok(candidate.to_owned())
}

/// Pure validation of an optional absolute checkout path.
///
/// # Errors
/// Returns a diagnostic if `raw` is relative, oversized, or contains `..` / control chars.
pub fn validate_checkout_path(raw: Option<&Path>) -> Result<Option<PathBuf>, String> {
    let Some(path) = raw else {
        return Ok(None);
    };
    let text = path.to_string_lossy();
    if text.is_empty()
        || text.len() > MAX_PATH_BYTES
        || !path.is_absolute()
        || text.chars().any(char::is_control)
        || path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(
            "checkout path must be an absolute path without `..` or control chars".to_owned(),
        );
    }
    Ok(Some(path.to_path_buf()))
}

/// Derive the overlay file path beside `implementer_database` (`<parent>/projects-overlay.json`).
#[must_use]
pub fn overlay_path_for(implementer_database: &Path) -> PathBuf {
    match implementer_database.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(PROJECTS_OVERLAY_FILENAME),
        _ => PathBuf::from(PROJECTS_OVERLAY_FILENAME),
    }
}

/// Pure merge of the static project baseline with the dynamic overlay.
#[must_use]
pub fn merge_projects<F>(
    baseline: &StaticProjectBaseline,
    overlay: &ProjectsOverlay,
    has_cairn: F,
) -> Vec<ProjectRecord>
where
    F: Fn(&Path) -> bool,
{
    let mut static_repos: BTreeSet<String> = BTreeSet::new();
    let mut enrollment_canonical: BTreeSet<String> = BTreeSet::new();
    for raw in &baseline.enrollment_repos {
        if let Ok(repo) = validate_repo_name(raw) {
            enrollment_canonical.insert(repo.clone());
            static_repos.insert(repo);
        }
    }
    let mut inv_canonical: BTreeMap<String, PathBuf> = BTreeMap::new();
    for (raw, path) in &baseline.inventory_checkouts {
        if let Ok(repo) = validate_repo_name(raw)
            && validate_checkout_path(Some(path)).is_ok()
        {
            inv_canonical.insert(repo.clone(), path.clone());
            static_repos.insert(repo);
        }
    }
    let mut cairn_canonical: BTreeMap<String, PathBuf> = BTreeMap::new();
    for (raw, path) in &baseline.cairn_roots {
        if let Ok(repo) = validate_repo_name(raw)
            && validate_checkout_path(Some(path)).is_ok()
        {
            cairn_canonical.insert(repo.clone(), path.clone());
            static_repos.insert(repo);
        }
    }

    let mut merged: BTreeMap<String, ProjectRecord> = BTreeMap::new();
    for repo in &static_repos {
        if overlay.removed.contains(repo) {
            continue;
        }
        let checkout = cairn_canonical
            .get(repo)
            .cloned()
            .or_else(|| inv_canonical.get(repo).cloned());
        let mode = if enrollment_canonical.contains(repo) {
            ProjectMode::Dispatchable
        } else {
            ProjectMode::Observed
        };
        let project = validate_project_slug(None, repo).unwrap_or_else(|_| repo.clone());
        let cairn_detected = checkout.as_deref().is_some_and(&has_cairn);
        merged.insert(
            repo.clone(),
            ProjectRecord {
                repository: repo.clone(),
                project,
                checkout,
                mode,
                source: ProjectSource::Static,
                enabled: true,
                cairn_detected,
                added_at_ms: 0,
            },
        );
    }

    for (repo_key, entry) in &overlay.entries {
        let Ok(repo) = validate_repo_name(repo_key) else {
            continue;
        };
        if overlay.removed.contains(&repo) {
            continue;
        }
        let source = if static_repos.contains(&repo) {
            ProjectSource::Static
        } else {
            ProjectSource::Dynamic
        };
        let cairn_detected = entry.checkout.as_deref().is_some_and(&has_cairn);
        merged.insert(
            repo.clone(),
            ProjectRecord {
                repository: repo,
                project: entry.project.clone(),
                checkout: entry.checkout.clone(),
                mode: entry.mode,
                source,
                enabled: true,
                cairn_detected,
                added_at_ms: entry.added_at_ms,
            },
        );
    }

    merged.into_values().collect()
}

/// Pure synthesis of the effective `Enrollment` passed to `Implementer`.
///
/// Preserves exact-case static enrollment repositories (unless removed or
/// overridden to `Observed` in the overlay) and merges all active
/// `Dispatchable` dynamic repositories so newly enrolled projects can admit
/// work immediately without restarting `kiln-fleet`.
#[must_use]
pub fn build_effective_enrollment(
    base: &Enrollment,
    overlay: &ProjectsOverlay,
    merged_projects: &[ProjectRecord],
) -> Enrollment {
    let mut repositories = BTreeSet::new();
    for raw in &base.repositories {
        if let Ok(canonical) = validate_repo_name(raw) {
            if overlay.removed.contains(&canonical) {
                continue;
            }
            if let Some(override_entry) = overlay.entries.get(&canonical)
                && override_entry.mode != ProjectMode::Dispatchable
            {
                continue;
            }
            repositories.insert(raw.clone());
        } else {
            repositories.insert(raw.clone());
        }
    }
    for project in merged_projects {
        if project.enabled && project.mode == ProjectMode::Dispatchable {
            repositories.insert(project.repository.clone());
        }
    }
    Enrollment {
        repositories,
        actors: base.actors.clone(),
    }
}

/// Check whether `checkout/.cairn` exists as a non-symlink directory.
#[must_use]
pub fn detect_cairn_dir(checkout: &Path) -> bool {
    let cairn_dir = checkout.join(".cairn");
    fs::symlink_metadata(&cairn_dir)
        .is_ok_and(|meta| !meta.file_type().is_symlink() && meta.is_dir())
}

impl ProjectRegistry {
    /// Load the project registry from static configuration + optional on-disk
    /// `inventory.json` + optional `<db parent>/projects-overlay.json`.
    ///
    /// # Errors
    /// Returns a diagnostic if an existing `projects-overlay.json` is unreadable,
    /// a symlink, malformed, or invalid.
    pub fn load(config: &FleetConfig, base_enrollment: &Enrollment) -> Result<Self, String> {
        let overlay_path = overlay_path_for(&config.implementer.database);
        let overlay = load_overlay_if_present(&overlay_path)?;
        let inventory_checkouts = load_coordinator_inventory_checkouts(config);
        Ok(Self {
            overlay_path,
            enrollment_repos: base_enrollment.repositories.clone(),
            cairn_roots: config.cairn_roots.clone(),
            state: Mutex::new(RegistryState {
                inventory_checkouts,
                overlay,
                stage_seq: 0,
            }),
        })
    }

    /// Update coordinator checkout paths when `HerdrClient` is attached at runtime.
    pub fn refresh_from_inventory(&self, inventory: &HerdrInventory, coordinator_machine: &str) {
        let checkouts = extract_inventory_checkouts(inventory, coordinator_machine);
        if let Ok(mut guard) = self.state.lock() {
            for (repo, path) in checkouts {
                guard.inventory_checkouts.entry(repo).or_insert(path);
            }
        }
    }

    /// Return all active projects sorted by canonical `repository`.
    ///
    /// # Errors
    /// Returns an internal error if the registry mutex is poisoned.
    pub fn list(&self) -> Result<Vec<ProjectRecord>, ProjectError> {
        let guard = self.state.lock().map_err(|_| {
            ProjectError::internal("fleet_projects_lock", "project registry lock is poisoned")
        })?;
        let baseline = StaticProjectBaseline {
            enrollment_repos: self.enrollment_repos.clone(),
            inventory_checkouts: guard.inventory_checkouts.clone(),
            cairn_roots: self.cairn_roots.clone(),
        };
        Ok(merge_projects(&baseline, &guard.overlay, detect_cairn_dir))
    }

    /// Look up one active project by repository name (case-insensitive).
    ///
    /// # Errors
    /// Returns `Invalid` for a malformed repository name, or `NotFound` when absent.
    pub fn get(&self, raw_repo: &str) -> Result<ProjectRecord, ProjectError> {
        let canonical = validate_repo_name(raw_repo)
            .map_err(|msg| ProjectError::invalid("fleet_project_invalid", msg))?;
        let list = self.list()?;
        list.into_iter()
            .find(|project| project.repository == canonical)
            .ok_or_else(|| {
                ProjectError::not_found(
                    "fleet_project_unknown",
                    format!("project `{canonical}` is not enrolled"),
                )
            })
    }

    /// Build the effective `Enrollment` merging static `base` with active dynamic
    /// `Dispatchable` projects.
    #[must_use]
    pub fn effective_enrollment(&self, base: &Enrollment) -> Enrollment {
        let Ok(guard) = self.state.lock() else {
            return base.clone();
        };
        let baseline = StaticProjectBaseline {
            enrollment_repos: self.enrollment_repos.clone(),
            inventory_checkouts: guard.inventory_checkouts.clone(),
            cairn_roots: self.cairn_roots.clone(),
        };
        let merged = merge_projects(&baseline, &guard.overlay, detect_cairn_dir);
        build_effective_enrollment(base, &guard.overlay, &merged)
    }

    /// Enroll or update a dynamic project and atomically persist `projects-overlay.json`.
    ///
    /// # Errors
    /// Returns `Invalid` when input validation or capacity checks fail, or
    /// `Internal` if persistence fails.
    pub fn enroll(
        &self,
        raw_repo: &str,
        raw_slug: Option<&str>,
        raw_checkout: Option<&Path>,
        mode: ProjectMode,
        now_ms: u64,
    ) -> Result<ProjectRecord, ProjectError> {
        let repository = validate_repo_name(raw_repo)
            .map_err(|msg| ProjectError::invalid("fleet_project_invalid", msg))?;
        let project = validate_project_slug(raw_slug, &repository)
            .map_err(|msg| ProjectError::invalid("fleet_project_invalid", msg))?;
        let checkout = validate_checkout_path(raw_checkout)
            .map_err(|msg| ProjectError::invalid("fleet_project_invalid", msg))?;

        let mut guard = self.state.lock().map_err(|_| {
            ProjectError::internal("fleet_projects_lock", "project registry lock is poisoned")
        })?;

        let mut next_overlay = guard.overlay.clone();
        next_overlay.removed.remove(&repository);
        next_overlay.entries.insert(
            repository.clone(),
            DynamicProjectEntry {
                repository: repository.clone(),
                project,
                checkout,
                mode,
                added_at_ms: now_ms,
            },
        );

        let baseline = StaticProjectBaseline {
            enrollment_repos: self.enrollment_repos.clone(),
            inventory_checkouts: guard.inventory_checkouts.clone(),
            cairn_roots: self.cairn_roots.clone(),
        };
        let merged = merge_projects(&baseline, &next_overlay, detect_cairn_dir);
        if merged.len() > MAX_ENROLLED_PROJECTS {
            return Err(ProjectError::invalid(
                "fleet_project_limit",
                format!("enrolled projects cannot exceed {MAX_ENROLLED_PROJECTS}"),
            ));
        }

        let seq = guard.stage_seq.saturating_add(1);
        guard.stage_seq = seq;
        persist_overlay_atomic(&self.overlay_path, &next_overlay, seq)
            .map_err(|msg| ProjectError::internal("fleet_projects_persist", msg))?;
        guard.overlay = next_overlay;

        merged
            .into_iter()
            .find(|item| item.repository == repository)
            .ok_or_else(|| {
                ProjectError::internal(
                    "fleet_projects_persist",
                    "enrolled project missing after merge",
                )
            })
    }

    /// Mark a project removed in `projects-overlay.json` and persist atomically.
    ///
    /// # Errors
    /// Returns `Invalid` for malformed repo names, `NotFound` when the project is
    /// not active, or `Internal` when persistence fails.
    pub fn remove(&self, raw_repo: &str) -> Result<String, ProjectError> {
        let repository = validate_repo_name(raw_repo)
            .map_err(|msg| ProjectError::invalid("fleet_project_invalid", msg))?;

        let mut guard = self.state.lock().map_err(|_| {
            ProjectError::internal("fleet_projects_lock", "project registry lock is poisoned")
        })?;

        let baseline = StaticProjectBaseline {
            enrollment_repos: self.enrollment_repos.clone(),
            inventory_checkouts: guard.inventory_checkouts.clone(),
            cairn_roots: self.cairn_roots.clone(),
        };
        let current = merge_projects(&baseline, &guard.overlay, detect_cairn_dir);
        if !current.iter().any(|item| item.repository == repository) {
            return Err(ProjectError::not_found(
                "fleet_project_unknown",
                format!("project `{repository}` is not active"),
            ));
        }

        let mut next_overlay = guard.overlay.clone();
        next_overlay.entries.remove(&repository);
        next_overlay.removed.insert(repository.clone());

        let seq = guard.stage_seq.saturating_add(1);
        guard.stage_seq = seq;
        persist_overlay_atomic(&self.overlay_path, &next_overlay, seq)
            .map_err(|msg| ProjectError::internal("fleet_projects_persist", msg))?;
        guard.overlay = next_overlay;

        Ok(repository)
    }
}

fn load_coordinator_inventory_checkouts(config: &FleetConfig) -> BTreeMap<String, PathBuf> {
    let Ok(meta) = fs::symlink_metadata(&config.inventory) else {
        return BTreeMap::new();
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return BTreeMap::new();
    }
    let Ok(bytes) = read_bounded(&config.inventory, MAX_INVENTORY_BYTES) else {
        return BTreeMap::new();
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return BTreeMap::new();
    };
    let Ok(inv) = HerdrInventory::from_json(text) else {
        return BTreeMap::new();
    };
    extract_inventory_checkouts(&inv, &config.machine)
}

fn extract_inventory_checkouts(
    inventory: &HerdrInventory,
    coordinator_machine: &str,
) -> BTreeMap<String, PathBuf> {
    let mut checkouts = BTreeMap::new();
    if let Some(machine) = inventory.machine(coordinator_machine) {
        for (repo, raw_path) in &machine.repositories {
            if let Ok(canonical) = validate_repo_name(repo) {
                let path = PathBuf::from(raw_path);
                if validate_checkout_path(Some(&path)).is_ok() {
                    checkouts.insert(canonical, path);
                }
            }
        }
    }
    checkouts
}

fn load_overlay_if_present(path: &Path) -> Result<ProjectsOverlay, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "projects overlay path {} must not be a symlink",
                    path.display()
                ));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ProjectsOverlay::default());
        }
        Err(err) => {
            return Err(format!(
                "cannot inspect projects overlay {}: {err}",
                path.display()
            ));
        }
    }

    let bytes = read_bounded(path, MAX_PROJECTS_OVERLAY_BYTES)?;
    let overlay: ProjectsOverlay = serde_json::from_slice(&bytes)
        .map_err(|err| format!("projects overlay {} is malformed: {err}", path.display()))?;
    if overlay.schema != PROJECTS_OVERLAY_SCHEMA {
        return Err(format!(
            "projects overlay schema must be {PROJECTS_OVERLAY_SCHEMA}"
        ));
    }
    for (key, entry) in &overlay.entries {
        let canonical = validate_repo_name(key)?;
        if canonical != *key || entry.repository != canonical {
            return Err(format!(
                "projects overlay entry `{key}` does not match canonical repository `{canonical}`"
            ));
        }
        validate_project_slug(Some(&entry.project), &canonical)?;
        validate_checkout_path(entry.checkout.as_deref())?;
    }
    for removed in &overlay.removed {
        let canonical = validate_repo_name(removed)?;
        if canonical != *removed {
            return Err(format!(
                "projects overlay removed entry `{removed}` is not canonical lowercase"
            ));
        }
    }
    Ok(overlay)
}

fn persist_overlay_atomic(path: &Path, overlay: &ProjectsOverlay, seq: u64) -> Result<(), String> {
    let encoded = serde_json::to_vec_pretty(overlay)
        .map_err(|err| format!("failed to serialize projects overlay: {err}"))?;
    if u64::try_from(encoded.len()).unwrap_or(u64::MAX) > MAX_PROJECTS_OVERLAY_BYTES {
        return Err(format!(
            "projects overlay exceeds {MAX_PROJECTS_OVERLAY_BYTES} bytes"
        ));
    }

    let parent = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    fs::create_dir_all(parent)
        .map_err(|err| format!("cannot create overlay parent {}: {err}", parent.display()))?;

    let leaf = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("overlay path {} has invalid file name", path.display()))?;
    let temp_path = parent.join(format!(".{leaf}.tmp.{}.{seq}", std::process::id()));

    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp_path)
        .map_err(|err| {
            format!(
                "cannot create overlay temp file {}: {err}",
                temp_path.display()
            )
        })?;

    let write_res = (|| -> Result<(), String> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let perms = fs::Permissions::from_mode(OVERLAY_FILE_MODE);
            file.set_permissions(perms)
                .map_err(|err| format!("cannot chmod overlay temp file: {err}"))?;
        }
        file.write_all(&encoded)
            .map_err(|err| format!("cannot write overlay temp file: {err}"))?;
        file.sync_all()
            .map_err(|err| format!("cannot sync overlay temp file: {err}"))?;
        Ok(())
    })();

    drop(file);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&temp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&temp_path, path) {
        let _ = fs::remove_file(&temp_path);
        return Err(format!("cannot rename overlay temp file: {err}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_repo_name_normalizes_and_rejects_traversal() {
        assert_eq!(
            validate_repo_name("OnixResearch/Kiln"),
            Ok("onixresearch/kiln".to_owned())
        );
        assert_eq!(
            validate_repo_name("brittonr/0x1de"),
            Ok("brittonr/0x1de".to_owned())
        );
        for bad in [
            "",
            "kiln",
            "a/b/c",
            "../kiln",
            "onix/..",
            "onix/.hidden",
            "onix/kiln.",
            "onix/ki ln",
            "onix/kiln\n",
            "onix\\kiln",
            &"a/".repeat(70),
        ] {
            assert!(
                validate_repo_name(bad).is_err(),
                "expected failure for {bad:?}"
            );
        }
    }

    #[test]
    fn validate_slug_and_checkout_enforce_bounds() {
        assert_eq!(
            validate_project_slug(None, "onixresearch/kiln"),
            Ok("kiln".to_owned())
        );
        assert_eq!(
            validate_project_slug(Some("my-slug_1"), "onixresearch/kiln"),
            Ok("my-slug_1".to_owned())
        );
        assert!(validate_project_slug(Some(""), "onixresearch/kiln").is_err());
        assert!(validate_project_slug(Some("../bad"), "onixresearch/kiln").is_err());
        assert!(validate_project_slug(Some("a/b"), "onixresearch/kiln").is_err());

        assert_eq!(validate_checkout_path(None), Ok(None));
        assert_eq!(
            validate_checkout_path(Some(Path::new("/srv/repos/kiln"))),
            Ok(Some(PathBuf::from("/srv/repos/kiln")))
        );
        assert!(validate_checkout_path(Some(Path::new("relative/kiln"))).is_err());
        assert!(validate_checkout_path(Some(Path::new("/srv/../kiln"))).is_err());
        assert!(validate_checkout_path(Some(Path::new("/srv/\0kiln"))).is_err());
    }

    #[test]
    fn merge_projects_and_effective_enrollment_handle_add_update_and_remove() {
        let baseline = StaticProjectBaseline {
            enrollment_repos: BTreeSet::from(["Onix/Kiln".to_owned()]),
            inventory_checkouts: BTreeMap::from([(
                "onix/kiln".to_owned(),
                PathBuf::from("/srv/kiln"),
            )]),
            cairn_roots: BTreeMap::from([("onix/cairn".to_owned(), PathBuf::from("/srv/cairn"))]),
        };
        let mut overlay = ProjectsOverlay::default();
        overlay.entries.insert(
            "onix/noble".to_owned(),
            DynamicProjectEntry {
                repository: "onix/noble".to_owned(),
                project: "noble".to_owned(),
                checkout: Some(PathBuf::from("/srv/noble")),
                mode: ProjectMode::Dispatchable,
                added_at_ms: 42,
            },
        );
        overlay.removed.insert("onix/cairn".to_owned());

        let merged = merge_projects(&baseline, &overlay, |path| path == Path::new("/srv/noble"));
        assert_eq!(merged.len(), 2);
        let kiln = merged
            .iter()
            .find(|item| item.repository == "onix/kiln")
            .unwrap_or_else(|| unreachable!());
        assert_eq!(kiln.mode, ProjectMode::Dispatchable);
        assert_eq!(kiln.source, ProjectSource::Static);
        assert!(!kiln.cairn_detected);

        let noble = merged
            .iter()
            .find(|item| item.repository == "onix/noble")
            .unwrap_or_else(|| unreachable!());
        assert_eq!(noble.mode, ProjectMode::Dispatchable);
        assert_eq!(noble.source, ProjectSource::Dynamic);
        assert!(noble.cairn_detected);

        let base_enrollment = Enrollment {
            repositories: baseline.enrollment_repos.clone(),
            actors: BTreeSet::from(["operator".to_owned()]),
        };
        let effective = build_effective_enrollment(&base_enrollment, &overlay, &merged);
        assert!(effective.repositories.contains("Onix/Kiln"));
        assert!(effective.repositories.contains("onix/kiln"));
        assert!(effective.repositories.contains("onix/noble"));
        assert!(!effective.repositories.contains("onix/cairn"));
    }

    #[test]
    fn overlay_atomic_roundtrip_and_symlink_rejection() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let overlay_path = dir.path().join("projects-overlay.json");

        let mut overlay = ProjectsOverlay::default();
        overlay.entries.insert(
            "onix/demo".to_owned(),
            DynamicProjectEntry {
                repository: "onix/demo".to_owned(),
                project: "demo".to_owned(),
                checkout: Some(dir.path().to_path_buf()),
                mode: ProjectMode::Observed,
                added_at_ms: 100,
            },
        );
        persist_overlay_atomic(&overlay_path, &overlay, 1)?;
        let loaded = load_overlay_if_present(&overlay_path)?;
        assert_eq!(loaded, overlay);

        #[cfg(unix)]
        {
            let link_path = dir.path().join("symlink-overlay.json");
            std::os::unix::fs::symlink(&overlay_path, &link_path).map_err(|e| e.to_string())?;
            assert!(load_overlay_if_present(&link_path).is_err());
        }
        Ok(())
    }
}
