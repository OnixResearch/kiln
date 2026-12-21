//! Pure deterministic scheduler for placing Mantle derivations across live
//! `kiln-fleet` builders using cache-affinity and Dominant Resource Fairness
//! (DRF) load weighting.

use std::collections::BTreeSet;
use std::fmt;

use kiln_types::ContentId;
use serde::{Deserialize, Serialize};

/// Maximum number of builder candidates considered in a single placement call.
pub const MAX_FLEET_CANDIDATES: usize = 256;
/// Maximum number of required input digests on a single placement request.
pub const MAX_PLACEMENT_INPUTS: usize = 1024;
/// Maximum number of warm input digests advertised by a single builder.
pub const MAX_WARM_INPUTS_PER_BUILDER: usize = 4096;
/// Maximum number of supported target systems advertised by a single builder.
pub const MAX_SUPPORTED_SYSTEMS_PER_BUILDER: usize = 16;
/// Canonical schema identifier for live Molten compute offers consumed by the Liquid Build Dispatcher.
pub const MOLTEN_COMPUTE_OFFER_SCHEMA: &str = "molten.compute.offer.v1";
/// Maximum number of fallback candidates retained in a [`LiquidBuildDispatchPlan`].
pub const MAX_FALLBACK_CANDIDATES: usize = 16;
/// Maximum number of explicit cross-target triples a builder may advertise.
pub const MAX_CROSS_TARGETS_PER_BUILDER: usize = 8;
/// Reference link bandwidth ceiling (80 Gbps: Thunderbolt 5 / RDMA fabric) for basis-point scaling.
pub const LINK_BANDWIDTH_CEILING_MBPS: u32 = 80_000;

/// Basis-point denominator (100.00%).
const BASIS_POINTS_SCALE: u128 = 10_000;
const PLACEMENT_DECISION_DOMAIN: &str = "kiln.mantle.fleet-placement-decision.v1";
const LIQUID_BUILD_PLAN_DOMAIN: &str = "kiln.mantle.liquid-build-plan.v1";

/// Default weight applied to warm BLAKE3 cache-affinity ratio (basis points).
pub const DEFAULT_CACHE_AFFINITY_WEIGHT: u64 = 60;
/// Default weight applied to DRF available headroom (basis points).
pub const DEFAULT_DRF_HEADROOM_WEIGHT: u64 = 40;
/// Default weight applied to Bao CAS input digest warmth in [`LiquidBuildPolicy`].
pub const DEFAULT_LIQUID_BAO_WARMTH_WEIGHT: u64 = 50;
/// Default weight applied to available CPU/RAM headroom in [`LiquidBuildPolicy`].
pub const DEFAULT_LIQUID_HEADROOM_WEIGHT: u64 = 30;
/// Default weight applied to TB/RDMA/LAN fabric link bandwidth in [`LiquidBuildPolicy`].
pub const DEFAULT_LIQUID_LINK_BANDWIDTH_WEIGHT: u64 = 20;
/// Default number of ranked fallback builders included after the primary assignment.
pub const DEFAULT_LIQUID_FALLBACK_COUNT: usize = 4;

/// Operational health of a fleet builder node.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuilderHealth {
    Healthy,
    Draining,
    Degraded,
    Offline,
}

impl BuilderHealth {
    #[must_use]
    pub const fn is_schedulable(self) -> bool {
        match self {
            Self::Healthy => true,
            Self::Draining | Self::Degraded | Self::Offline => false,
        }
    }
}

/// Pure policy weights controlling cache-affinity vs DRF fairness trade-offs.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FleetSchedulerPolicy {
    pub cache_affinity_weight: u64,
    pub drf_headroom_weight: u64,
}

impl FleetSchedulerPolicy {
    #[must_use]
    pub const fn new(cache_affinity_weight: u64, drf_headroom_weight: u64) -> Self {
        Self {
            cache_affinity_weight,
            drf_headroom_weight,
        }
    }
}

impl Default for FleetSchedulerPolicy {
    fn default() -> Self {
        Self {
            cache_affinity_weight: DEFAULT_CACHE_AFFINITY_WEIGHT,
            drf_headroom_weight: DEFAULT_DRF_HEADROOM_WEIGHT,
        }
    }
}

/// Snapshot of a single `kiln-fleet` builder's capabilities, load, and warm CAS hits.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FleetBuilderCandidate {
    pub host_id: String,
    pub health: BuilderHealth,
    pub supported_systems: BTreeSet<String>,
    pub warm_input_digests: BTreeSet<ContentId>,
    pub active_cpu_cores: u32,
    pub total_cpu_cores: u32,
    pub active_memory_mib: u64,
    pub total_memory_mib: u64,
    pub active_jobs: u32,
    pub max_concurrent_jobs: u32,
}

impl FleetBuilderCandidate {
    #[must_use]
    pub fn supports_system(&self, system: &str) -> bool {
        self.supported_systems.contains(system)
    }

    #[must_use]
    pub fn has_capacity(&self, requested_cpu_cores: u32, requested_memory_mib: u64) -> bool {
        if self.total_cpu_cores == 0 || self.total_memory_mib == 0 || self.max_concurrent_jobs == 0
        {
            return false;
        }
        if self.active_jobs >= self.max_concurrent_jobs {
            return false;
        }
        let cpu_fits = self
            .active_cpu_cores
            .checked_add(requested_cpu_cores)
            .is_some_and(|used| used <= self.total_cpu_cores);
        let mem_fits = self
            .active_memory_mib
            .checked_add(requested_memory_mib)
            .is_some_and(|used| used <= self.total_memory_mib);
        cpu_fits && mem_fits
    }
}

/// Request to place one Mantle derivation onto a fleet builder.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DerivationPlacementRequest {
    pub derivation_id: ContentId,
    pub system: String,
    pub required_input_digests: BTreeSet<ContentId>,
    pub requested_cpu_cores: u32,
    pub requested_memory_mib: u64,
}

/// Deterministic placement outcome for a single Mantle derivation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlacementDecision {
    pub selected_host_id: String,
    pub derivation_id: ContentId,
    pub system: String,
    pub warm_hit_count: usize,
    pub required_input_count: usize,
    pub warm_hit_ratio_bps: u32,
    pub dominant_share_bps: u32,
    pub composite_score: u64,
    pub eligible_candidate_count: usize,
    pub excluded_candidate_count: usize,
    pub decision_digest: ContentId,
}

/// Typed failure reasons for fleet Mantle placement.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlacementError {
    EmptyPool,
    UnsupportedSystem {
        system: String,
    },
    NoEligibleBuilder,
    TooManyCandidates {
        count: usize,
        max: usize,
    },
    TooManyRequiredInputs {
        count: usize,
        max: usize,
    },
    TooManyWarmInputs {
        host_id: String,
        count: usize,
        max: usize,
    },
    TooManySupportedSystems {
        host_id: String,
        count: usize,
        max: usize,
    },
    InvalidRequest {
        reason: String,
    },
}

