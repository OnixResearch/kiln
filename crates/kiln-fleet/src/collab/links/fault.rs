//! Typed failure definitions for `hc` connection storage and host routing.

/// Typed failure returned by [`super::HcConnectionStore`] and connection routing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HcConnectionError {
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
        expected_rv: Option<u64>,
        current_rv: Option<u64>,
    },
    Unavailable {
        code: &'static str,
        message: String,
    },
    Internal {
        code: &'static str,
        message: String,
    },
}

impl HcConnectionError {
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
            expected_rv: None,
            current_rv: None,
        }
    }

    pub(super) fn cas_conflict(expected_rv: u64, current_rv: u64) -> Self {
        Self::Conflict {
            code: "fleet_cas_conflict",
            message: format!(
                "hc connections resource version conflict: expected rv {expected_rv}, current rv {current_rv}"
            ),
            expected_rv: Some(expected_rv),
            current_rv: Some(current_rv),
        }
    }

    pub(super) fn unavailable(code: &'static str, message: impl Into<String>) -> Self {
        Self::Unavailable {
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

    pub(super) fn into_message(self) -> String {
        match self {
            Self::Invalid { message, .. }
            | Self::Forbidden { message, .. }
            | Self::NotFound { message, .. }
            | Self::Conflict { message, .. }
            | Self::Unavailable { message, .. }
            | Self::Internal { message, .. } => message,
        }
    }
}
