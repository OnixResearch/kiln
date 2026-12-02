//! Typed operator command, authorization privilege, reaction, and routing decision models.

/// Maximum byte length of a free-text command argument (purpose, reason, title, note).
pub const MAX_COMMAND_ARG_BYTES: usize = 512;
/// Maximum rows rendered in a Markdown summary table reply.
pub const MAX_TABLE_ROWS: usize = 25;

/// Emoji reaction feedback posted on operator command messages.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommandReaction {
    Acknowledged,
    Succeeded,
    Failed,
}

impl CommandReaction {
    #[must_use]
    pub const fn emoji_name(self) -> &'static str {
        match self {
            Self::Acknowledged => "eyes",
            Self::Succeeded => "check",
            Self::Failed => "x",
        }
    }
}

/// Required authorization tier for an [`OperatorCommand`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommandPrivilege {
    Read,
    AdminWrite,
}

/// Typed interactive operator command parsed from a Zulip message.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OperatorCommand {
    Help,
    Health,
    Status,
    Machines,
    Claims,
    Work {
        repo: Option<kiln_fleet_core::wire_types::RepoSlug>,
    },
    MergeTrainStatus,
    Swarms,
    Projects,
    PauseHost {
        host: kiln_fleet_core::wire_types::MachineLabel,
        reason: Option<String>,
    },
    ResumeHost {
        host: kiln_fleet_core::wire_types::MachineLabel,
    },
    Claim {
        scope: String,
        purpose: String,
        lease_minutes: Option<u64>,
    },
    Release {
        claim_id: String,
        fence: Option<u64>,
        note: Option<String>,
    },
    AdmitWork {
        repository: kiln_fleet_core::wire_types::RepoSlug,
        title: String,
    },
    MergeEnqueue {
        pr_number: u64,
        repository: kiln_fleet_core::wire_types::RepoSlug,
        head_sha: String,
        author: Option<String>,
        target_branch: Option<String>,
        reviewed: bool,
    },
    MergeDequeue {
        pr_number: u64,
        reason: Option<String>,
    },
    MergePause {
        reason: Option<String>,
    },
    MergeResume,
    MergeFlush,
    LaunchCairn {
        repository: kiln_fleet_core::wire_types::RepoSlug,
        live: bool,
        agent: Option<String>,
        root: Option<String>,
    },
}

impl OperatorCommand {
    /// Whether this command only observes state or mutates/steers Kiln Fleet.
    #[must_use]
    pub const fn privilege(&self) -> CommandPrivilege {
        match self {
            Self::Help
            | Self::Health
            | Self::Status
            | Self::Machines
            | Self::Claims
            | Self::Work { .. }
            | Self::MergeTrainStatus
            | Self::Swarms
            | Self::Projects => CommandPrivilege::Read,
            Self::PauseHost { .. }
            | Self::ResumeHost { .. }
            | Self::Claim { .. }
            | Self::Release { .. }
            | Self::AdmitWork { .. }
            | Self::MergeEnqueue { .. }
            | Self::MergeDequeue { .. }
            | Self::MergePause { .. }
            | Self::MergeResume
            | Self::MergeFlush
            | Self::LaunchCairn { .. } => CommandPrivilege::AdminWrite,
        }
    }
}

/// Pure Kiln Fleet HTTP call planned from an authorized [`OperatorCommand`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PlannedFleetAction {
    /// Reply directly without calling Kiln (e.g. `help`).
    DirectReply(String),
    /// Issue a single HTTP call to Kiln Fleet.
    HttpCall {
        method: &'static str,
        path_and_query: String,
        body: Option<serde_json::Value>,
        command_kind: &'static str,
    },
    /// Release a claim; when `fence` is `None`, the shell first fetches
    /// `GET /v1/claims` to resolve the active claim's exact fence.
    ResolveAndReleaseClaim {
        claim_id: String,
        fence: Option<u64>,
        note: Option<String>,
    },
}

/// Complete pure evaluation result for an incoming Zulip message.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CommandRouteDecision {
    /// Message came from the bridge's own bot account — ignore silently.
    IgnoreSelf,
    /// Message does not start with the configured command prefix or mention trigger.
    NotCommand,
    /// Sender is not authorized for this command (fail-closed).
    Denied {
        actor: String,
        reply: String,
        reaction: CommandReaction,
    },
    /// Trigger matched, but command arguments were malformed; returns concise help.
    Malformed {
        actor: String,
        reply: String,
        reaction: CommandReaction,
    },
    /// Authorized command ready for execution against Kiln Fleet.
    Authorized {
        actor: String,
        command: OperatorCommand,
        action: Box<PlannedFleetAction>,
    },
}
