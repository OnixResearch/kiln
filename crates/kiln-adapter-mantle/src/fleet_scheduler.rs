//! Pure deterministic scheduler for placing Mantle derivations across live
//! `kiln-fleet` builders using cache-affinity and Dominant Resource Fairness
//! (DRF) load weighting.

use std::collections::BTreeSet;
use std::fmt;

use kiln_core::types::ContentId;
use serde::{Deserialize, Serialize};

/// Maximum number of builder candidates considered in a single placement call.
pub const MAX_FLEET_CANDIDATES: usize = 256;
/// Maximum number of required input digests on a single placement request.
pub const MAX_PLACEMENT_INPUTS: usize = 1024;
/// Maximum number of warm input digests advertised by a single builder.
pub const MAX_WARM_INPUTS_PER_BUILDER: usize = 4096;
/// Maximum number of supported target systems advertised by a single builder.
pub const MAX_SUPPORTED_SYSTEMS_PER_BUILDER: usize = 16;

/// Basis-point denominator (100.00%).
const BASIS_POINTS_SCALE: u128 = 10_000;
const PLACEMENT_DECISION_DOMAIN: &str = "kiln.mantle.fleet-placement-decision.v1";

/// Default weight applied to warm BLAKE3 cache-affinity ratio (basis points).
pub const DEFAULT_CACHE_AFFINITY_WEIGHT: u64 = 60;
/// Default weight applied to DRF available headroom (basis points).
pub const DEFAULT_DRF_HEADROOM_WEIGHT: u64 = 40;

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
        if self.total_cpu_cores == 0
            || self.total_memory_mib == 0
            || self.max_concurrent_jobs == 0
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
    UnsupportedSystem { system: String },
    NoEligibleBuilder,
    TooManyCandidates { count: usize, max: usize },
    TooManyRequiredInputs { count: usize, max: usize },
    TooManyWarmInputs { host_id: String, count: usize, max: usize },
    TooManySupportedSystems { host_id: String, count: usize, max: usize },
    InvalidRequest { reason: String },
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

        let cache_term = u64::from(warm_hit_ratio_bps)
            .saturating_mul(self.policy.cache_affinity_weight);
        let drf_term =
            u64::from(drf_headroom_bps).saturating_mul(self.policy.drf_headroom_weight);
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
}
