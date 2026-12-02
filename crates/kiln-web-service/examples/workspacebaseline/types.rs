pub type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

pub const CORPUS_SCHEMA: &str = "kiln.workspace-corpus.v1";
pub const RECEIPT_SCHEMA: &str = "kiln.workspace-baseline.receipt.v2";
/// Largest corpus document the harness admits.
pub const MAX_CORPUS_BYTES: u64 = 256 * 1024;
pub(super) const MAX_FILES: usize = 64;
pub(super) const MAX_PROJECTIONS: usize = 8;
pub(super) const MAX_ATTEMPTS: usize = 4;
pub(super) const MAX_TEXT_BYTES: usize = 4_096;
/// Every overlay is prepared for the first fence of its attempt.
pub(super) const FENCE: u64 = 1;
pub(super) const PRIVATE_DIRECTORY: u32 = 0o700;
pub(super) const SEALED_FILE: u32 = 0o444;
pub(super) const SEALED_EXECUTABLE: u32 = 0o555;
pub(super) const WRITABLE_FILE: u32 = 0o644;
pub(super) const WRITABLE_EXECUTABLE: u32 = 0o755;
pub(super) const NON_CLAIMS: [&str; 2] = [
    "The corpus is synthetic and small; timings describe this host and corpus only.",
    "Local modes and copies are not a confinement boundary against a privileged process.",
];

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CorpusFile {
    pub(super) path: String,
    pub(super) text: String,
    pub(super) executable: bool,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CorpusDependency {
    pub(super) name: String,
    pub(super) identity: kiln_core::types::ContentId,
}

/// The `kiln.workspace-corpus.v1` export of `config/workspace-corpus-contracts.ncl`.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Corpus {
    pub(super) schema: String,
    pub(super) files: Vec<CorpusFile>,
    pub(super) dependencies: Vec<CorpusDependency>,
    pub(super) projections: Vec<kiln_core::projection::ProjectionDefinition>,
    pub(super) attempts: Vec<String>,
}

#[derive(Debug, serde::Serialize)]
pub struct Receipt {
    pub schema: &'static str,
    /// BLAKE3 over the corpus document.
    pub corpus: kiln_core::types::ContentId,
    pub materializer_profile: kiln_core::types::ContentId,
    pub revision: String,
    pub projections: Vec<ProjectionRecord>,
    pub checks: Vec<CheckRecord>,
    /// Measured on this host; never part of the committed expectation.
    pub timings: Vec<Timing>,
    pub non_claims: [&'static str; 2],
}

#[derive(Debug, serde::Serialize)]
pub struct ProjectionRecord {
    pub id: String,
    pub manifest: kiln_core::types::ContentId,
    pub input: kiln_core::types::ContentId,
    pub dependencies: Vec<String>,
    pub entries: Vec<EntryRecord>,
    pub overlays: Vec<OverlayRecord>,
}

#[derive(Debug, serde::Serialize)]
pub struct EntryRecord {
    pub destination: String,
    pub executable: bool,
    pub origin: kiln_core::types::ContentId,
    pub object: String,
}

#[derive(Debug, serde::Serialize)]
pub struct OverlayRecord {
    pub attempt: String,
    pub overlay: kiln_core::types::ContentId,
}

#[derive(Debug, serde::Serialize)]
pub struct CheckRecord {
    pub check: &'static str,
    #[serde(flatten)]
    pub result: Outcome,
}

#[derive(Debug, serde::Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Outcome {
    Passed { detail: String },
    Failed { detail: String },
}

#[derive(Debug, serde::Serialize)]
pub struct Timing {
    pub projection: String,
    pub input_cold_us: u64,
    pub input_reuse_us: u64,
    pub overlays_us: u64,
}

pub(super) struct Overlay {
    pub(super) label: String,
    pub(super) pin: kiln_core::projection::materialization::WorkspacePin,
    pub(super) path: std::path::PathBuf,
}

pub(super) struct View {
    pub(super) id: String,
    pub(super) complete: kiln_core::projection::CompleteProjection,
    pub(super) plan: kiln_core::projection::materialization::MaterializationPlan,
    pub(super) input: std::path::PathBuf,
    pub(super) reused: std::path::PathBuf,
    pub(super) fresh: std::path::PathBuf,
    pub(super) overlays: Vec<Overlay>,
    pub(super) timing: Timing,
}

/// Every file below `root` as (relative path, mode, bytes), in path order.
pub(super) type Snapshot = Vec<(String, u32, Vec<u8>)>;
