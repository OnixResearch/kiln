#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HerdrCoreConfig {
    pub socket: std::path::PathBuf,
    pub version: String,
    /// Fleet label to Core nickname; the empty nickname identifies the local core.
    pub hosts: std::collections::BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImplementerPaths {
    pub database: std::path::PathBuf,
    pub enrollment: std::path::PathBuf,
}

/// Capture of agent commits into the trusted repositories.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureConfig {
    pub git: std::path::PathBuf,
    pub tar: std::path::PathBuf,
    /// Directory holding one fresh export per captured attempt.
    pub export_root: std::path::PathBuf,
    /// Directory of `<profile content id>.json` verification profiles.
    pub verification_profiles: std::path::PathBuf,
    /// `owner/name` to its verifier authority.
    pub repositories: std::collections::BTreeMap<String, CaptureRepository>,
    #[serde(default = "crate::runtime::default_none")]
    pub verify_argv: Option<Vec<String>>,
    #[serde(default = "crate::runtime::default_none")]
    pub publish_argv: Option<Vec<String>>,
    /// Preserve valid Git AI (`refs/notes/ai`, `authorship/3.0.0`) notes across
    /// handoff rematerialization. Off by default; observation-only.
    #[serde(default = "crate::runtime::default_false")]
    pub preserve_git_ai_notes: bool,
}

impl CaptureConfig {
    /// The authority of `repository`, compared ASCII-case-insensitively.
    #[must_use]
    pub fn repository(&self, repository: &str) -> Option<&CaptureRepository> {
        self.repositories
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(repository))
            .map(|(_, value)| value)
    }

    /// Load and cryptographically verify the configured `VerificationProfile` JSON
    /// for `repository`, returning `(path, content_id, profile)` when configured.
    ///
    /// # Errors
    /// Returns a diagnostic when the file cannot be read, is malformed, targets
    /// another repository, or has mismatched derived toolchain/environment identities.
    pub fn load_repo_verification_profile(
        &self,
        repository: &str,
    ) -> Result<
        Option<(
            std::path::PathBuf,
            kiln_types::ContentId,
            kiln_implementer::verification::VerificationProfile,
        )>,
        String,
    > {
        let Some(entry) = self.repository(repository) else {
            return Ok(None);
        };
        let Some(path) = entry.verification_profile.as_ref() else {
            return Ok(None);
        };
        let bytes = super::read_bounded(path, crate::capture::MAX_PROFILE_BYTES)?;
        let profile: kiln_implementer::verification::VerificationProfile =
            serde_json::from_slice(&bytes).map_err(|error| {
                format!(
                    "configured verification profile {} is malformed: {error}",
                    path.display()
                )
            })?;
        if !profile.repository.eq_ignore_ascii_case(repository) {
            return Err(format!(
                "configured verification profile {} is for {:?}, not {:?}",
                path.display(),
                profile.repository,
                repository
            ));
        }
        let derived_toolchain = profile.derived_toolchain_identity()?;
        if profile.toolchain != derived_toolchain {
            return Err(format!(
                "configured verification profile {} has mismatched toolchain identity",
                path.display()
            ));
        }
        let derived_env = profile.derived_environment_identity()?;
        if profile.environment_identity != derived_env {
            return Err(format!(
                "configured verification profile {} has mismatched environment identity",
                path.display()
            ));
        }
        let identity = profile.identity()?;
        Ok(Some((path.clone(), identity, profile)))
    }
}

/// Build the canonical, content-addressed `kiln.verification-profile.v1` JSON
/// for one enrolled `owner/name` repository.
///
/// # Errors
/// Returns a diagnostic if `repository` is not a valid `owner/name` or identity
/// derivation fails.
pub fn render_default_verification_profile(
    repository: &str,
) -> Result<
    (
        kiln_types::ContentId,
        kiln_implementer::verification::VerificationProfile,
    ),
    String,
> {
    let normalized = repository.trim().to_ascii_lowercase();
    if !super::rules::repository_name(&normalized) || normalized.contains("..") {
        return Err(format!(
            "repository {repository:?} must be a valid owner/name"
        ));
    }
    let placeholder = kiln_types::ContentId::from_blake3_hex("0".repeat(64))
        .map_err(|diag| format!("{}: {}", diag.code, diag.message))?;
    let mut profile = kiln_implementer::verification::VerificationProfile {
        schema: "kiln.verification-profile.v1".to_owned(),
        repository: normalized,
        toolchain: placeholder.clone(),
        environment_identity: placeholder,
        environment: std::collections::BTreeMap::new(),
        checks: Vec::new(),
        reproducer: None,
        protected_paths: Vec::new(),
        allow_already_satisfied: false,
        cairn: None,
        proof: None,
        vein_merge_train_gate: None,
    };
    profile.toolchain = profile.derived_toolchain_identity()?;
    profile.environment_identity = profile.derived_environment_identity()?;
    let identity = profile.identity()?;
    Ok((identity, profile))
}