impl fmt::Display for PlacementError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyPool => f.write_str("fleet builder pool is empty"),
            Self::UnsupportedSystem { system } => {
                write!(f, "no fleet builder supports target system `{system}`")
            }
            Self::NoEligibleBuilder => {
                f.write_str("no healthy fleet builder with available capacity is eligible")
            }
            Self::TooManyCandidates { count, max } => {
                write!(f, "candidate pool size {count} exceeds bound {max}")
            }
            Self::TooManyRequiredInputs { count, max } => {
                write!(f, "required input count {count} exceeds bound {max}")
            }
            Self::TooManyWarmInputs {
                host_id,
                count,
                max,
            } => write!(
                f,
                "builder `{host_id}` warm input count {count} exceeds bound {max}"
            ),
            Self::TooManySupportedSystems {
                host_id,
                count,
                max,
            } => write!(
                f,
                "builder `{host_id}` supported system count {count} exceeds bound {max}"
            ),
            Self::InvalidRequest { reason } => write!(f, "invalid placement request: {reason}"),
        }
    }
}

impl std::error::Error for PlacementError {}

/// Pure, deterministic cache-affinity + DRF load-weighted scheduler.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FleetMantleScheduler {
    policy: FleetSchedulerPolicy,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ScoredCandidate<'a> {
    candidate: &'a FleetBuilderCandidate,
    warm_hit_count: usize,
    warm_hit_ratio_bps: u32,
    dominant_share_bps: u32,
    composite_score: u64,
}

impl FleetMantleScheduler {
    #[must_use]
    pub const fn new(policy: FleetSchedulerPolicy) -> Self {
        Self { policy }
    }

    #[must_use]
    pub fn with_default_policy() -> Self {
        Self::default()
    }

    #[must_use]
    pub const fn policy(&self) -> FleetSchedulerPolicy {
        self.policy
    }

    /// Selects the single best eligible builder for `request`.
    ///
    /// Order-independent: identical candidate sets in any slice order produce
    /// the exact same [`PlacementDecision`] and `decision_digest`.
    pub fn place(
        &self,
        candidates: &[FleetBuilderCandidate],
        request: &DerivationPlacementRequest,
    ) -> Result<PlacementDecision, PlacementError> {
        if candidates.is_empty() {
            return Err(PlacementError::EmptyPool);
        }
        if candidates.len() > MAX_FLEET_CANDIDATES {
            return Err(PlacementError::TooManyCandidates {
                count: candidates.len(),
                max: MAX_FLEET_CANDIDATES,
            });
        }
        if request.system.trim().is_empty() {
            return Err(PlacementError::InvalidRequest {
                reason: "target system must be non-empty".to_owned(),
            });
        }
        if request.required_input_digests.len() > MAX_PLACEMENT_INPUTS {
            return Err(PlacementError::TooManyRequiredInputs {
                count: request.required_input_digests.len(),
                max: MAX_PLACEMENT_INPUTS,
            });
        }

        let mut any_supports_system = false;
        let mut eligible: Vec<ScoredCandidate<'_>> = Vec::new();
        let mut excluded_count: usize = 0;

        for candidate in candidates {
            if candidate.host_id.trim().is_empty() {
                return Err(PlacementError::InvalidRequest {
                    reason: "builder host_id must be non-empty".to_owned(),
                });
            }
            if candidate.warm_input_digests.len() > MAX_WARM_INPUTS_PER_BUILDER {
                return Err(PlacementError::TooManyWarmInputs {
                    host_id: candidate.host_id.clone(),
                    count: candidate.warm_input_digests.len(),
                    max: MAX_WARM_INPUTS_PER_BUILDER,
                });
            }
            if candidate.supported_systems.len() > MAX_SUPPORTED_SYSTEMS_PER_BUILDER {
                return Err(PlacementError::TooManySupportedSystems {
                    host_id: candidate.host_id.clone(),
                    count: candidate.supported_systems.len(),
                    max: MAX_SUPPORTED_SYSTEMS_PER_BUILDER,
                });
            }

            let supports = candidate.supports_system(&request.system);
            if supports {
                any_supports_system = true;
            }

            if !supports
                || !candidate.health.is_schedulable()
                || !candidate
                    .has_capacity(request.requested_cpu_cores, request.requested_memory_mib)
            {
                excluded_count = excluded_count.saturating_add(1);
                continue;
            }

            let scored = self.score_candidate(candidate, request);
            eligible.push(scored);
        }

        if !any_supports_system {
            return Err(PlacementError::UnsupportedSystem {
                system: request.system.clone(),
            });
        }

        let best = eligible.iter().min_by(|left, right| {
            right
                .composite_score
                .cmp(&left.composite_score)
                .then_with(|| right.warm_hit_count.cmp(&left.warm_hit_count))
                .then_with(|| left.dominant_share_bps.cmp(&right.dominant_share_bps))
                .then_with(|| left.candidate.active_jobs.cmp(&right.candidate.active_jobs))
                .then_with(|| left.candidate.host_id.cmp(&right.candidate.host_id))
        });

        let Some(winner) = best else {
            return Err(PlacementError::NoEligibleBuilder);
        };

        let required_input_count = request.required_input_digests.len();
        let eligible_candidate_count = eligible.len();
        let decision_digest = compute_decision_digest(
            &winner.candidate.host_id,
            &request.derivation_id,
            &request.system,
            winner.warm_hit_count,
            required_input_count,
            winner.dominant_share_bps,
            winner.composite_score,
        );

        Ok(PlacementDecision {
            selected_host_id: winner.candidate.host_id.clone(),
            derivation_id: request.derivation_id.clone(),
            system: request.system.clone(),
            warm_hit_count: winner.warm_hit_count,
            required_input_count,
            warm_hit_ratio_bps: winner.warm_hit_ratio_bps,
            dominant_share_bps: winner.dominant_share_bps,
            composite_score: winner.composite_score,
            eligible_candidate_count,
            excluded_candidate_count: excluded_count,
            decision_digest,
        })
    }

    fn score_candidate<'a>(
        &self,
        candidate: &'a FleetBuilderCandidate,
        request: &DerivationPlacementRequest,
    ) -> ScoredCandidate<'a> {
        let warm_hit_count = request
            .required_input_digests
            .intersection(&candidate.warm_input_digests)
            .count();

        let warm_hit_ratio_bps = compute_ratio_bps(
            warm_hit_count as u128,
            request.required_input_digests.len() as u128,
        );

        let projected_cpu = u128::from(candidate.active_cpu_cores)
            .saturating_add(u128::from(request.requested_cpu_cores));
        let cpu_share_bps = compute_ratio_bps(projected_cpu, u128::from(candidate.total_cpu_cores));

        let projected_mem = u128::from(candidate.active_memory_mib)
            .saturating_add(u128::from(request.requested_memory_mib));
        let mem_share_bps =
            compute_ratio_bps(projected_mem, u128::from(candidate.total_memory_mib));

        let dominant_share_bps = cpu_share_bps.max(mem_share_bps);
        let drf_headroom_bps = 10_000_u32.saturating_sub(dominant_share_bps);

        let cache_term =
            u64::from(warm_hit_ratio_bps).saturating_mul(self.policy.cache_affinity_weight);
        let drf_term = u64::from(drf_headroom_bps).saturating_mul(self.policy.drf_headroom_weight);
        let composite_score = cache_term.saturating_add(drf_term);

        ScoredCandidate {
            candidate,
            warm_hit_count,
            warm_hit_ratio_bps,
            dominant_share_bps,
            composite_score,
        }
    }
}

