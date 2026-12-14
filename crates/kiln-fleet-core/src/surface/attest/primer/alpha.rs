/// Exhaustive allowlisted coding agent kinds for Cairn DAG Slurm launches.
///
/// Shared across `kiln-fleet-core`, `kiln-fleet`, and `kiln-cockpit-gui` so
/// adding a new agent kind forces compile-time exhaustiveness in command
/// builders and UI selectors.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum CairnAgentKind {
    /// Antigravity CLI launched with native swarm-coordinator instructions.
    AgySwarm,
    /// Single-agent Antigravity CLI (`agy --print`).
    Agy,
    /// Oh-My-Pi coding agent (`omp --print`).
    Omp,
    /// Claude Code CLI (`claude --print`).
    Claude,
    /// Codex CLI (`codex exec`).
    Codex,
}

impl CairnAgentKind {
    /// All allowlisted variants in UI display order.
    pub const ALL: [Self; 5] = [
        Self::AgySwarm,
        Self::Agy,
        Self::Omp,
        Self::Claude,
        Self::Codex,
    ];

    /// Canonical wire string for this agent kind.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AgySwarm => "agy-swarm",
            Self::Agy => "agy",
            Self::Omp => "omp",
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    /// Parse a wire string (case-insensitive, trimmed) into [`Self`].
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        Self::ALL
            .into_iter()
            .find(|kind| trimmed.eq_ignore_ascii_case(kind.as_str()))
    }
}

/// Allowlisted coding agent kinds for Cairn DAG Slurm launches.
pub const ALLOWED_CAIRN_AGENT_KINDS: [&str; 5] = [
    CairnAgentKind::AgySwarm.as_str(),
    CairnAgentKind::Agy.as_str(),
    CairnAgentKind::Omp.as_str(),
    CairnAgentKind::Claude.as_str(),
    CairnAgentKind::Codex.as_str(),
];
/// Default coding agent kind when omitted.
pub const DEFAULT_CAIRN_DAG_AGENT_KIND: &str = CairnAgentKind::AgySwarm.as_str();
/// Maximum dependencies permitted on one Cairn change.
pub const MAX_CAIRN_DEPS: usize = 64;
/// Maximum byte length for bounded single-line operator/UI text fields.
pub const MAX_ACTION_TEXT_BYTES: usize = 4_096;
/// Maximum byte length for Cairn artifact markdown content (256 KiB).
pub const MAX_CAIRN_ARTIFACT_BYTES: usize = 256 * 1_024;
/// Maximum byte length for a Slurm partition identifier.
pub const MAX_SLURM_PARTITION_BYTES: usize = 64;
/// Minimum Slurm memory request in MiB.
pub const MIN_SLURM_MEMORY_MB: u64 = 256;
/// Fallback ceiling on CPUs when Slurm is unconfigured (dry-run validation).
pub const MAX_SLURM_CPUS_LIMIT: u32 = 256;
/// Fallback ceiling on memory in MiB when Slurm is unconfigured (dry-run validation).
pub const MAX_SLURM_MEMORY_MB_LIMIT: u64 = 1_048_576;
/// Fallback ceiling on time limit in minutes when Slurm is unconfigured (dry-run validation).
pub const MAX_SLURM_TIME_LIMIT_MINUTES: u32 = 10_080;
/// Maximum arguments in a direct Slurm submit command.
pub const MAX_SLURM_COMMAND_ARGS: usize = 64;
/// Maximum bytes per Slurm command argument.
pub const MAX_SLURM_ARG_BYTES: usize = 4_096;
/// Maximum byte length for a Slurm job label.
pub const MAX_SLURM_JOB_LABEL_BYTES: usize = 64;
/// Maximum work attempt budget ceiling (`kiln_impl_core::MAX_ATTEMPTS_BOUND`).
pub const MAX_WORK_ATTEMPTS_BOUND: u32 = kiln_impl_core::MAX_ATTEMPTS_BOUND as u32;
/// Maximum byte length for an `hc` connection identifier.
pub const MAX_HC_CONNECTION_ID_BYTES: usize = 64;
/// Maximum byte length for an `hc` host target.
pub const MAX_HC_HOST_BYTES: usize = 253;
/// Maximum byte length for a pane input payload.
pub const MAX_PANE_INPUT_BYTES: usize = 4_096;
/// Maximum byte length for an attempt prompt nudge.
pub const MAX_ATTEMPT_PROMPT_BYTES: usize = 8_192;

/// Sealed proof-carrying witness for a validated mutating action.
///
/// The inner `payload` field is private and this type intentionally does not
/// implement `Default` or expose any public constructor. Callers may only
/// obtain a `VerifiedAction<T>` by passing all preconditions of a `prove_*`
/// constructor in [`crate::action_witnesses`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedAction<T> {
    payload: T,
}

impl<T> VerifiedAction<T> {
    #[inline]
    pub(in crate::surface::attest) const fn new(payload: T) -> Self {
        Self { payload }
    }

    /// Borrow the verified payload.
    #[must_use]
    #[inline]
    pub const fn as_inner(&self) -> &T {
        &self.payload
    }

    /// Consume the witness and extract the verified payload.
    #[must_use]
    #[inline]
    pub fn into_inner(self) -> T {
        self.payload
    }
}

