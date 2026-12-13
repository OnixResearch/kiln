/// Maximum byte length of a finalizer / token / approval path identifier.
pub const MAX_FINALIZER_OR_TOKEN_ID_BYTES: usize = 128;

/// Validation rule for a `{id}` path segment on a Fleet RPC route.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum IdParamKind {
    /// Exact 64-character lowercase hexadecimal BLAKE3 identity.
    HexIdentity,
    /// Bounded ASCII token/finalizer/approval identifier (`[A-Za-z0-9_-]{1,128}`).
    FinalizerOrTokenId,
    /// Route has no `{id}` path parameter.
    None,
}

impl IdParamKind {
    /// Validate a concrete `{id}` path segment against this parameter kind.
    #[must_use]
    pub fn validate(self, value: &str) -> bool {
        match self {
            Self::HexIdentity => crate::wire_types::HexIdentity::parse(value).is_ok(),
            Self::FinalizerOrTokenId => is_finalizer_or_token_id(value),
            Self::None => false,
        }
    }
}

/// Validate a finalizer, API token, or approval path identifier.
#[must_use]
pub fn is_finalizer_or_token_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_FINALIZER_OR_TOKEN_ID_BYTES
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// Typed path-segment validator selected for a `{param}` segment.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ParamValidator {
    MachineLabel,
    PaneHandle,
    Id(IdParamKind),
}

impl ParamValidator {
    /// Resolve the validator for a template parameter name on `route`.
    #[must_use]
    pub const fn for_param(route: super::codes::FleetRpcId, param_name: &str) -> Option<Self> {
        if super::ops::bytes_eq(param_name.as_bytes(), b"name") {
            Some(Self::MachineLabel)
        } else if super::ops::bytes_eq(param_name.as_bytes(), b"pane") {
            Some(Self::PaneHandle)
        } else if super::ops::bytes_eq(param_name.as_bytes(), b"id") {
            Some(Self::Id(route.id_param_kind()))
        } else {
            None
        }
    }

    /// Validate a concrete path segment against this validator.
    #[must_use]
    pub fn validate(self, value: &str) -> bool {
        match self {
            Self::MachineLabel => crate::wire_types::MachineLabel::parse(value).is_ok(),
            Self::PaneHandle => crate::wire_types::PaneHandle::parse(value).is_ok(),
            Self::Id(kind) => kind.validate(value),
        }
    }
}

/// Exhaustive classification of query string grammar accepted by a Fleet route.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum QueryKind {
    None,
    /// Optional `since`, `format`, `wait_ms`, `repo`.
    Watch,
    /// Optional `after`, `wait_ms`.
    Version,
    /// Optional `include`.
    ClaimsList,
    /// Optional `repo`, `repository`.
    ClaimsUnits,
    /// Optional `repo`, `owner`, `tenant`, `mine`.
    WorkList,
    /// Optional `lines`.
    AttemptPane,
    /// Optional `lines`, `format`, `source`, `connection`.
    WindowCapture,
    /// Optional `connection`.
    WindowsConnection,
    /// Optional `machine`, `connection`, `owner`.
    WindowsList,
    /// Optional `history`, `observe`, `connection`.
    WindowsStream,
    /// Optional `since`, `limit`, `seqs`, `member`.
    SwarmBoard,
    /// Optional `up_to_seq`.
    SwarmGraph,
    /// Optional `repository`, `include_archived`.
    CairnChanges,
    /// Optional `repository`, `change`, `archived`.
    CairnDetail,
    /// Optional `since_seq`.
    RolloutStatus,
}

impl QueryKind {
    /// Canonical list of accepted query parameter keys for this route grammar.
    #[must_use]
    pub const fn allowed_keys(self) -> &'static [&'static str] {
        match self {
            Self::None => &[],
            Self::Watch => &["since", "format", "wait_ms", "repo"],
            Self::Version => &["after", "wait_ms"],
            Self::ClaimsList => &["include"],
            Self::ClaimsUnits => &["repo", "repository"],
            Self::WorkList => &["repo", "owner", "tenant", "mine"],
            Self::AttemptPane => &["lines"],
            Self::WindowCapture => &["lines", "format", "source", "connection"],
            Self::WindowsConnection => &["connection"],
            Self::WindowsList => &["machine", "connection", "owner"],
            Self::WindowsStream => &["history", "observe", "connection"],
            Self::SwarmBoard => &["since", "limit", "seqs", "member"],
            Self::SwarmGraph => &["up_to_seq"],
            Self::CairnChanges => &["repository", "include_archived"],
            Self::CairnDetail => &["repository", "change", "archived"],
            Self::RolloutStatus => &["since_seq"],
        }
    }
}
