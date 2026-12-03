pub const SWARM_RUN_SCHEMA: &str = "kiln.fleet-swarm.v1";
pub const MAX_SWARM_RUNS: usize = 64;
pub const MAX_SWARM_TITLE_BYTES: usize = 256;
pub const MAX_MEMBER_NAME_BYTES: usize = 64;
pub const MAX_HARNESS_FIELD_BYTES: usize = 64;
pub const MAX_SWARM_CONCURRENCY: u32 = 32;
pub const MAX_SWARM_REPAIR_ROUNDS: u32 = 16;
/// Consecutive transient capacity errors (e.g. HTTP 503 / rate-limit) before
/// the watchdog triggers automatic model/provider failover.
pub const MAX_CONSECUTIVE_CAPACITY_ERRORS: u32 = 3;
pub const MAX_ENVELOPE_SCOPES: usize = 32;
pub const MAX_BOARD_POSTS: usize = 4_096;
pub const MAX_POST_BODY_BYTES: usize = 16_384;
pub const MAX_POST_MENTIONS: usize = 32;
pub const MAX_VERDICT_FINDINGS: usize = 64;
pub const MAX_VERDICT_FINDING_BYTES: usize = 1_024;
pub const MAX_PAUSE_REASON_BYTES: usize = 256;
pub const MAX_ESCALATION_REASON_BYTES: usize = 512;
pub const DEFAULT_STALE_AFTER_MS: u64 = 10 * 60 * 1_000;
pub const MIN_STALE_AFTER_MS: u64 = 1_000;
pub const MAX_STALE_AFTER_MS: u64 = 24 * 60 * 60 * 1_000;
pub const MAX_READ_LIMIT: usize = 256;
pub const DEFAULT_READ_LIMIT: usize = 50;
pub const COMMIT_SHA1_HEX_BYTES: usize = 40;
pub const COMMIT_SHA256_HEX_BYTES: usize = 64;

pub(crate) const MAX_READ_LIMIT_U64: u64 = 256;
pub(crate) const DEFAULT_READ_LIMIT_U64: u64 = 50;

/// Parent budget ceiling and measured draw (#98, #115).
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SwarmBudget {
    pub ceiling_units: u64,
    pub drawn_units: u64,
}

impl SwarmBudget {
    #[must_use]
    pub const fn new(ceiling_units: u64) -> Self {
        Self {
            ceiling_units,
            drawn_units: 0,
        }
    }

    #[must_use]
    pub const fn remaining(&self) -> u64 {
        self.ceiling_units.saturating_sub(self.drawn_units)
    }

    #[must_use]
    pub const fn has_remaining(&self) -> bool {
        self.drawn_units < self.ceiling_units
    }

    /// Record measured budget draw.
    ///
    /// # Errors
    /// Refuses arithmetic overflow.
    pub fn record_draw(&mut self, delta: u64) -> crate::types::CoreResult<()> {
        self.drawn_units = self.drawn_units.checked_add(delta).ok_or_else(|| {
            crate::support::refusal(
                "fleet_swarm_budget",
                "budget.drawn_units",
                "swarm budget draw overflows u64",
            )
        })?;
        Ok(())
    }
}

/// Allowed repository/machine scopes that bound every spawned author in a run.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SwarmEnvelope {
    pub allowed_scopes: alloc::vec::Vec<crate::scope::FleetScope>,
}

impl SwarmEnvelope {
    /// Validate that the envelope is non-empty, bounded, and canonical.
    ///
    /// # Errors
    /// Refuses an empty or oversized envelope, or any non-canonical scope.
    pub fn validate(&self) -> crate::types::CoreResult<()> {
        if self.allowed_scopes.is_empty() || self.allowed_scopes.len() > MAX_ENVELOPE_SCOPES {
            return Err(crate::support::refusal(
                "fleet_swarm_envelope",
                "envelope.allowed_scopes",
                "swarm envelope must contain between 1 and 32 allowed scopes",
            ));
        }
        for scope in &self.allowed_scopes {
            scope.validate()?;
        }
        Ok(())
    }

    /// True iff `candidate` is strictly contained within at least one allowed
    /// scope of this envelope (zero scope widening).
    #[must_use]
    pub fn contains(&self, candidate: &crate::scope::FleetScope) -> bool {
        self.allowed_scopes
            .iter()
            .any(|allowed| crate::scope::contains_scope(allowed, candidate))
    }
}

/// Configuration admitted when creating a swarm run.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SwarmRunConfig {
    pub title: alloc::string::String,
    pub envelope: SwarmEnvelope,
    pub max_concurrency: u32,
    pub max_repair_rounds: u32,
    pub budget_ceiling_units: u64,
    pub stale_after_ms: u64,
}

impl SwarmRunConfig {
    /// Validate all named bounds on a swarm run configuration.
    ///
    /// # Errors
    /// Refuses empty/oversized titles, invalid envelopes, out-of-range
    /// concurrency/repair/stale windows, or a zero budget ceiling.
    pub fn validate(&self) -> crate::types::CoreResult<()> {
        if !crate::support::bounded_line(&self.title, MAX_SWARM_TITLE_BYTES) {
            return Err(crate::support::refusal(
                "fleet_swarm_config",
                "title",
                "swarm title is empty, oversized, or contains control characters",
            ));
        }
        self.envelope.validate()?;
        if self.max_concurrency == 0 || self.max_concurrency > MAX_SWARM_CONCURRENCY {
            return Err(crate::support::refusal(
                "fleet_swarm_config",
                "max_concurrency",
                "max_concurrency must be between 1 and 32",
            ));
        }
        if self.max_repair_rounds == 0 || self.max_repair_rounds > MAX_SWARM_REPAIR_ROUNDS {
            return Err(crate::support::refusal(
                "fleet_swarm_config",
                "max_repair_rounds",
                "max_repair_rounds must be between 1 and 16",
            ));
        }
        if self.budget_ceiling_units == 0 {
            return Err(crate::support::refusal(
                "fleet_swarm_config",
                "budget_ceiling_units",
                "budget_ceiling_units must be positive",
            ));
        }
        if !(MIN_STALE_AFTER_MS..=MAX_STALE_AFTER_MS).contains(&self.stale_after_ms) {
            return Err(crate::support::refusal(
                "fleet_swarm_config",
                "stale_after_ms",
                "stale_after_ms is outside its allowed bounds",
            ));
        }
        Ok(())
    }
}
