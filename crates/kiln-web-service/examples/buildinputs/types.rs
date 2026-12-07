pub type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
pub(super) type Planned = std::result::Result<
    kiln_review_core::projection::build_inputs::BuildInputPlan,
    Vec<kiln_types::Diagnostic>,
>;

pub const CORPUS_SCHEMA: &str = "kiln.build-input-corpus.v1";
pub const RECEIPT_SCHEMA: &str = "kiln.build-input.qualification.receipt.v1";
/// Largest corpus document the harness admits.
pub const MAX_CORPUS_BYTES: u64 = 256 * 1024;
/// Where each execution's bounded output is kept, below the scratch directory.
pub const LOG_DIRECTORY: &str = "logs";
/// Where the committed corpus keeps its working files, below the scratch
/// directory.
pub const CHECKOUT_DIRECTORY: &str = "checkout";
pub(super) const MAX_FILES: usize = 64;
pub(super) const MAX_PROJECTS: usize = 8;
pub(super) const MAX_CASES: usize = 8;
pub(super) const MAX_TEXT_BYTES: usize = 4_096;
pub(super) const MAX_ID_BYTES: usize = 64;
/// Every overlay is prepared for the first fence of its case's attempt.
pub(super) const FENCE: u64 = 1;
pub(super) const PRIVATE_DIRECTORY: u32 = 0o700;
pub(super) const SOURCE_FILE: u32 = 0o644;
pub(super) const SOURCE_EXECUTABLE: u32 = 0o755;
/// Longest one planned command may run.
pub(super) const COMMAND_TIMEOUT_MS: u64 = 600_000;
/// Longest one toolchain version query may run.
pub(super) const VERSION_TIMEOUT_MS: u64 = 30_000;
/// Output retained per stream of one execution.
pub(super) const OUTPUT_BYTES: usize = 64 * 1024;
pub(super) const POLL_INTERVAL_MS: u64 = 20;
pub(super) const TEARDOWN_TIMEOUT_MS: u64 = 5_000;
/// Variables the runner owns; a declared environment may not name them.
pub(super) const RUNNER_VARIABLES: [&str; 4] = ["CARGO_HOME", "CARGO_TARGET_DIR", "HOME", "PATH"];
pub(super) const NON_CLAIMS: [&str; 4] = [
    "A plan shows that declared inputs are present; only these executions show that this corpus builds with this toolchain.",
    "Absolute paths, Cargo configuration above the overlay and the host toolchain are outside the plan; no restricted runtime confined the commands.",
    "Plans and diagnostics name every path; they are controller facts, not results for a restricted worker.",
    "The corpus is synthetic and small; timings describe this host only.",
];

#[derive(Clone, Copy, Debug)]
pub struct ToolchainInput<'a> {
    pub cargo: &'a std::path::Path,
    pub path: &'a std::ffi::OsStr,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CorpusFile {
    pub(super) path: String,
    pub(super) text: String,
    pub(super) executable: bool,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Project {
    pub(super) id: String,
    pub(super) scope: kiln_ci_core::monorepo::ProjectScope,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Case {
    pub(super) id: String,
    pub(super) definition: kiln_review_core::projection::ProjectionDefinition,
    pub(super) request: kiln_review_core::projection::build_inputs::BuildRequest,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SharedEdit {
    pub(super) case: String,
    pub(super) file: CorpusFile,
}

/// The `kiln.build-input-corpus.v1` export of `config/build-input-contracts.ncl`.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Corpus {
    pub(super) schema: String,
    pub(super) files: Vec<CorpusFile>,
    pub(super) projects: Vec<Project>,
    pub(super) cases: Vec<Case>,
    pub(super) shared_edit: SharedEdit,
}

#[derive(Debug, serde::Serialize)]
pub struct Receipt {
    pub schema: &'static str,
    /// BLAKE3 over the corpus document.
    pub corpus: kiln_types::ContentId,
    pub revision: String,
    pub toolchain: Toolchain,
    pub cases: Vec<CaseRecord>,
    pub shared_edit: EditRecord,
    /// Measured on this host; never part of the committed expectation.
    pub timings: Vec<Timing>,
    pub non_claims: [&'static str; 4],
}

#[derive(Debug, serde::Serialize)]
pub struct Toolchain {
    /// Toolchain versions the requests declare.
    pub declared: std::collections::BTreeSet<String>,
    /// `cargo --version` and `rustc --version` under the cleared environment,
    /// when commands were run; never part of the committed expectation.
    pub observed: Option<Observed>,
}

#[derive(Debug, serde::Serialize)]
pub struct Observed {
    pub cargo: String,
    pub rustc: String,
}

#[derive(Debug, serde::Serialize)]
pub struct CaseRecord {
    pub id: String,
    pub plan: PlanRecord,
    pub execution: Execution,
}

#[derive(Debug, serde::Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum PlanRecord {
    Planned {
        identity: kiln_types::ContentId,
        build_root: String,
        packages: Vec<String>,
        inputs: Vec<InputRecord>,
        external_packages: kiln_review_core::projection::build_inputs::ExternalPackages,
        /// Identity of the materialized immutable input.
        materialized: kiln_types::ContentId,
    },
    Refused {
        stage: &'static str,
        diagnostics: Vec<kiln_types::Diagnostic>,
    },
}

#[derive(Debug, serde::Serialize)]
pub struct InputRecord {
    pub path: String,
    pub role: kiln_review_core::projection::build_inputs::InputRole,
}

#[derive(Debug, serde::Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Execution {
    Passed {
        sources_unchanged: bool,
    },
    Failed {
        exit_code: Option<i32>,
        sources_unchanged: bool,
    },
    TimedOut,
    NotRun {
        reason: &'static str,
    },
}

#[derive(Debug, serde::Serialize)]
pub struct EditRecord {
    pub case: String,
    /// Origins of the overlay entries the edit changed.
    pub changed: Vec<String>,
    pub projects: Vec<ProjectRecord>,
    pub decisions: kiln_ci_core::monorepo::AffectedSet,
}

#[derive(Debug, serde::Serialize)]
pub struct ProjectRecord {
    pub project: String,
    pub affected: bool,
    /// Whether the editing view holds any file of the project.
    pub in_view: bool,
}

#[derive(Debug, serde::Serialize)]
pub struct Timing {
    pub case: String,
    pub plan_us: u64,
    pub materialize_us: Option<u64>,
    pub execute_us: Option<u64>,
}

/// A planned and materialized case.
pub(super) struct View {
    pub(super) complete: kiln_review_core::projection::CompleteProjection,
    pub(super) materialized: kiln_review_core::projection::materialization::MaterializationPlan,
    pub(super) input: std::path::PathBuf,
    pub(super) overlay: std::path::PathBuf,
}

/// Every file below a root as (relative path, mode, bytes), in path order.
pub(super) type Snapshot = Vec<(String, u32, Vec<u8>)>;
