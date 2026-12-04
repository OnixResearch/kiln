//! Herdr pane wire DTOs, attempt lifecycle state, and work queue requests.

/// Scrollback position and viewport height for one Herdr pane.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WirePaneScroll {
    pub offset_from_bottom: u32,
    pub max_offset_from_bottom: u32,
    pub viewport_rows: u16,
}

/// Public wire representation of one Herdr terminal pane.
///
/// Deliberately omits raw `terminal_title` (exposing only
/// `terminal_title_stripped`), making accidental private-title serialization
/// impossible at compile time.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WireHerdrPane {
    pub pane_id: alloc::string::String,
    #[serde(default = "crate::support::empty_string")]
    pub workspace_id: alloc::string::String,
    #[serde(default = "crate::support::empty_string")]
    pub tab_id: alloc::string::String,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub agent_status: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub agent: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        alias = "label",
        skip_serializing_if = "Option::is_none"
    )]
    pub pane_label: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub cwd: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub foreground_cwd: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub focused: Option<bool>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub seen: Option<bool>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub terminal_title_stripped: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub scroll: Option<WirePaneScroll>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub revision: Option<u64>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub terminal_id: Option<alloc::string::String>,
    /// OSC 7501 blocked sub-kind (`permission`, `question`, `auth`).
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub status_kind: Option<alloc::string::String>,
    /// Agent's own OSC 7501 status message.
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub status_msg: Option<alloc::string::String>,
    /// OSC 7501 progress percentage (`0..=100`).
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub status_progress: Option<u8>,
    /// Epoch milliseconds when the OSC 7501 status last changed.
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub status_ms: Option<u64>,
    /// Monotonic Herdr Core turn counter (increments when status leaves `working`).
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub turn: Option<u64>,
    /// Completed turns since `herdr.seen` was last acknowledged.
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub unseen_turns: Option<u64>,
    /// Live foreground OS process name inside the terminal (`cargo`, `nix`, `omp`, etc.).
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub foreground_cmd: Option<alloc::string::String>,
    /// Parent terminal address (`t3`) when spawned as a subagent.
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub parent_pane_id: Option<alloc::string::String>,
    /// Whether the program has emitted an OSC 7501 status report.
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub osc7501_reported: Option<bool>,
    /// Terminal multiplexer backend owning this pane (`"hc"`, `"herdr"`, or `"rex"`).
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub backend: Option<alloc::string::String>,
    /// TCP listening ports inside this terminal (from Rex `com.superlogical.terminal.ports`, bounded to 16).
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub listening_ports: Option<alloc::vec::Vec<u16>>,
    /// Redacted program name from OSC 7577 Program Resume (e.g. `"claude"`, `"nvim"`; never argv flags or env secrets).
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub resume_program: Option<alloc::string::String>,
    /// Total active OSC 7501 status records on this terminal (root + hierarchical child `id` tasks).
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub status_records_count: Option<u16>,
}

/// Coarse lifecycle classification for an attempt on the wire.
///
/// Prevents UI and API code from treating terminal or unrecognized attempts as
/// active live work.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum AttemptLifecycleState {
    Active,
    Terminal,
    #[default]
    Unknown,
}

impl AttemptLifecycleState {
    /// Classify a wire `state` / `phase` string from `/v1/attempts`.
    #[must_use]
    pub fn from_wire_state(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "active" | "claimed" | "executing" | "candidate_produced" | "verifying" => Self::Active,
            "terminal" | "verified" | "blocked" | "failed" | "cancelled" | "superseded" => {
                Self::Terminal
            }
            _ => Self::Unknown,
        }
    }

    /// Returns `true` strictly for live non-terminal attempts.
    #[must_use]
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Active)
    }

    /// Returns `true` strictly for finished terminal attempts.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Terminal)
    }

    /// Canonical wire label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Terminal => "terminal",
            Self::Unknown => "unknown",
        }
    }
}

impl serde::Serialize for AttemptLifecycleState {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> serde::Deserialize<'de> for AttemptLifecycleState {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = <alloc::string::String as serde::Deserialize>::deserialize(deserializer)?;
        Ok(Self::from_wire_state(&raw))
    }
}

/// Request payload for `POST /v1/work/admit`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkAdmitRequest {
    pub repository: crate::surface::frames::RepoSlug,
    pub title: alloc::string::String,
    pub requested_outcome: alloc::string::String,
    #[serde(default = "crate::surface::frames::WorkPriority::default_operator")]
    pub priority: crate::surface::frames::WorkPriority,
    #[serde(default = "crate::support::vec")]
    pub permitted_paths: alloc::vec::Vec<alloc::string::String>,
    #[serde(default = "crate::support::true_flag")]
    pub interactive: bool,
    #[serde(default = "crate::surface::frames::AttemptBudget::default_operator")]
    pub budget_attempts: crate::surface::frames::AttemptBudget,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub tenant: Option<crate::surface::frames::TenantId>,
}

/// Request payload for `POST /v1/work/{id}/priority`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkPriorityRequest {
    pub priority: crate::surface::frames::WorkPriority,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_rv: Option<u64>,
}

/// Request payload for `POST /v1/work/{id}/reset-budget`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkResetBudgetRequest {
    pub add_attempts: crate::surface::frames::AttemptBudget,
}

/// Request payload for `POST /v1/work/{id}/promote-fleet`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkPromoteFleetRequest {
    pub interactive: bool,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub permitted_paths: Option<alloc::vec::Vec<alloc::string::String>>,
}

/// Request payload for `POST /v1/work/{id}/cancel`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkCancelRequest {
    pub reason: alloc::string::String,
}