/// Build a canonical, content-addressed `kiln.verification-profile.v1` JSON with the
/// strict Wave 41 Vein / Octet / Kamacite proof-carrying merge-train gate enabled.
///
/// # Errors
/// Returns a diagnostic if `repository` is invalid, the gate config is invalid, or
/// identity derivation fails.
pub fn render_proof_carrying_verification_profile(
    repository: &str,
    gate: kiln_review_core::merge_train::ProofCertGateConfig,
) -> Result<
    (
        kiln_types::ContentId,
        kiln_implementer::verification::VerificationProfile,
    ),
    String,
> {
    gate.validate().map_err(|err| err.to_string())?;
    let (_, mut profile) = render_default_verification_profile(repository)?;
    profile.vein_merge_train_gate = Some(gate);
    let identity = profile.identity()?;
    Ok((identity, profile))
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureRepository {
    /// `VerifierAuthority` JSON for this repository.
    pub authority: std::path::PathBuf,
    /// Optional operator-owned `VerificationProfile` JSON for this repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification_profile: Option<std::path::PathBuf>,
}

/// Dispatch and claim limits; every field has a named default.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyConfig {
    #[serde(default = "default_tick_ms")]
    pub tick_ms: u64,
    #[serde(default = "default_attempt_lease_ms")]
    pub attempt_lease_ms: u64,
    #[serde(default = "default_renew_before_ms")]
    pub renew_before_ms: u64,
    #[serde(default = "default_blocked_decision_after_ms")]
    pub blocked_decision_after_ms: u64,
    #[serde(default = "default_nudge_after_ms")]
    pub nudge_after_ms: u64,
    #[serde(default = "default_max_nudges")]
    pub max_nudges: u32,
    #[serde(default = "default_claim_lease_ms")]
    pub claim_lease_ms: u64,
    #[serde(default = "default_max_claim_lease_ms")]
    pub max_claim_lease_ms: u64,
    #[serde(default = "default_stale_observation_after_ms")]
    pub stale_observation_after_ms: u64,
    #[serde(default = "default_stale_keep_waiting_leases")]
    pub stale_keep_waiting_leases: u32,
}

impl PolicyConfig {
    #[must_use]
    pub const fn default_const() -> Self {
        Self {
            tick_ms: kiln_fleet_core::DEFAULT_TICK_MS,
            attempt_lease_ms: kiln_fleet_core::DEFAULT_ATTEMPT_LEASE_MS,
            renew_before_ms: kiln_fleet_core::DEFAULT_RENEW_BEFORE_MS,
            blocked_decision_after_ms: kiln_fleet_core::DEFAULT_BLOCKED_DECISION_AFTER_MS,
            nudge_after_ms: kiln_fleet_core::DEFAULT_NUDGE_AFTER_MS,
            max_nudges: kiln_fleet_core::DEFAULT_MAX_NUDGES,
            claim_lease_ms: kiln_fleet_core::DEFAULT_CLAIM_LEASE_MS,
            max_claim_lease_ms: kiln_fleet_core::MAX_CLAIM_LEASE_MS,
            stale_observation_after_ms: kiln_fleet_core::DEFAULT_STALE_OBSERVATION_AFTER_MS,
            stale_keep_waiting_leases: kiln_fleet_core::DEFAULT_STALE_KEEP_WAITING_LEASES,
        }
    }

    /// The core tick policy.
    #[must_use]
    pub const fn fleet(&self) -> kiln_fleet_core::FleetPolicy {
        kiln_fleet_core::FleetPolicy {
            tick_ms: self.tick_ms,
            renew_before_ms: self.renew_before_ms,
            blocked_decision_after_ms: self.blocked_decision_after_ms,
            nudge_after_ms: self.nudge_after_ms,
            max_nudges: self.max_nudges,
            attempt_lease_ms: self.attempt_lease_ms,
            stale_observation_after_ms: self.stale_observation_after_ms,
            stale_keep_waiting_leases: self.stale_keep_waiting_leases,
        }
    }
}

