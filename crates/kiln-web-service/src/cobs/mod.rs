//! Read-only native Onix COB observations, separate from CI state and Cairn reduction.

mod git;
mod http;
mod page;
mod store;
mod trace;

pub use self::http::Browser;

const MAX_POLICY_BYTES: usize = 262_144;
const MAX_REPOSITORIES: usize = 64;
const MAX_QUERY_BYTES: usize = 256;
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const DEFAULT_PAGE_LIMIT: usize = 25;
const MAX_PAGE_LIMIT: usize = 100;
pub(super) const MAX_OBJECTS: usize = 4096;
pub(super) const MAX_REF_TIPS: usize = 128;

const NON_CLAIMS: [&str; 3] = [
    "Raw local operation history is not Cairn-reduced lifecycle state or a semantic conflict verdict.",
    "Signatures, actor authority, remote completeness, synchronization and publication are not verified by this view.",
    "Browsing neither mutates COBs nor grants CI, gate, acceptance or release authority.",
];

/// Types this read-only browser can display.
///
/// The six `xyz.onixresearch.*` types are Cairn decision objects. The three
/// Radicle types are native collaboration objects that Kiln observes without
/// reduction, translation or acceptance meaning.
pub(super) const SUPPORTED_TYPES: [(&str, &str); 9] = [
    ("xyz.onixresearch.cairn-change", "Cairn changes"),
    ("xyz.onixresearch.rfd", "RFDs"),
    ("xyz.onixresearch.adr", "ADRs"),
    (
        "xyz.onixresearch.verification-obligation",
        "Verification obligations",
    ),
    ("xyz.onixresearch.release-decision", "Release decisions"),
    ("xyz.onixresearch.policy-exception", "Policy exceptions"),
    ("xyz.radicle.issue", "Radicle issues"),
    ("xyz.radicle.patch", "Radicle patches"),
    ("xyz.radworks.job", "Radicle CI jobs"),
];

pub(super) fn supported_type(type_name: &str) -> bool {
    SUPPORTED_TYPES.iter().any(|(name, _)| *name == type_name)
}

pub(super) fn types() -> Vec<serde_json::Value> {
    SUPPORTED_TYPES
        .iter()
        .map(|(type_name, label)| serde_json::json!({"id": type_name, "label": label}))
        .collect()
}

#[derive(Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct RepositoryPolicy {
    pub id: String,
    pub label: String,
    pub repository_id: String,
    pub git_directory: std::path::PathBuf,
}

#[derive(Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub schema: String,
    pub repositories: Vec<RepositoryPolicy>,
}

impl Profile {
    // r[impl kiln.dashboard.cobs.authority]
    pub fn admit(&self) -> Result<(), String> {
        if self.schema != "kiln.web-cobs.v1" || self.repositories.len() > MAX_REPOSITORIES {
            return Err("COB policy schema or repository bound rejected".into());
        }
        let mut ids = std::collections::BTreeSet::new();
        let mut native_ids = std::collections::BTreeSet::new();
        let mut paths = std::collections::BTreeSet::new();
        for repository in &self.repositories {
            if ids.len() >= MAX_REPOSITORIES
                || !crate::profile::identifier(&repository.id)
                || repository.id.len() > 128
                || repository.label.is_empty()
                || repository.label.len() > 128
                || repository.label.chars().any(char::is_control)
                || repository.repository_id.is_empty()
                || repository.repository_id.len() > 256
                || repository.repository_id.chars().any(char::is_control)
                || !crate::cfgmodel::absolute(&repository.git_directory)
                || !ids.insert(&repository.id)
                || !native_ids.insert(&repository.repository_id)
                || !paths.insert(&repository.git_directory)
            {
                return Err("COB repository policy rejected".into());
            }
        }
        Ok(())
    }

    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        let bytes = crate::worker::files::regular(path, MAX_POLICY_BYTES, false)
            .map_err(|_| "COB policy unavailable or unsafe")?;
        let profile: Self = serde_json::from_slice(&bytes).map_err(|_| "COB policy malformed")?;
        profile.admit()?;
        Ok(profile)
    }
}
