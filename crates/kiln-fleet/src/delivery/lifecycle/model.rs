//! Public types, error variants, and bounded limits for Cairn change packages.

pub const MAX_CAIRN_CHANGE_ID_BYTES: usize = 96;
pub const MAX_CAIRN_ARTIFACT_BYTES: usize = 256 * 1_024;
pub const MAX_CAIRN_REQUEST_BYTES: usize = 16 * 1_024;
pub const MAX_CAIRN_DOMAIN_BYTES: usize = 96;
pub const MAX_CAIRN_SUMMARY_BYTES: usize = 200;
pub const MAX_CAIRN_CHANGES_SCAN: usize = 512;
pub const MAX_CAIRN_SPECS_SCAN: usize = 128;
pub const MAX_CAIRN_DEPS: usize = 64;

pub(super) const MAX_CAIRN_ARTIFACT_BYTES_U64: u64 = 256 * 1_024;
pub(super) const CAIRN_EXEC_TIMEOUT_MS: u64 = 15_000;
pub(super) const CAIRN_EXEC_MAX_OUTPUT_BYTES: usize = 256 * 1_024;
pub(super) const MS_PER_DAY: u64 = 86_400_000;
pub(super) const MAX_TASK_ITEMS: usize = 1_024;
pub(super) const MAX_SPECS_DIRS_VISIT: usize = 256;
pub(super) const MAX_VALIDATION_DIAGNOSTICS: usize = 256;
pub(super) const MAX_PROJECTS_SCAN: usize = 512;
pub(super) const MAX_ARCHIVE_MATCHES_SCAN: usize = 512;

/// Lifecycle stage of a Cairn change package.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CairnStage {
    Proposal,
    Design,
    Tasks,
    Ready,
    Archived,
}

/// Editable markdown artifact inside a Cairn change directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CairnArtifactKind {
    Proposal,
    Design,
    Tasks,
}

impl CairnArtifactKind {
    /// Canonical relative filename inside `.cairn/changes/<change_id>/`.
    #[must_use]
    pub const fn filename(self) -> &'static str {
        match self {
            Self::Proposal => "proposal.md",
            Self::Design => "design.md",
            Self::Tasks => "tasks.md",
        }
    }
}

/// Dependency mutation operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CairnDependAction {
    Add,
    Remove,
}

/// One parsed markdown checklist item from `tasks.md`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TaskItem {
    pub index: usize,
    pub done: bool,
    pub text: String,
}

/// Summary row returned by `GET /v1/cairn/changes` and mutation endpoints.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CairnChangeSummary {
    pub repository: String,
    pub change_id: String,
    pub stage: CairnStage,
    pub archived: bool,
    pub has_proposal: bool,
    pub has_design: bool,
    pub has_tasks: bool,
    pub task_done: u32,
    pub task_total: u32,
    #[serde(default = "crate::runtime::default_false")]
    pub tasks_complete: bool,
    #[serde(default = "crate::runtime::default_false")]
    pub launchable: bool,
    #[serde(default = "crate::runtime::default_false")]
    pub root_ready: bool,
    #[serde(default = "crate::runtime::default_zero_u32")]
    pub incomplete_ancestors: u32,
    #[serde(
        default = "crate::runtime::default_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub launch_block_reason: Option<String>,
    pub depends_on: Vec<String>,
    pub summary: String,
    pub updated_ms: u64,
}

/// Full change inspection payload returned by `GET /v1/cairn/detail`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CairnChangeDetail {
    pub repository: String,
    pub change_id: String,
    pub stage: CairnStage,
    pub archived: bool,
    #[serde(default = "crate::runtime::default_false")]
    pub tasks_complete: bool,
    pub proposal: String,
    pub design: String,
    pub tasks: String,
    pub task_items: Vec<TaskItem>,
    pub depends_on: Vec<String>,
    pub specs: Vec<String>,
    #[serde(default = "crate::runtime::default_empty_string")]
    pub proposal_blake3: String,
    #[serde(default = "crate::runtime::default_empty_string")]
    pub design_blake3: String,
    #[serde(default = "crate::runtime::default_empty_string")]
    pub tasks_blake3: String,
    #[serde(default = "crate::runtime::default_empty_string")]
    pub content_blake3: String,
}

/// Gate validation result returned by `POST /v1/cairn/validate`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CairnValidationResult {
    pub repository: String,
    pub change_id: String,
    pub passed: bool,
    pub stage: CairnStage,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub task_done: u32,
    pub task_total: u32,
    #[serde(default = "crate::runtime::default_false")]
    pub tasks_complete: bool,
}

/// Typed failure returned by Cairn operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CairnError {
    Invalid {
        code: &'static str,
        message: String,
    },
    Forbidden {
        code: &'static str,
        message: String,
    },
    NotFound {
        code: &'static str,
        message: String,
    },
    Conflict {
        code: &'static str,
        message: String,
    },
    CasConflict {
        code: &'static str,
        message: String,
        expected_blake3: String,
        current_blake3: String,
    },
    Internal {
        code: &'static str,
        message: String,
    },
}

impl CairnError {
    pub(super) fn invalid(code: &'static str, message: impl Into<String>) -> Self {
        Self::Invalid {
            code,
            message: message.into(),
        }
    }

    pub(super) fn forbidden(code: &'static str, message: impl Into<String>) -> Self {
        Self::Forbidden {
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

    pub(super) fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self::Conflict {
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
