//! Data model, bounds, and pure validation functions for dynamic project management.

pub const PROJECTS_OVERLAY_SCHEMA: &str = "kiln.fleet-projects-overlay.v1";
pub const PROJECTS_OVERLAY_FILENAME: &str = "projects-overlay.json";
pub const MAX_PROJECTS_OVERLAY_BYTES: u64 = 512 * 1_024;
pub const MAX_ENROLLED_PROJECTS: usize = 256;
pub const MAX_PROJECT_SLUG_BYTES: usize = 64;
pub(super) const OVERLAY_FILE_MODE: u32 = 0o600;

/// Operational mode of an enrolled project in `kiln-fleet`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectMode {
    Observed,
    Dispatchable,
}

/// Origin of a project entry in the merged registry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectSource {
    Static,
    Dynamic,
}

/// Effective project record returned by `GET /v1/projects` and `POST /v1/projects/enroll`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProjectRecord {
    pub repository: String,
    pub project: String,
    pub checkout: Option<std::path::PathBuf>,
    pub mode: ProjectMode,
    pub source: ProjectSource,
    pub enabled: bool,
    pub cairn_detected: bool,
    pub added_at_ms: u64,
}

/// Persisted dynamic project entry in `projects-overlay.json`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DynamicProjectEntry {
    pub repository: String,
    pub project: String,
    #[serde(default = "crate::runtime::default_none")]
    pub checkout: Option<std::path::PathBuf>,
    pub mode: ProjectMode,
    pub added_at_ms: u64,
}

/// On-disk dynamic project overlay merged over the static baseline.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectsOverlay {
    pub schema: String,
    #[serde(default = "crate::runtime::default_empty_map")]
    pub entries: std::collections::BTreeMap<String, DynamicProjectEntry>,
    #[serde(default = "crate::runtime::default_empty_set")]
    pub removed: std::collections::BTreeSet<String>,
}

impl Default for ProjectsOverlay {
    fn default() -> Self {
        Self {
            schema: PROJECTS_OVERLAY_SCHEMA.to_owned(),
            entries: std::collections::BTreeMap::new(),
            removed: std::collections::BTreeSet::new(),
        }
    }
}

/// Typed failure returned by [`super::registry::ProjectRegistry`] operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectError {
    Invalid { code: &'static str, message: String },
    NotFound { code: &'static str, message: String },
    Internal { code: &'static str, message: String },
}

impl ProjectError {
    pub(super) fn invalid(code: &'static str, message: impl Into<String>) -> Self {
        Self::Invalid {
            code,
            message: message.into(),
        }
    }

    pub(super) fn not_found(code: &'static str, message: impl Into<String>) -> Self {
        Self::NotFound {
            code,
            message: message.into(),
        }
    }

    pub(super) fn internal(code: &'static str, message: impl Into<String>) -> Self {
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
    pub enrollment_repos: std::collections::BTreeSet<String>,
    pub inventory_checkouts: std::collections::BTreeMap<String, std::path::PathBuf>,
    pub cairn_roots: std::collections::BTreeMap<String, std::path::PathBuf>,
}

/// Pure validation of a repository name into canonical lowercase `owner/repo`.
///
/// # Errors
/// Returns a descriptive diagnostic when `raw` is not a valid `owner/repo`.
pub fn validate_repo_name(raw: &str) -> Result<String, String> {
    if raw.is_empty() || raw.len() > crate::config::MAX_REPOSITORY_BYTES {
        return Err(format!(
            "repository must be 1..={} bytes",
            crate::config::MAX_REPOSITORY_BYTES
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
pub fn validate_checkout_path(
    raw: Option<&std::path::Path>,
) -> Result<Option<std::path::PathBuf>, String> {
    let Some(path) = raw else {
        return Ok(None);
    };
    let text = path.to_string_lossy();
    if text.is_empty()
        || text.len() > crate::config::MAX_PATH_BYTES
        || !path.is_absolute()
        || text.chars().any(char::is_control)
        || path
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err(
            "checkout path must be an absolute path without `..` or control chars".to_owned(),
        );
    }
    Ok(Some(path.to_path_buf()))
}

/// Derive the overlay file path beside `implementer_database` (`<parent>/projects-overlay.json`).
#[must_use]
pub fn overlay_path_for(implementer_database: &std::path::Path) -> std::path::PathBuf {
    match implementer_database.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(PROJECTS_OVERLAY_FILENAME),
        Some(_) | None => std::path::PathBuf::from(PROJECTS_OVERLAY_FILENAME),
    }
}