fn compute_ratio_bps(numerator: u128, denominator: u128) -> u32 {
    if denominator == 0 {
        return 0;
    }
    let clamped_num = numerator.min(denominator);
    let scaled = clamped_num
        .saturating_mul(BASIS_POINTS_SCALE)
        .checked_div(denominator)
        .unwrap_or(0);
    u32::try_from(scaled).unwrap_or(10_000)
}

fn compute_decision_digest(
    selected_host_id: &str,
    derivation_id: &ContentId,
    system: &str,
    warm_hit_count: usize,
    required_input_count: usize,
    dominant_share_bps: u32,
    composite_score: u64,
) -> ContentId {
    let mut hasher = blake3::Hasher::new();
    hasher.update(PLACEMENT_DECISION_DOMAIN.as_bytes());
    hasher.update(&[0]);
    hasher.update(selected_host_id.as_bytes());
    hasher.update(&[0]);
    hasher.update(derivation_id.as_str().as_bytes());
    hasher.update(&[0]);
    hasher.update(system.as_bytes());
    hasher.update(&[0]);
    hasher.update(&(warm_hit_count as u64).to_le_bytes());
    hasher.update(&(required_input_count as u64).to_le_bytes());
    hasher.update(&dominant_share_bps.to_le_bytes());
    hasher.update(&composite_score.to_le_bytes());
    let hex = hasher.finalize().to_hex().to_string();
    ContentId::from_blake3_hex(hex).unwrap_or_else(|_| derivation_id.clone())
}

/// Exact heterogeneous build target triple enforced by the Liquid Build Dispatcher.
///
/// Cross-ISA scheduling (for example placing `aarch64-linux` on an `x86_64-linux` host)
/// is strictly forbidden unless the request sets `allow_cross_target = true` AND the
/// builder's `molten.compute.offer.v1` snapshot explicitly advertises that cross-target.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub enum BuildTargetTriple {
    #[serde(rename = "x86_64-linux")]
    X86_64Linux,
    #[serde(rename = "aarch64-linux")]
    Aarch64Linux,
    #[serde(rename = "aarch64-darwin")]
    Aarch64Darwin,
}

impl BuildTargetTriple {
    /// Canonical Nix/Mantle/Cargo fleet target string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::X86_64Linux => "x86_64-linux",
            Self::Aarch64Linux => "aarch64-linux",
            Self::Aarch64Darwin => "aarch64-darwin",
        }
    }

    /// Fail-closed parser accepting only exact canonical target triples.
    pub fn parse(raw: &str) -> Result<Self, PlacementError> {
        match raw.trim() {
            "x86_64-linux" => Ok(Self::X86_64Linux),
            "aarch64-linux" => Ok(Self::Aarch64Linux),
            "aarch64-darwin" => Ok(Self::Aarch64Darwin),
            other => Err(PlacementError::InvalidRequest {
                reason: format!("unsupported build target triple `{other}`"),
            }),
        }
    }
}

impl fmt::Display for BuildTargetTriple {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Compile unit ecosystem handled by the unified Liquid Build Dispatcher.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompileUnitKind {
    Cargo,
    Mantle,
    Nix,
}

impl CompileUnitKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cargo => "cargo",
            Self::Mantle => "mantle",
            Self::Nix => "nix",
        }
    }
}

/// Interconnect fabric tier between coordinator and builder for Bao CAS artifact transfer.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkFabricTier {
    WanRelay,
    Lan1G,
    Lan10G,
    Thunderbolt,
    Rdma,
    LocalLoopback,
}

impl LinkFabricTier {
    /// Baseline reference bandwidth (Mbps) when a tier is known.
    #[must_use]
    pub const fn nominal_bandwidth_mbps(self) -> u32 {
        match self {
            Self::WanRelay => 200,
            Self::Lan1G => 1_000,
            Self::Lan10G => 10_000,
            Self::Thunderbolt => 40_000,
            Self::Rdma => 80_000,
            Self::LocalLoopback => 80_000,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WanRelay => "wan_relay",
            Self::Lan1G => "lan_1g",
            Self::Lan10G => "lan_10g",
            Self::Thunderbolt => "thunderbolt",
            Self::Rdma => "rdma",
            Self::LocalLoopback => "local_loopback",
        }
    }
}

/// Live `molten.compute.offer.v1` offer snapshot paired with Bao CAS input warmth and
/// TB/RDMA/LAN link bandwidth telemetry for heterogeneous Liquid Build scheduling.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MoltenComputeOfferSnapshot {
    pub schema: String,
    pub host_id: String,
    pub host_incarnation: String,
    pub offer_revision: u64,
    pub health: BuilderHealth,
    pub native_target: BuildTargetTriple,
    #[serde(default)]
    pub explicit_cross_targets: BTreeSet<BuildTargetTriple>,
    pub supported_compile_units: BTreeSet<CompileUnitKind>,
    #[serde(default)]
    pub bao_warm_input_digests: BTreeSet<ContentId>,
    pub available_cpu_cores: u32,
    pub total_cpu_cores: u32,
    pub available_memory_mib: u64,
    pub total_memory_mib: u64,
    pub active_jobs: u32,
    pub max_concurrent_jobs: u32,
    pub link_tier: LinkFabricTier,
    pub link_bandwidth_mbps: u32,
    #[serde(default)]
    pub iroh_endpoint_id: Option<String>,
}

impl MoltenComputeOfferSnapshot {
    /// Fail-closed validation of schema, bounds, and resource invariants.
    pub fn validate(&self) -> Result<(), PlacementError> {
        if self.schema != MOLTEN_COMPUTE_OFFER_SCHEMA {
            return Err(PlacementError::InvalidRequest {
                reason: format!(
                    "expected offer schema `{MOLTEN_COMPUTE_OFFER_SCHEMA}`, got `{}`",
                    self.schema
                ),
            });
        }
        if self.host_id.trim().is_empty() {
            return Err(PlacementError::InvalidRequest {
                reason: "offer host_id must be non-empty".to_owned(),
            });
        }
        if self.host_incarnation.trim().is_empty() {
            return Err(PlacementError::InvalidRequest {
                reason: format!(
                    "offer `{}` host_incarnation must be non-empty",
                    self.host_id
                ),
            });
        }
        if self.available_cpu_cores > self.total_cpu_cores {
            return Err(PlacementError::InvalidRequest {
                reason: format!(
                    "offer `{}` available_cpu_cores ({}) exceeds total_cpu_cores ({})",
                    self.host_id, self.available_cpu_cores, self.total_cpu_cores
                ),
            });
        }
        if self.available_memory_mib > self.total_memory_mib {
            return Err(PlacementError::InvalidRequest {
                reason: format!(
                    "offer `{}` available_memory_mib ({}) exceeds total_memory_mib ({})",
                    self.host_id, self.available_memory_mib, self.total_memory_mib
                ),
            });
        }
        if self.bao_warm_input_digests.len() > MAX_WARM_INPUTS_PER_BUILDER {
            return Err(PlacementError::TooManyWarmInputs {
                host_id: self.host_id.clone(),
                count: self.bao_warm_input_digests.len(),
                max: MAX_WARM_INPUTS_PER_BUILDER,
            });
        }
        if self.explicit_cross_targets.len() > MAX_CROSS_TARGETS_PER_BUILDER {
            return Err(PlacementError::TooManySupportedSystems {
                host_id: self.host_id.clone(),
                count: self.explicit_cross_targets.len(),
                max: MAX_CROSS_TARGETS_PER_BUILDER,
            });
        }
        Ok(())
    }