impl Default for PolicyConfig {
    fn default() -> Self {
        Self::default_const()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DispatchConfig {
    /// `false` runs the claim authority alone.
    pub enabled: bool,
    /// Agent kinds dispatch may start, in preference order.
    pub kinds: Vec<kiln_adapter_herdr::AgentKind>,
    /// Automatically import eligible Cairn changes from enrolled projects into the work ledger.
    #[serde(default = "crate::runtime::default_true")]
    pub cairn_auto_import: bool,
    /// Interval (milliseconds) between periodic Cairn auto-import sweeps (`>= 5_000`).
    #[serde(default = "default_cairn_auto_import_interval_ms")]
    pub cairn_auto_import_interval_ms: u64,
}

const fn default_tick_ms() -> u64 {
    kiln_fleet_core::DEFAULT_TICK_MS
}
const fn default_attempt_lease_ms() -> u64 {
    kiln_fleet_core::DEFAULT_ATTEMPT_LEASE_MS
}
const fn default_renew_before_ms() -> u64 {
    kiln_fleet_core::DEFAULT_RENEW_BEFORE_MS
}
const fn default_blocked_decision_after_ms() -> u64 {
    kiln_fleet_core::DEFAULT_BLOCKED_DECISION_AFTER_MS
}
const fn default_nudge_after_ms() -> u64 {
    kiln_fleet_core::DEFAULT_NUDGE_AFTER_MS
}
const fn default_max_nudges() -> u32 {
    kiln_fleet_core::DEFAULT_MAX_NUDGES
}
const fn default_claim_lease_ms() -> u64 {
    kiln_fleet_core::DEFAULT_CLAIM_LEASE_MS
}
const fn default_max_claim_lease_ms() -> u64 {
    kiln_fleet_core::MAX_CLAIM_LEASE_MS
}
const fn default_stale_observation_after_ms() -> u64 {
    kiln_fleet_core::DEFAULT_STALE_OBSERVATION_AFTER_MS
}
const fn default_stale_keep_waiting_leases() -> u32 {
    kiln_fleet_core::DEFAULT_STALE_KEEP_WAITING_LEASES
}
const fn default_cairn_auto_import_interval_ms() -> u64 {
    super::DEFAULT_CAIRN_AUTO_IMPORT_INTERVAL_MS
}
const fn default_hook_timeout_ms() -> u64 {
    super::DEFAULT_MERGE_TRAIN_HOOK_TIMEOUT_MS
}

/// Declarative operator configuration for one provider-neutral merge-train event hook (`kiln.fleet.v1`).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeTrainHookConfig {
    pub id: String,
    /// Event kinds that trigger this hook; empty matches all merge-train events.
    #[serde(
        default = "crate::runtime::default_empty_set",
        skip_serializing_if = "std::collections::BTreeSet::is_empty"
    )]
    pub events: std::collections::BTreeSet<kiln_review_core::merge_train::MergeTrainEventKind>,
    /// Clean absolute executable path invoked with explicit `argv` (never `sh -c`).
    pub executable: std::path::PathBuf,
    #[serde(
        default = "crate::runtime::default_empty_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub args: Vec<String>,
    #[serde(default = "default_hook_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default = "crate::runtime::default_true")]
    pub enabled: bool,
}

impl MergeTrainHookConfig {
    /// Returns `true` when this hook is enabled and subscribes to `kind` (empty set = all events).
    #[must_use]
    pub fn matches(&self, kind: kiln_review_core::merge_train::MergeTrainEventKind) -> bool {
        self.enabled && (self.events.is_empty() || self.events.contains(&kind))
    }

    /// Validate hook identifier, executable path, arguments, and timeout bounds.
    /// # Errors
    /// Returns the first violated constraint.
    pub fn validate(&self) -> Result<(), String> {
        if !super::rules::valid_merge_train_hook_id(&self.id) {
            return Err(format!(
                "merge_train_hooks id {:?} must be 1..={} ASCII [a-zA-Z0-9._-] characters",
                self.id,
                super::MAX_MERGE_TRAIN_HOOK_ID_BYTES
            ));
        }
        let exec_field = format!("merge_train_hooks.{}.executable", self.id);
        super::rules::absolute(&self.executable, &exec_field)?;
        if self
            .executable
            .to_string_lossy()
            .chars()
            .any(char::is_control)
        {
            return Err(format!("{exec_field} must not contain control characters"));
        }
        if self.args.len() > super::MAX_MERGE_TRAIN_HOOK_ARGS {
            return Err(format!(
                "merge_train_hooks.{}.args must contain at most {} arguments",
                self.id,
                super::MAX_MERGE_TRAIN_HOOK_ARGS
            ));
        }
        for argument in &self.args {
            if argument.len() > super::MAX_ARG_BYTES || argument.contains('\0') {
                return Err(format!(
                    "merge_train_hooks.{}.args contains an oversized or NUL-bearing argument",
                    self.id
                ));
            }
        }
        if !(1..=super::MAX_MERGE_TRAIN_HOOK_TIMEOUT_MS).contains(&self.timeout_ms) {
            return Err(format!(
                "merge_train_hooks.{}.timeout_ms must lie within 1..={}",
                self.id,
                super::MAX_MERGE_TRAIN_HOOK_TIMEOUT_MS
            ));
        }
        Ok(())
    }
}
