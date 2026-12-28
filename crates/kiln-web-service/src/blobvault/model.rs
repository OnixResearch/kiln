//! Shared cache policy, key, observation, entry, and envelope data types.

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CacheProfile {
    pub schema: String,
    pub directory: std::path::PathBuf,
    pub maximum_entry_bytes: usize,
    pub maximum_total_bytes: u64,
    pub maximum_entries: usize,
    pub maximum_age_seconds: u64,
    pub maximum_files: usize,
    pub projects: Vec<CacheProject>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CacheProject {
    pub project_id: String,
    pub producers: Vec<String>,
    pub toolchains: Vec<String>,
    pub platforms: Vec<String>,
    pub paths: Vec<std::path::PathBuf>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct WorkerCacheProfile {
    pub producer: String,
    pub toolchain: String,
    pub platform: String,
    pub inputs: Vec<std::path::PathBuf>,
    pub paths: Vec<std::path::PathBuf>,
    pub maximum_entry_bytes: usize,
    pub maximum_files: usize,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CacheKey {
    pub project_id: String,
    pub node_id: String,
    pub producer: String,
    pub toolchain: String,
    pub platform: String,
    pub inputs: std::collections::BTreeMap<std::path::PathBuf, String>,
    pub paths: Vec<std::path::PathBuf>,
}

const fn default_none() -> Option<crate::reports::Blake3Hex> {
    None
}

fn local_tier() -> String {
    "local".into()
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CacheObservation {
    pub key: String,
    pub outcome: String,
    pub transferred_bytes: u64,
    pub duration_ms: u64,
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub entry_blake3: Option<crate::reports::Blake3Hex>,
    #[serde(default = "local_tier")]
    pub source_tier: String,
}

impl CacheObservation {
    pub fn permits_publication(&self) -> bool {
        matches!(self.outcome.as_str(), "hit" | "miss")
    }
}

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RestoreOutcome {
    Hit,
    Miss,
    CorruptMiss,
    DisabledInventoryBound,
}

impl RestoreOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hit => "hit",
            Self::Miss => "miss",
            Self::CorruptMiss => "corrupt_miss",
            Self::DisabledInventoryBound => "disabled_inventory_bound",
        }
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CacheRestore {
    pub entry: Option<CacheEnvelope>,
    pub outcome: RestoreOutcome,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CacheFile {
    pub path: std::path::PathBuf,
    pub blake3: crate::reports::Blake3Hex,
    pub body_base64: String,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CacheEntry {
    pub key: CacheKey,
    pub files: Vec<CacheFile>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CacheEnvelope {
    pub entry: CacheEntry,
    pub blake3: crate::reports::Blake3Hex,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublishPhase {
    Receiving,
    Verifying,
    BeforeRename,
    AfterRename,
}