/// Effective caller identity and authorization capability snapshot.
///
/// Mirrors `kiln-fleet`'s `enforce_rpc_access_tier`, `required_token_action`,
/// `role_permits`, `repo_matches_scope`, and peer-operator (`is_admin &&
/// token_id.is_none()`) checks 1-to-1.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CallerAuthContext<'a> {
    pub connected: bool,
    pub role: crate::tokens::TokenRole,
    pub is_peer_operator: bool,
    pub principal: &'a str,
    pub machine: &'a str,
    pub allowed_repos: &'a [alloc::string::String],
}

impl<'a> CallerAuthContext<'a> {
    /// Derive a [`CallerAuthContext`] from `GET /v1/whoami` and connection state.
    #[must_use]
    pub fn from_whoami(
        whoami: Option<&'a crate::wire_types::CallerWhoamiDto>,
        connected: bool,
    ) -> Self {
        match whoami {
            Some(dto) => Self {
                connected,
                role: dto.role,
                is_peer_operator: dto.is_admin && dto.token_id.is_none(),
                principal: dto.principal.as_str(),
                machine: dto.machine.as_str(),
                allowed_repos: dto.allowed_repos.as_slice(),
            },
            None => Self {
                connected: false,
                role: crate::tokens::TokenRole::ReadOnly,
                is_peer_operator: false,
                principal: "",
                machine: "",
                allowed_repos: &[],
            },
        }
    }

    /// Construct a connected peer-operator context (mTLS/Tailscale operator with
    /// no API token restrictions).
    #[must_use]
    pub const fn peer_operator(principal: &'a str, machine: &'a str) -> Self {
        Self {
            connected: true,
            role: crate::tokens::TokenRole::Admin,
            is_peer_operator: true,
            principal,
            machine,
            allowed_repos: &[],
        }
    }

    /// Construct a disconnected, unprivileged context.
    #[must_use]
    pub const fn disconnected() -> Self {
        Self {
            connected: false,
            role: crate::tokens::TokenRole::ReadOnly,
            is_peer_operator: false,
            principal: "",
            machine: "",
            allowed_repos: &[],
        }
    }

    /// Returns `true` when the caller has a live connection to the fleet authority.
    #[must_use]
    pub const fn is_connected(&self) -> bool {
        self.connected
    }

    /// Returns `true` when the caller holds [`crate::tokens::TokenRole::Admin`].
    #[must_use]
    pub const fn is_admin(&self) -> bool {
        matches!(self.role, crate::tokens::TokenRole::Admin)
    }

    /// Returns `true` when the caller is a direct peer operator (`is_admin && token_id.is_none()`).
    #[must_use]
    pub const fn is_peer_operator(&self) -> bool {
        self.is_peer_operator
    }

    /// Returns `true` when the caller's role permits `action`.
    #[must_use]
    pub const fn permits_action(&self, action: crate::tokens::ApiTokenAction) -> bool {
        crate::tokens::role_permits(self.role, action)
    }

    /// Returns `true` when `repository` falls within this caller's `allowed_repos`.
    ///
    /// Admins and callers with an empty `allowed_repos` list are unrestricted;
    /// scoped non-admin tokens must match at least one pattern (`*`, `owner/*`,
    /// or exact case-insensitive repository slug).
    #[must_use]
    pub fn repo_in_scope(&self, repository: &str) -> bool {
        if self.is_admin() || self.allowed_repos.is_empty() {
            return true;
        }
        let trimmed = repository.trim();
        if trimmed.is_empty() {
            return false;
        }
        self.allowed_repos.iter().any(|pattern| {
            let pat = pattern.trim();
            !pat.is_empty()
                && (pat == "*"
                    || pat.eq_ignore_ascii_case(trimmed)
                    || crate::tokens::repo_matches_scope(trimmed, pat))
        })
    }

    fn admin_or_matches(&self, value: &str, include_principal: bool) -> bool {
        if self.is_admin() {
            return true;
        }
        let trimmed = value.trim();
        !trimmed.is_empty()
            && (trimmed.eq_ignore_ascii_case(self.machine)
                || (include_principal && trimmed.eq_ignore_ascii_case(self.principal)))
    }

    /// Returns `true` when the caller is an Admin or owns the resource named by `owner`.
    #[must_use]
    pub fn owns_or_is_admin(&self, owner: &str) -> bool {
        self.admin_or_matches(owner, true)
    }

    /// Returns `true` when the caller is an Admin or matches `holder_host`.
    #[must_use]
    pub fn holder_host_or_operator(&self, holder_host: &str) -> bool {
        self.admin_or_matches(holder_host, false)
    }

    /// Require a connected session and a peer-operator identity (`token_id.is_none()`).
    pub(in crate::surface::attest) fn require_peer_operator(
        &self,
    ) -> Result<(), super::ActionBlock> {
        if !self.connected {
            return Err(super::ActionBlock::NotConnected);
        }
        if !self.is_peer_operator {
            return Err(super::ActionBlock::PeerOperatorRequired);
        }
        Ok(())
    }

    /// Require a connected session, role permission for `action`, and optional
    /// repository scope authorization.
    pub(in crate::surface::attest) fn authorize_action(
        &self,
        action: crate::tokens::ApiTokenAction,
        repo: Option<&str>,
    ) -> Result<(), super::ActionBlock> {
        if !self.connected {
            return Err(super::ActionBlock::NotConnected);
        }
        if !crate::tokens::role_permits(self.role, action) {
            return Err(super::ActionBlock::InsufficientRole {
                required: super::beta::required_role_label(action),
            });
        }
        if let Some(repository) = repo
            && !self.repo_in_scope(repository)
        {
            return Err(super::ActionBlock::RepositoryOutOfScope);
        }
        Ok(())
    }
}