    /// Returns `Some(false)` for an exact native target match, `Some(true)` only when
    /// `allow_cross_target` is enabled and this offer explicitly advertises `target`, or `None`.
    #[must_use]
    pub fn match_target(
        &self,
        target: BuildTargetTriple,
        allow_cross_target: bool,
    ) -> Option<bool> {
        if self.native_target == target {
            Some(false)
        } else if allow_cross_target && self.explicit_cross_targets.contains(&target) {
            Some(true)
        } else {
            None
        }
    }

    /// Checks whether this live offer has enough free CPU, RAM, and job slots for a unit.
    #[must_use]
    pub fn has_headroom(&self, requested_cpu_cores: u32, requested_memory_mib: u64) -> bool {
        if self.total_cpu_cores == 0 || self.total_memory_mib == 0 || self.max_concurrent_jobs == 0
        {
            return false;
        }
        if self.active_jobs >= self.max_concurrent_jobs {
            return false;
        }
        self.available_cpu_cores >= requested_cpu_cores
            && self.available_memory_mib >= requested_memory_mib
    }

    /// Project this `molten.compute.offer.v1` snapshot onto a legacy [`FleetBuilderCandidate`].
    #[must_use]
    pub fn to_fleet_builder_candidate(&self) -> FleetBuilderCandidate {
        let mut supported_systems = BTreeSet::from([self.native_target.as_str().to_owned()]);
        for cross in &self.explicit_cross_targets {
            supported_systems.insert(cross.as_str().to_owned());
        }
        FleetBuilderCandidate {
            host_id: self.host_id.clone(),
            health: self.health,
            supported_systems,
            warm_input_digests: self.bao_warm_input_digests.clone(),
            active_cpu_cores: self
                .total_cpu_cores
                .saturating_sub(self.available_cpu_cores),
            total_cpu_cores: self.total_cpu_cores,
            active_memory_mib: self
                .total_memory_mib
                .saturating_sub(self.available_memory_mib),
            total_memory_mib: self.total_memory_mib,
            active_jobs: self.active_jobs,
            max_concurrent_jobs: self.max_concurrent_jobs,
        }
    }
}

/// Request to schedule a single Cargo, Mantle, or Nix compile unit across the heterogeneous fleet.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiquidBuildUnitRequest {
    pub unit_id: ContentId,
    pub kind: CompileUnitKind,
    pub target_triple: BuildTargetTriple,
    #[serde(default)]
    pub allow_cross_target: bool,
    pub required_bao_input_digests: BTreeSet<ContentId>,
    pub requested_cpu_cores: u32,
    pub requested_memory_mib: u64,
}

/// Scoring policy for the unified Liquid Build Dispatcher.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiquidBuildPolicy {
    pub bao_warmth_weight: u64,
    pub headroom_weight: u64,
    pub link_bandwidth_weight: u64,
    pub max_fallback_candidates: usize,
}

impl LiquidBuildPolicy {
    #[must_use]
    pub const fn new(
        bao_warmth_weight: u64,
        headroom_weight: u64,
        link_bandwidth_weight: u64,
        max_fallback_candidates: usize,
    ) -> Self {
        let clamped_fallbacks = if max_fallback_candidates > MAX_FALLBACK_CANDIDATES {
            MAX_FALLBACK_CANDIDATES
        } else {
            max_fallback_candidates
        };
        Self {
            bao_warmth_weight,
            headroom_weight,
            link_bandwidth_weight,
            max_fallback_candidates: clamped_fallbacks,
        }
    }
}

impl Default for LiquidBuildPolicy {
    fn default() -> Self {
        Self {
            bao_warmth_weight: DEFAULT_LIQUID_BAO_WARMTH_WEIGHT,
            headroom_weight: DEFAULT_LIQUID_HEADROOM_WEIGHT,
            link_bandwidth_weight: DEFAULT_LIQUID_LINK_BANDWIDTH_WEIGHT,
            max_fallback_candidates: DEFAULT_LIQUID_FALLBACK_COUNT,
        }
    }
}

/// One scored and ranked builder assignment inside a [`LiquidBuildDispatchPlan`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RankedBuilderAssignment {
    pub host_id: String,
    pub iroh_endpoint_id: Option<String>,
    pub offer_revision: u64,
    pub native_target: BuildTargetTriple,
    pub is_cross_target: bool,
    pub link_tier: LinkFabricTier,
    pub link_bandwidth_mbps: u32,
    pub bao_warm_hit_count: usize,
    pub required_input_count: usize,
    pub bao_warm_hit_ratio_bps: u32,
    pub headroom_bps: u32,
    pub link_score_bps: u32,
    pub composite_score: u64,
}

/// Deterministic primary + ordered fallback build dispatch plan for one compile unit.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiquidBuildDispatchPlan {
    pub unit_id: ContentId,
    pub kind: CompileUnitKind,
    pub target_triple: BuildTargetTriple,
    pub primary: RankedBuilderAssignment,
    pub fallbacks: Vec<RankedBuilderAssignment>,
    pub eligible_candidate_count: usize,
    pub excluded_candidate_count: usize,
    pub plan_digest: ContentId,
}

/// Unified deterministic dispatcher for heterogeneous Cargo / Mantle / Nix compile units
/// backed by live `molten.compute.offer.v1` snapshots, Bao CAS input warmth, CPU/RAM headroom,
/// and TB/RDMA/LAN link bandwidth.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct LiquidBuildDispatcher {
    policy: LiquidBuildPolicy,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ScoredLiquidCandidate<'a> {
    offer: &'a MoltenComputeOfferSnapshot,
    assignment: RankedBuilderAssignment,
}

impl LiquidBuildDispatcher {
    #[must_use]
    pub const fn new(policy: LiquidBuildPolicy) -> Self {
        Self { policy }
    }

    #[must_use]
    pub fn with_default_policy() -> Self {
        Self::default()
    }

    #[must_use]
    pub const fn policy(&self) -> LiquidBuildPolicy {
        self.policy
    }

