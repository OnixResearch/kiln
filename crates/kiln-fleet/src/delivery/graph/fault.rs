//! Typed error definitions and domain error conversions for Cairn DAG operations.

/// Typed failure returned by Cairn auto-import and Slurm DAG wave operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CairnDagError {
    InvalidInput { code: &'static str, message: String },
    Forbidden { code: &'static str, message: String },
    NotFound { code: &'static str, message: String },
    Conflict { code: &'static str, message: String },
    NotConfigured { code: &'static str, message: String },
    Unavailable { code: &'static str, message: String },
    Internal { code: &'static str, message: String },
}

impl CairnDagError {
    /// Canonical stable error code string.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidInput { code, .. }
            | Self::Forbidden { code, .. }
            | Self::NotFound { code, .. }
            | Self::Conflict { code, .. }
            | Self::NotConfigured { code, .. }
            | Self::Unavailable { code, .. }
            | Self::Internal { code, .. } => code,
        }
    }

    /// HTTP status code corresponding to this error variant.
    #[must_use]
    pub const fn status(&self) -> u16 {
        match self {
            Self::InvalidInput { .. } => 400,
            Self::Forbidden { .. } => 403,
            Self::NotFound { .. } => 404,
            Self::Conflict { .. } => 409,
            Self::NotConfigured { .. } => 501,
            Self::Unavailable { .. } => 502,
            Self::Internal { .. } => 500,
        }
    }

    /// Human-readable error diagnostic.
    #[must_use]
    pub fn message(&self) -> &str {
        match self {
            Self::InvalidInput { message, .. }
            | Self::Forbidden { message, .. }
            | Self::NotFound { message, .. }
            | Self::Conflict { message, .. }
            | Self::NotConfigured { message, .. }
            | Self::Unavailable { message, .. }
            | Self::Internal { message, .. } => message,
        }
    }
}

impl From<crate::projects::ProjectError> for CairnDagError {
    fn from(error: crate::projects::ProjectError) -> Self {
        match error {
            crate::projects::ProjectError::Invalid { code, message } => {
                Self::InvalidInput { code, message }
            }
            crate::projects::ProjectError::NotFound { code, message } => {
                Self::NotFound { code, message }
            }
            crate::projects::ProjectError::Internal { code, message } => {
                Self::Internal { code, message }
            }
        }
    }
}

impl From<crate::cairn_lifecycle::CairnError> for CairnDagError {
    fn from(error: crate::cairn_lifecycle::CairnError) -> Self {
        match error {
            crate::cairn_lifecycle::CairnError::Invalid { code, message } => {
                Self::InvalidInput { code, message }
            }
            crate::cairn_lifecycle::CairnError::Forbidden { code, message } => {
                Self::Forbidden { code, message }
            }
            crate::cairn_lifecycle::CairnError::NotFound { code, message } => {
                Self::NotFound { code, message }
            }
            crate::cairn_lifecycle::CairnError::Conflict { code, message }
            | crate::cairn_lifecycle::CairnError::CasConflict { code, message, .. } => {
                Self::Conflict { code, message }
            }
            crate::cairn_lifecycle::CairnError::Internal { code, message } => {
                Self::Internal { code, message }
            }
        }
    }
}

impl From<crate::slurm::SlurmError> for CairnDagError {
    fn from(error: crate::slurm::SlurmError) -> Self {
        match error {
            crate::slurm::SlurmError::NotConfigured { message } => Self::NotConfigured {
                code: "slurm_not_configured",
                message,
            },
            crate::slurm::SlurmError::InvalidInput { code, message } => {
                Self::InvalidInput { code, message }
            }
            crate::slurm::SlurmError::Conflict { code, message } => {
                Self::Conflict { code, message }
            }
            crate::slurm::SlurmError::NotFound { message } => Self::NotFound {
                code: "slurm_job_not_found",
                message,
            },
            crate::slurm::SlurmError::Unavailable { code, message } => {
                Self::Unavailable { code, message }
            }
        }
    }
}