    /// Rank all eligible heterogeneous builders for `request` and emit a deterministic
    /// primary + fallback [`LiquidBuildDispatchPlan`].
    ///
    /// Order-independent: any permutation of `offers` produces the identical plan and digest.
    pub fn plan(
        &self,
        offers: &[MoltenComputeOfferSnapshot],
        request: &LiquidBuildUnitRequest,
    ) -> Result<LiquidBuildDispatchPlan, PlacementError> {
        if offers.is_empty() {
            return Err(PlacementError::EmptyPool);
        }
        if offers.len() > MAX_FLEET_CANDIDATES {
            return Err(PlacementError::TooManyCandidates {
                count: offers.len(),
                max: MAX_FLEET_CANDIDATES,
            });
        }
        if request.required_bao_input_digests.len() > MAX_PLACEMENT_INPUTS {
            return Err(PlacementError::TooManyRequiredInputs {
                count: request.required_bao_input_digests.len(),
                max: MAX_PLACEMENT_INPUTS,
            });
        }

        let mut any_supports_target = false;
        let mut eligible: Vec<ScoredLiquidCandidate<'_>> = Vec::new();
        let mut excluded_count: usize = 0;
        let mut seen_host_ids: BTreeSet<&str> = BTreeSet::new();

        for offer in offers {
            offer.validate()?;
            if !seen_host_ids.insert(offer.host_id.as_str()) {
                return Err(PlacementError::InvalidRequest {
                    reason: format!("duplicate offer host_id `{}`", offer.host_id),
                });
            }
            let target_match =
                offer.match_target(request.target_triple, request.allow_cross_target);
            let Some(is_cross_target) = target_match else {
                excluded_count = excluded_count.saturating_add(1);
                continue;
            };
            any_supports_target = true;

            if !offer.health.is_schedulable()
                || !offer.supported_compile_units.contains(&request.kind)
                || !offer.has_headroom(request.requested_cpu_cores, request.requested_memory_mib)
            {
                excluded_count = excluded_count.saturating_add(1);
                continue;
            }

            let assignment = self.score_offer(offer, request, is_cross_target);
            eligible.push(ScoredLiquidCandidate { offer, assignment });
        }

        if !any_supports_target {
            return Err(PlacementError::UnsupportedSystem {
                system: request.target_triple.as_str().to_owned(),
            });
        }

        eligible.sort_by(|left, right| {
            left.assignment
                .is_cross_target
                .cmp(&right.assignment.is_cross_target)
                .then_with(|| {
                    right
                        .assignment
                        .composite_score
                        .cmp(&left.assignment.composite_score)
                })
                .then_with(|| {
                    right
                        .assignment
                        .bao_warm_hit_count
                        .cmp(&left.assignment.bao_warm_hit_count)
                })
                .then_with(|| {
                    right
                        .assignment
                        .link_bandwidth_mbps
                        .cmp(&left.assignment.link_bandwidth_mbps)
                })
                .then_with(|| {
                    right
                        .assignment
                        .headroom_bps
                        .cmp(&left.assignment.headroom_bps)
                })
                .then_with(|| left.offer.active_jobs.cmp(&right.offer.active_jobs))
                .then_with(|| left.assignment.host_id.cmp(&right.assignment.host_id))
        });

        let eligible_candidate_count = eligible.len();
        let mut ranked_iter = eligible.into_iter().map(|entry| entry.assignment);
        let Some(primary) = ranked_iter.next() else {
            return Err(PlacementError::NoEligibleBuilder);
        };
        let fallback_cap = self
            .policy
            .max_fallback_candidates
            .min(MAX_FALLBACK_CANDIDATES);
        let fallbacks: Vec<RankedBuilderAssignment> = ranked_iter.take(fallback_cap).collect();

        let plan_digest = compute_liquid_plan_digest(
            &request.unit_id,
            request.kind,
            request.target_triple,
            &primary,
            &fallbacks,
        );

        Ok(LiquidBuildDispatchPlan {
            unit_id: request.unit_id.clone(),
            kind: request.kind,
            target_triple: request.target_triple,
            primary,
            fallbacks,
            eligible_candidate_count,
            excluded_candidate_count: excluded_count,
            plan_digest,
        })
    }

    /// Schedule a batch of heterogeneous compile units sequentially while deducting projected
    /// CPU cores, RAM, and job slots from each selected primary builder's live offer snapshot.
    pub fn plan_batch(
        &self,
        offers: &[MoltenComputeOfferSnapshot],
        requests: &[LiquidBuildUnitRequest],
    ) -> Result<Vec<LiquidBuildDispatchPlan>, PlacementError> {
        if offers.is_empty() {
            return Err(PlacementError::EmptyPool);
        }
        if offers.len() > MAX_FLEET_CANDIDATES {
            return Err(PlacementError::TooManyCandidates {
                count: offers.len(),
                max: MAX_FLEET_CANDIDATES,
            });
        }
        let mut projected = offers.to_vec();
        let mut plans = Vec::with_capacity(requests.len());

        for request in requests {
            let plan = self.plan(&projected, request)?;
            if let Some(selected) = projected
                .iter_mut()
                .find(|offer| offer.host_id == plan.primary.host_id)
            {
                selected.available_cpu_cores = selected
                    .available_cpu_cores
                    .saturating_sub(request.requested_cpu_cores);
                selected.available_memory_mib = selected
                    .available_memory_mib
                    .saturating_sub(request.requested_memory_mib);
                selected.active_jobs = selected.active_jobs.saturating_add(1);
            }
            plans.push(plan);
        }

        Ok(plans)
    }

    fn score_offer(
        &self,
        offer: &MoltenComputeOfferSnapshot,
        request: &LiquidBuildUnitRequest,
        is_cross_target: bool,
    ) -> RankedBuilderAssignment {
        let required_input_count = request.required_bao_input_digests.len();
        let bao_warm_hit_count = request
            .required_bao_input_digests
            .intersection(&offer.bao_warm_input_digests)
            .count();
        let bao_warm_hit_ratio_bps = compute_ratio_bps(
            u128::try_from(bao_warm_hit_count).unwrap_or(u128::MAX),
            u128::try_from(required_input_count).unwrap_or(u128::MAX),
        );

        let remaining_cpu = offer
            .available_cpu_cores
            .saturating_sub(request.requested_cpu_cores);
        let cpu_headroom_bps =
            compute_ratio_bps(u128::from(remaining_cpu), u128::from(offer.total_cpu_cores));

        let remaining_mem = offer
            .available_memory_mib
            .saturating_sub(request.requested_memory_mib);
        let mem_headroom_bps = compute_ratio_bps(
            u128::from(remaining_mem),
            u128::from(offer.total_memory_mib),
        );

        // Dominant-bottleneck headroom: min(remaining CPU ratio, remaining RAM ratio).
        let headroom_bps = cpu_headroom_bps.min(mem_headroom_bps);

        let effective_bw_mbps = if offer.link_bandwidth_mbps > 0 {
            offer.link_bandwidth_mbps
        } else {
            offer.link_tier.nominal_bandwidth_mbps()
        };
        let link_score_bps = compute_ratio_bps(
            u128::from(effective_bw_mbps),
            u128::from(LINK_BANDWIDTH_CEILING_MBPS),
        );

        let warm_term =
            u64::from(bao_warm_hit_ratio_bps).saturating_mul(self.policy.bao_warmth_weight);
        let headroom_term = u64::from(headroom_bps).saturating_mul(self.policy.headroom_weight);
        let link_term = u64::from(link_score_bps).saturating_mul(self.policy.link_bandwidth_weight);
        let composite_score = warm_term
            .saturating_add(headroom_term)
            .saturating_add(link_term);

        RankedBuilderAssignment {
            host_id: offer.host_id.clone(),
            iroh_endpoint_id: offer.iroh_endpoint_id.clone(),
            offer_revision: offer.offer_revision,
            native_target: offer.native_target,
            is_cross_target,
            link_tier: offer.link_tier,
            link_bandwidth_mbps: effective_bw_mbps,
            bao_warm_hit_count,
            required_input_count,
            bao_warm_hit_ratio_bps,
            headroom_bps,
            link_score_bps,
            composite_score,
        }
    }
}

fn compute_liquid_plan_digest(
    unit_id: &ContentId,
    kind: CompileUnitKind,
    target_triple: BuildTargetTriple,
    primary: &RankedBuilderAssignment,
    fallbacks: &[RankedBuilderAssignment],
) -> ContentId {
    let mut hasher = blake3::Hasher::new();
    hasher.update(LIQUID_BUILD_PLAN_DOMAIN.as_bytes());
    hasher.update(&[0]);
    hasher.update(unit_id.as_str().as_bytes());
    hasher.update(&[0]);
    hasher.update(kind.as_str().as_bytes());
    hasher.update(&[0]);
    hasher.update(target_triple.as_str().as_bytes());
    hasher.update(&[0]);
    hash_ranked_assignment(&mut hasher, primary);
    let fallback_len = u64::try_from(fallbacks.len()).unwrap_or(u64::MAX);
    hasher.update(&fallback_len.to_le_bytes());
    for fallback in fallbacks {
        hash_ranked_assignment(&mut hasher, fallback);
    }
    let hex = hasher.finalize().to_hex().to_string();
    ContentId::from_blake3_hex(hex).unwrap_or_else(|_| unit_id.clone())
}

fn hash_ranked_assignment(hasher: &mut blake3::Hasher, assignment: &RankedBuilderAssignment) {
    hasher.update(assignment.host_id.as_bytes());
    hasher.update(&[0]);
    hasher.update(&assignment.offer_revision.to_le_bytes());
    hasher.update(assignment.native_target.as_str().as_bytes());
    hasher.update(&[u8::from(assignment.is_cross_target)]);
    hasher.update(assignment.link_tier.as_str().as_bytes());
    hasher.update(&assignment.link_bandwidth_mbps.to_le_bytes());
    let hits_u64 = u64::try_from(assignment.bao_warm_hit_count).unwrap_or(u64::MAX);
    hasher.update(&hits_u64.to_le_bytes());
    hasher.update(&assignment.headroom_bps.to_le_bytes());
    hasher.update(&assignment.link_score_bps.to_le_bytes());
    hasher.update(&assignment.composite_score.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cid(ch: char) -> ContentId {
        ContentId::from_blake3_hex(ch.to_string().repeat(64)).unwrap_or_else(|_| unreachable!())
    }

    fn cid_u32(n: u32) -> ContentId {
        let hex = blake3::hash(&n.to_le_bytes()).to_hex().to_string();
        ContentId::from_blake3_hex(hex).unwrap_or_else(|_| unreachable!())
    }

    fn builder(host_id: &str, health: BuilderHealth) -> FleetBuilderCandidate {
        FleetBuilderCandidate {
            host_id: host_id.to_owned(),
            health,
            supported_systems: BTreeSet::from(["x86_64-linux".to_owned()]),
            warm_input_digests: BTreeSet::new(),
            active_cpu_cores: 2,
            total_cpu_cores: 16,
            active_memory_mib: 4_096,
            total_memory_mib: 65_536,
            active_jobs: 1,
            max_concurrent_jobs: 8,
        }
    }

    fn request(inputs: &[ContentId]) -> DerivationPlacementRequest {
        DerivationPlacementRequest {
            derivation_id: cid('a'),
            system: "x86_64-linux".to_owned(),
            required_input_digests: inputs.iter().cloned().collect(),
            requested_cpu_cores: 2,
            requested_memory_mib: 4_096,
        }
    }

    #[test]
    fn empty_pool_returns_empty_pool_error() {
        let scheduler = FleetMantleScheduler::with_default_policy();
        let req = request(&[cid('1')]);
        assert_eq!(scheduler.place(&[], &req), Err(PlacementError::EmptyPool));
    }

    #[test]
    fn unsupported_system_returns_typed_error() {
        let scheduler = FleetMantleScheduler::with_default_policy();
        let candidates = vec![builder("aspen3", BuilderHealth::Healthy)];
        let mut req = request(&[cid('1')]);
        req.system = "aarch64-darwin".to_owned();
        assert_eq!(
            scheduler.place(&candidates, &req),
            Err(PlacementError::UnsupportedSystem {
                system: "aarch64-darwin".to_owned()
            })
        );
    }

    #[test]
    fn excludes_draining_degraded_and_offline_hosts() {
        let scheduler = FleetMantleScheduler::with_default_policy();
        let mut draining = builder("alpha-draining", BuilderHealth::Draining);
        draining.warm_input_digests.insert(cid('1'));
        let mut degraded = builder("beta-degraded", BuilderHealth::Degraded);
        degraded.warm_input_digests.insert(cid('1'));
        let mut offline = builder("gamma-offline", BuilderHealth::Offline);
        offline.warm_input_digests.insert(cid('1'));

        let req = request(&[cid('1')]);
        assert_eq!(
            scheduler.place(&[draining.clone(), degraded.clone(), offline.clone()], &req),
            Err(PlacementError::NoEligibleBuilder)
        );

        let healthy = builder("delta-healthy", BuilderHealth::Healthy);
        let Ok(decision) = scheduler.place(&[draining, degraded, offline, healthy], &req) else {
            unreachable!("healthy builder must be selected");
        };
        assert_eq!(decision.selected_host_id, "delta-healthy");
        assert_eq!(decision.eligible_candidate_count, 1);
        assert_eq!(decision.excluded_candidate_count, 3);
    }

    #[test]
    fn prefers_warm_blake3_cache_affinity_over_slightly_less_loaded_cold_host() {
        let scheduler = FleetMantleScheduler::with_default_policy();
        let mut cold_idle = builder("aspen3", BuilderHealth::Healthy);
        cold_idle.active_cpu_cores = 0;
        cold_idle.active_memory_mib = 0;
        cold_idle.active_jobs = 0;

        let mut warm_busy = builder("britton-desktop", BuilderHealth::Healthy);
        warm_busy.active_cpu_cores = 6;
        warm_busy.active_memory_mib = 16_384;
        warm_busy.active_jobs = 2;
        warm_busy.warm_input_digests = BTreeSet::from([cid('1'), cid('2')]);

        let req = request(&[cid('1'), cid('2')]);
        let Ok(decision) = scheduler.place(&[cold_idle, warm_busy], &req) else {
            unreachable!("placement must succeed");
        };
        assert_eq!(decision.selected_host_id, "britton-desktop");
        assert_eq!(decision.warm_hit_count, 2);
        assert_eq!(decision.warm_hit_ratio_bps, 10_000);
    }

    #[test]
    fn deterministic_tie_breaking_is_order_independent() {
        let scheduler = FleetMantleScheduler::with_default_policy();
        let mut host_b = builder("host-b", BuilderHealth::Healthy);
        host_b.warm_input_digests.insert(cid('1'));
        let mut host_a = builder("host-a", BuilderHealth::Healthy);
        host_a.warm_input_digests.insert(cid('1'));

        let req = request(&[cid('1')]);
        let Ok(forward) = scheduler.place(&[host_b.clone(), host_a.clone()], &req) else {
            unreachable!("forward placement must succeed");
        };
        let Ok(reversed) = scheduler.place(&[host_a, host_b], &req) else {
            unreachable!("reversed placement must succeed");
        };

        assert_eq!(forward.selected_host_id, "host-a");
        assert_eq!(forward, reversed);
    }

    #[test]
    fn rejects_over_bound_candidate_pool_and_inputs() {
        let scheduler = FleetMantleScheduler::with_default_policy();
        let req = request(&[cid('1')]);
        let too_many: Vec<FleetBuilderCandidate> = (0..=MAX_FLEET_CANDIDATES)
            .map(|i| builder(&format!("host-{i:04}"), BuilderHealth::Healthy))
            .collect();
        assert_eq!(
            scheduler.place(&too_many, &req),
            Err(PlacementError::TooManyCandidates {
                count: MAX_FLEET_CANDIDATES + 1,
                max: MAX_FLEET_CANDIDATES,
            })
        );

        let too_many_inputs: BTreeSet<ContentId> =
            (0..=(MAX_PLACEMENT_INPUTS as u32)).map(cid_u32).collect();
        let big_req = DerivationPlacementRequest {
            derivation_id: cid('a'),
            system: "x86_64-linux".to_owned(),
            required_input_digests: too_many_inputs,
            requested_cpu_cores: 1,
            requested_memory_mib: 1024,
        };
        assert_eq!(
            scheduler.place(&[builder("aspen3", BuilderHealth::Healthy)], &big_req),
            Err(PlacementError::TooManyRequiredInputs {
                count: MAX_PLACEMENT_INPUTS + 1,
                max: MAX_PLACEMENT_INPUTS,
            })
        );
    }

    #[test]
    fn excludes_builders_without_sufficient_capacity() {
        let scheduler = FleetMantleScheduler::with_default_policy();
        let mut full = builder("full-host", BuilderHealth::Healthy);
        full.active_jobs = full.max_concurrent_jobs;
        let req = request(&[]);
        assert_eq!(
            scheduler.place(&[full], &req),
            Err(PlacementError::NoEligibleBuilder)
        );
    }

    fn liquid_offer(
        host_id: &str,
        native_target: BuildTargetTriple,
        link_tier: LinkFabricTier,
        link_bandwidth_mbps: u32,
    ) -> MoltenComputeOfferSnapshot {
        MoltenComputeOfferSnapshot {
            schema: MOLTEN_COMPUTE_OFFER_SCHEMA.to_owned(),
            host_id: host_id.to_owned(),
            host_incarnation: format!("{host_id}-inc-1"),
            offer_revision: 7,
            health: BuilderHealth::Healthy,
            native_target,
            explicit_cross_targets: BTreeSet::new(),
            supported_compile_units: BTreeSet::from([
                CompileUnitKind::Cargo,
                CompileUnitKind::Mantle,
                CompileUnitKind::Nix,
            ]),
            bao_warm_input_digests: BTreeSet::new(),
            available_cpu_cores: 16,
            total_cpu_cores: 32,
            available_memory_mib: 65_536,
            total_memory_mib: 131_072,
            active_jobs: 1,
            max_concurrent_jobs: 8,
            link_tier,
            link_bandwidth_mbps,
            iroh_endpoint_id: Some(format!("iroh:{host_id}")),
        }
    }

    fn liquid_request(
        kind: CompileUnitKind,
        target_triple: BuildTargetTriple,
        inputs: &[ContentId],
    ) -> LiquidBuildUnitRequest {
        LiquidBuildUnitRequest {
            unit_id: cid('f'),
            kind,
            target_triple,
            allow_cross_target: false,
            required_bao_input_digests: inputs.iter().cloned().collect(),
            requested_cpu_cores: 4,
            requested_memory_mib: 8_192,
        }
    }

    #[test]
    fn liquid_dispatcher_routes_heterogeneous_triples_with_zero_cross_isa_mis_scheduling() {
        let dispatcher = LiquidBuildDispatcher::with_default_policy();
        let x86_host = liquid_offer(
            "britton-desktop",
            BuildTargetTriple::X86_64Linux,
            LinkFabricTier::Rdma,
            80_000,
        );
        let arm_linux_host = liquid_offer(
            "aspen-arm-1",
            BuildTargetTriple::Aarch64Linux,
            LinkFabricTier::Lan10G,
            10_000,
        );
        let darwin_host = liquid_offer(
            "britton-mac-pro",
            BuildTargetTriple::Aarch64Darwin,
            LinkFabricTier::Thunderbolt,
            40_000,
        );
        let fleet = vec![
            x86_host.clone(),
            arm_linux_host.clone(),
            darwin_host.clone(),
        ];

        let x86_plan = dispatcher.plan(
            &fleet,
            &liquid_request(
                CompileUnitKind::Cargo,
                BuildTargetTriple::X86_64Linux,
                &[cid('1')],
            ),
        );
        assert_eq!(
            x86_plan.as_ref().map(|p| p.primary.host_id.as_str()),
            Ok("britton-desktop")
        );

        let arm_plan = dispatcher.plan(
            &fleet,
            &liquid_request(
                CompileUnitKind::Mantle,
                BuildTargetTriple::Aarch64Linux,
                &[cid('2')],
            ),
        );
        assert_eq!(
            arm_plan.as_ref().map(|p| p.primary.host_id.as_str()),
            Ok("aspen-arm-1")
        );

        let darwin_plan = dispatcher.plan(
            &fleet,
            &liquid_request(
                CompileUnitKind::Nix,
                BuildTargetTriple::Aarch64Darwin,
                &[cid('3')],
            ),
        );
        assert_eq!(
            darwin_plan.as_ref().map(|p| p.primary.host_id.as_str()),
            Ok("britton-mac-pro")
        );

        // Removing the aarch64-linux host MUST fail closed with UnsupportedSystem — never
        // mis-schedule an aarch64-linux build onto x86_64-linux or aarch64-darwin!
        let no_arm_linux = vec![x86_host, darwin_host];
        assert_eq!(
            dispatcher.plan(
                &no_arm_linux,
                &liquid_request(
                    CompileUnitKind::Cargo,
                    BuildTargetTriple::Aarch64Linux,
                    &[cid('4')]
                ),
            ),
            Err(PlacementError::UnsupportedSystem {
                system: "aarch64-linux".to_owned(),
            })
        );
    }

    #[test]
    fn liquid_dispatcher_prefers_bao_cas_warmth_and_ranks_tb_rdma_lan_fallbacks() {
        let dispatcher = LiquidBuildDispatcher::with_default_policy();

        let mut cold_rdma = liquid_offer(
            "aspen1-cold-rdma",
            BuildTargetTriple::X86_64Linux,
            LinkFabricTier::Rdma,
            80_000,
        );
        cold_rdma.available_cpu_cores = 28;
        cold_rdma.available_memory_mib = 110_000;

        let mut warm_tb = liquid_offer(
            "aspen2-warm-tb",
            BuildTargetTriple::X86_64Linux,
            LinkFabricTier::Thunderbolt,
            40_000,
        );
        warm_tb.bao_warm_input_digests = BTreeSet::from([cid('1'), cid('2'), cid('3')]);

        let mut warm_lan1g = liquid_offer(
            "aspen3-warm-lan1g",
            BuildTargetTriple::X86_64Linux,
            LinkFabricTier::Lan1G,
            1_000,
        );
        warm_lan1g.bao_warm_input_digests = BTreeSet::from([cid('1'), cid('2'), cid('3')]);

        let req = liquid_request(
            CompileUnitKind::Cargo,
            BuildTargetTriple::X86_64Linux,
            &[cid('1'), cid('2'), cid('3')],
        );

        let forward = dispatcher.plan(
            &[cold_rdma.clone(), warm_lan1g.clone(), warm_tb.clone()],
            &req,
        );
        let reversed = dispatcher.plan(&[warm_tb, warm_lan1g, cold_rdma], &req);
        assert_eq!(forward, reversed);

        let Ok(plan) = forward else {
            unreachable!("liquid plan must succeed");
        };
        // Warm TB host beats both warm 1G LAN host (higher fabric bandwidth) and cold RDMA host (Bao warmth).
        assert_eq!(plan.primary.host_id, "aspen2-warm-tb");
        assert_eq!(plan.primary.bao_warm_hit_count, 3);
        assert_eq!(plan.primary.bao_warm_hit_ratio_bps, 10_000);
        assert_eq!(plan.fallbacks.len(), 2);
        assert_eq!(
            plan.fallbacks.first().map(|f| f.host_id.as_str()),
            Some("aspen3-warm-lan1g")
        );
        assert_eq!(
            plan.fallbacks.get(1).map(|f| f.host_id.as_str()),
            Some("aspen1-cold-rdma")
        );
    }

    #[test]
    fn liquid_dispatcher_explicit_cross_target_ranks_strictly_after_native() {
        let dispatcher = LiquidBuildDispatcher::with_default_policy();

        let mut x86_with_cross = liquid_offer(
            "x86-cross-builder",
            BuildTargetTriple::X86_64Linux,
            LinkFabricTier::Rdma,
            80_000,
        );
        x86_with_cross
            .explicit_cross_targets
            .insert(BuildTargetTriple::Aarch64Linux);
        x86_with_cross.bao_warm_input_digests.insert(cid('9'));

        let native_arm = liquid_offer(
            "arm-native-builder",
            BuildTargetTriple::Aarch64Linux,
            LinkFabricTier::Lan1G,
            1_000,
        );

        // Even with allow_cross_target=false, x86_with_cross is excluded!
        let strict_req = liquid_request(
            CompileUnitKind::Mantle,
            BuildTargetTriple::Aarch64Linux,
            &[cid('9')],
        );
        assert_eq!(
            dispatcher.plan(&[x86_with_cross.clone()], &strict_req),
            Err(PlacementError::UnsupportedSystem {
                system: "aarch64-linux".to_owned(),
            })
        );

        // With allow_cross_target=true, native ARM still ranks ahead of cross x86,
        // while cross x86 is preserved as the deterministic fallback!
        let mut cross_req = strict_req;
        cross_req.allow_cross_target = true;
        let Ok(plan) = dispatcher.plan(&[x86_with_cross, native_arm], &cross_req) else {
            unreachable!("cross-target plan must succeed");
        };
        assert_eq!(plan.primary.host_id, "arm-native-builder");
        assert!(!plan.primary.is_cross_target);
        assert_eq!(
            plan.fallbacks
                .first()
                .map(|f| (f.host_id.as_str(), f.is_cross_target)),
            Some(("x86-cross-builder", true))
        );
    }

    #[test]
    fn liquid_dispatcher_rejects_wrong_offer_schema_and_accounts_batch_reservations() {
        let dispatcher = LiquidBuildDispatcher::with_default_policy();
        let mut bad = liquid_offer(
            "bad-schema-host",
            BuildTargetTriple::X86_64Linux,
            LinkFabricTier::Lan10G,
            10_000,
        );
        bad.schema = "wrong.schema.v0".to_owned();
        assert!(matches!(
            dispatcher.plan(
                &[bad],
                &liquid_request(CompileUnitKind::Cargo, BuildTargetTriple::X86_64Linux, &[]),
            ),
            Err(PlacementError::InvalidRequest { .. })
        ));

        let mut host_a = liquid_offer(
            "host-a",
            BuildTargetTriple::X86_64Linux,
            LinkFabricTier::Thunderbolt,
            40_000,
        );
        host_a.available_cpu_cores = 8;
        host_a.total_cpu_cores = 8;
        host_a.max_concurrent_jobs = 2;
        host_a.active_jobs = 0;

        let mut host_b = host_a.clone();
        host_b.host_id = "host-b".to_owned();

        let r1 = liquid_request(CompileUnitKind::Cargo, BuildTargetTriple::X86_64Linux, &[]);
        let mut r2 = r1.clone();
        r2.unit_id = cid('e');
        let Ok(plans) = dispatcher.plan_batch(&[host_a, host_b], &[r1, r2]) else {
            unreachable!("batch plan must succeed");
        };
        assert_eq!(plans.len(), 2);
        assert_eq!(
            plans.first().map(|p| p.primary.host_id.as_str()),
            Some("host-a")
        );
        assert_eq!(
            plans.get(1).map(|p| p.primary.host_id.as_str()),
            Some("host-b")
        );
    }

    #[test]
    fn liquid_dispatcher_rejects_duplicate_host_id_offers_fail_closed() {
        let dispatcher = LiquidBuildDispatcher::with_default_policy();
        let offer_1 = liquid_offer(
            "aspen2",
            BuildTargetTriple::X86_64Linux,
            LinkFabricTier::Thunderbolt,
            40_000,
        );
        let mut offer_2 = offer_1.clone();
        offer_2.offer_revision = 8;

        let req = liquid_request(CompileUnitKind::Cargo, BuildTargetTriple::X86_64Linux, &[]);
        assert!(matches!(
            dispatcher.plan(&[offer_1, offer_2], &req),
            Err(PlacementError::InvalidRequest { .. })
        ));
    }
}
