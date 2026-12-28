//! Pure deterministic planner for speculative multi-arch fleet builds (`no_std + alloc`).
//!
//! Maps an incoming `jj` commit/change observation plus the live fleet builder
//! inventory into an ordered list of [`SpeculativeBuildJob`] dispatches while
//! enforcing:
//! - Architecture affinity (`x86_64-linux` closures to `x86_64` builders,
//!   `aarch64-linux` closures to `aarch64` builders).
//! - Slot capacity accounting across the batch without oversubscription.
//! - Cache-hit deduplication for already-cached `(commit_sha, target_host)` pairs.
//! - Fail-closed exclusion of paused, unhealthy, or endpoint-less builders with
//!   structured [`SkippedReason`] diagnostics.

use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::Reverse;
use core::fmt;

use crate::identity::GitRevision;
use crate::support::bounded_token;

/// Maximum UTF-8 byte length accepted for identifier tokens (repo, host, sha, endpoint).
pub const MAX_SPECULATIVE_TOKEN_BYTES: usize = 256;

/// Target CPU/OS architecture for a NixOS fleet closure and builder node.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum TargetArch {
    #[serde(rename = "x86_64-linux")]
    X86_64Linux,
    #[serde(rename = "aarch64-linux")]
    Aarch64Linux,
}

impl TargetArch {
    /// Canonical Nix system triple string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::X86_64Linux => "x86_64-linux",
            Self::Aarch64Linux => "aarch64-linux",
        }
    }
}

impl fmt::Display for TargetArch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One fleet host whose NixOS closure is affected by an observed commit.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AffectedHost {
    pub host: String,
    pub target_arch: TargetArch,
    /// Scheduling priority (higher value is scheduled earlier).
    #[serde(default = "crate::support::zero_u32")]
    pub priority: u32,
    /// Optional per-host CAS publish target overriding the planner default.
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub cas_publish_target: Option<String>,
}

/// Incoming `jj` commit / change observation triggering speculative fleet builds.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitEvent {
    pub repo: String,
    pub change_id: String,
    pub commit_sha: GitRevision,
    #[serde(default = "crate::support::vec")]
    pub affected_hosts: Vec<AffectedHost>,
}

/// Live builder capacity and transport metadata for one fleet builder node.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuilderNode {
    pub machine: String,
    pub arch: TargetArch,
    pub healthy: bool,
    #[serde(default = "crate::support::false_flag")]
    pub paused: bool,
    pub active_slots: u32,
    pub max_slots: u32,
    pub iroh_endpoint_id: String,
}

impl BuilderNode {
    /// Remaining free build slots on this builder (`0` if full or oversubscribed).
    #[must_use]
    pub const fn free_slots(&self) -> u32 {
        self.max_slots.saturating_sub(self.active_slots)
    }

    /// True if the builder is healthy, unpaused, and has a valid Iroh endpoint token.
    #[must_use]
    pub fn is_available(&self) -> bool {
        self.healthy
            && !self.paused
            && bounded_token(&self.iroh_endpoint_id, MAX_SPECULATIVE_TOKEN_BYTES)
    }
}

/// Cache key proving `(commit_sha, target_host)` is already built and present in CAS.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CachedClosure {
    pub commit_sha: GitRevision,
    pub target_host: String,
}

/// Concrete speculative build dispatch assigned to one builder node.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpeculativeBuildJob {
    pub target_host: String,
    pub target_arch: TargetArch,
    pub assigned_builder: String,
    pub builder_iroh_endpoint_id: String,
    pub commit_sha: GitRevision,
    pub change_id: String,
    pub cas_publish_target: String,
    pub priority: u32,
}

/// Structured diagnostic explaining why an affected host was not scheduled.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SkippedReason {
    AlreadyCached {
        commit_sha: GitRevision,
    },
    DuplicateTargetInEvent,
    NoBuilderForArch {
        arch: TargetArch,
    },
    AllBuildersUnavailable {
        arch: TargetArch,
        unhealthy_count: u32,
        paused_count: u32,
        missing_endpoint_count: u32,
    },
    SlotsExhausted {
        arch: TargetArch,
        eligible_builders: u32,
    },
}

/// One skipped host entry with its fail-closed diagnostic reason.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkippedHostBuild {
    pub target_host: String,
    pub target_arch: TargetArch,
    pub reason: SkippedReason,
}

/// Complete deterministic speculative build plan produced for one [`CommitEvent`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpeculativeBuildPlan {
    pub repo: String,
    pub change_id: String,
    pub commit_sha: GitRevision,
    #[serde(default = "crate::support::vec")]
    pub jobs: Vec<SpeculativeBuildJob>,
    #[serde(default = "crate::support::vec")]
    pub skipped: Vec<SkippedHostBuild>,
}

/// Validation errors returned fail-closed when planning inputs are malformed.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SpeculativeBuildError {
    InvalidToken { field: String },
    DuplicateBuilder { machine: String },
}

impl fmt::Display for SpeculativeBuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidToken { field } => {
                write!(f, "invalid or empty token for field `{field}`")
            }
            Self::DuplicateBuilder { machine } => {
                write!(f, "duplicate builder machine `{machine}` in inventory")
            }
        }
    }
}

impl core::error::Error for SpeculativeBuildError {}

struct MutableBuilder<'a> {
    node: &'a BuilderNode,
    active_slots: u32,
    remaining_slots: u32,
}

/// Plan deterministic multi-arch speculative fleet builds for an observed commit.
///
/// Hosts are scheduled in descending `priority` order (tie-broken lexicographically
/// by `(host, target_arch)`). For each uncached host, the planner selects the
/// healthy, unpaused, endpoint-ready builder matching `target_arch` with the
/// greatest remaining slot headroom (tie-broken by lowest `active_slots`, then
/// lexicographically by builder `machine` name).
pub fn plan_speculative_builds(
    event: &CommitEvent,
    builders: &[BuilderNode],
    cached_closures: &[CachedClosure],
    default_cas_publish_target: &str,
) -> Result<SpeculativeBuildPlan, SpeculativeBuildError> {
    validate_inputs(event, builders, cached_closures, default_cas_publish_target)?;

    let mut builder_pool: Vec<MutableBuilder<'_>> = builders
        .iter()
        .map(|node| MutableBuilder {
            node,
            active_slots: node.active_slots,
            remaining_slots: node.free_slots(),
        })
        .collect();
    builder_pool.sort_by(|a, b| a.node.machine.cmp(&b.node.machine));

    let cached_set: BTreeSet<(&str, &str)> = cached_closures
        .iter()
        .map(|entry| (entry.commit_sha.as_str(), entry.target_host.as_str()))
        .collect();

    let mut ordered_targets: Vec<&AffectedHost> = event.affected_hosts.iter().collect();
    ordered_targets.sort_by(|a, b| {
        Reverse(a.priority)
            .cmp(&Reverse(b.priority))
            .then_with(|| a.host.cmp(&b.host))
            .then_with(|| a.target_arch.cmp(&b.target_arch))
    });

    let mut seen_hosts: BTreeSet<&str> = BTreeSet::new();
    let mut jobs = Vec::new();
    let mut skipped = Vec::new();

    for target in ordered_targets {
        if !seen_hosts.insert(target.host.as_str()) {
            skipped.push(SkippedHostBuild {
                target_host: target.host.clone(),
                target_arch: target.target_arch,
                reason: SkippedReason::DuplicateTargetInEvent,
            });
            continue;
        }

        if cached_set.contains(&(event.commit_sha.as_str(), target.host.as_str())) {
            skipped.push(SkippedHostBuild {
                target_host: target.host.clone(),
                target_arch: target.target_arch,
                reason: SkippedReason::AlreadyCached {
                    commit_sha: event.commit_sha.clone(),
                },
            });
            continue;
        }

        match select_builder(&mut builder_pool, target.target_arch) {
            Ok((assigned_builder, builder_iroh_endpoint_id)) => {
                let cas_publish_target = target
                    .cas_publish_target
                    .clone()
                    .unwrap_or_else(|| String::from(default_cas_publish_target));
                jobs.push(SpeculativeBuildJob {
                    target_host: target.host.clone(),
                    target_arch: target.target_arch,
                    assigned_builder,
                    builder_iroh_endpoint_id,
                    commit_sha: event.commit_sha.clone(),
                    change_id: event.change_id.clone(),
                    cas_publish_target,
                    priority: target.priority,
                });
            }
            Err(reason) => {
                skipped.push(SkippedHostBuild {
                    target_host: target.host.clone(),
                    target_arch: target.target_arch,
                    reason,
                });
            }
        }
    }

    Ok(SpeculativeBuildPlan {
        repo: event.repo.clone(),
        change_id: event.change_id.clone(),
        commit_sha: event.commit_sha.clone(),
        jobs,
        skipped,
    })
}

fn validate_inputs(
    event: &CommitEvent,
    builders: &[BuilderNode],
    cached_closures: &[CachedClosure],
    default_cas_publish_target: &str,
) -> Result<(), SpeculativeBuildError> {
    if !bounded_token(&event.repo, MAX_SPECULATIVE_TOKEN_BYTES) {
        return Err(SpeculativeBuildError::InvalidToken {
            field: String::from("event.repo"),
        });
    }
    if !bounded_token(&event.change_id, MAX_SPECULATIVE_TOKEN_BYTES) {
        return Err(SpeculativeBuildError::InvalidToken {
            field: String::from("event.change_id"),
        });
    }
    if !bounded_token(&event.commit_sha, MAX_SPECULATIVE_TOKEN_BYTES) {
        return Err(SpeculativeBuildError::InvalidToken {
            field: String::from("event.commit_sha"),
        });
    }
    if !bounded_token(default_cas_publish_target, MAX_SPECULATIVE_TOKEN_BYTES) {
        return Err(SpeculativeBuildError::InvalidToken {
            field: String::from("default_cas_publish_target"),
        });
    }

    for target in &event.affected_hosts {
        if !bounded_token(&target.host, MAX_SPECULATIVE_TOKEN_BYTES) {
            return Err(SpeculativeBuildError::InvalidToken {
                field: String::from("event.affected_hosts.host"),
            });
        }
        if let Some(cas) = &target.cas_publish_target
            && !bounded_token(cas, MAX_SPECULATIVE_TOKEN_BYTES)
        {
            return Err(SpeculativeBuildError::InvalidToken {
                field: String::from("event.affected_hosts.cas_publish_target"),
            });
        }
    }

    let mut seen_builders: BTreeSet<&str> = BTreeSet::new();
    for builder in builders {
        if !bounded_token(&builder.machine, MAX_SPECULATIVE_TOKEN_BYTES) {
            return Err(SpeculativeBuildError::InvalidToken {
                field: String::from("builders.machine"),
            });
        }
        if !seen_builders.insert(builder.machine.as_str()) {
            return Err(SpeculativeBuildError::DuplicateBuilder {
                machine: builder.machine.clone(),
            });
        }
    }

    for cached in cached_closures {
        if !bounded_token(&cached.commit_sha, MAX_SPECULATIVE_TOKEN_BYTES) {
            return Err(SpeculativeBuildError::InvalidToken {
                field: String::from("cached_closures.commit_sha"),
            });
        }
        if !bounded_token(&cached.target_host, MAX_SPECULATIVE_TOKEN_BYTES) {
            return Err(SpeculativeBuildError::InvalidToken {
                field: String::from("cached_closures.target_host"),
            });
        }
    }

    Ok(())
}

fn select_builder(
    pool: &mut [MutableBuilder<'_>],
    arch: TargetArch,
) -> Result<(String, String), SkippedReason> {
    let mut matching_arch_count: u32 = 0;
    let mut unhealthy_count: u32 = 0;
    let mut paused_count: u32 = 0;
    let mut missing_endpoint_count: u32 = 0;
    let mut eligible_builders: u32 = 0;

    let mut best_idx: Option<usize> = None;

    for (idx, candidate) in pool.iter().enumerate() {
        if candidate.node.arch != arch {
            continue;
        }
        matching_arch_count = matching_arch_count.saturating_add(1);

        let has_endpoint = bounded_token(
            &candidate.node.iroh_endpoint_id,
            MAX_SPECULATIVE_TOKEN_BYTES,
        );
        if !candidate.node.healthy {
            unhealthy_count = unhealthy_count.saturating_add(1);
        }
        if candidate.node.paused {
            paused_count = paused_count.saturating_add(1);
        }
        if !has_endpoint {
            missing_endpoint_count = missing_endpoint_count.saturating_add(1);
        }
        if !candidate.node.healthy || candidate.node.paused || !has_endpoint {
            continue;
        }

        eligible_builders = eligible_builders.saturating_add(1);
        if candidate.remaining_slots == 0 {
            continue;
        }

        let replace = match best_idx.and_then(|current| pool.get(current)) {
            None => true,
            Some(current_best) => {
                (
                    Reverse(candidate.remaining_slots),
                    candidate.active_slots,
                    candidate.node.machine.as_str(),
                ) < (
                    Reverse(current_best.remaining_slots),
                    current_best.active_slots,
                    current_best.node.machine.as_str(),
                )
            }
        };
        if replace {
            best_idx = Some(idx);
        }
    }

    if let Some(idx) = best_idx
        && let Some(chosen) = pool.get_mut(idx)
    {
        chosen.remaining_slots = chosen.remaining_slots.saturating_sub(1);
        chosen.active_slots = chosen.active_slots.saturating_add(1);
        return Ok((
            chosen.node.machine.clone(),
            chosen.node.iroh_endpoint_id.clone(),
        ));
    }

    if matching_arch_count == 0 {
        return Err(SkippedReason::NoBuilderForArch { arch });
    }
    if eligible_builders == 0 {
        return Err(SkippedReason::AllBuildersUnavailable {
            arch,
            unhealthy_count,
            paused_count,
            missing_endpoint_count,
        });
    }
    Err(SkippedReason::SlotsExhausted {
        arch,
        eligible_builders,
    })
}

#[cfg(test)]
mod tests {
    use alloc::string::String;
    use alloc::vec;
    use alloc::vec::Vec;

    use super::{
        AffectedHost, BuilderNode, CachedClosure, CommitEvent, GitRevision, SkippedReason,
        SpeculativeBuildError, SpeculativeBuildPlan, TargetArch, plan_speculative_builds,
    };

    fn fleet_builders() -> Vec<BuilderNode> {
        vec![
            BuilderNode {
                machine: String::from("aspen1"),
                arch: TargetArch::X86_64Linux,
                healthy: true,
                paused: false,
                active_slots: 1,
                max_slots: 4,
                iroh_endpoint_id: String::from("iroh-aspen1"),
            },
            BuilderNode {
                machine: String::from("aspen2"),
                arch: TargetArch::X86_64Linux,
                healthy: true,
                paused: false,
                active_slots: 0,
                max_slots: 4,
                iroh_endpoint_id: String::from("iroh-aspen2"),
            },
            BuilderNode {
                machine: String::from("britton-desktop"),
                arch: TargetArch::X86_64Linux,
                healthy: true,
                paused: false,
                active_slots: 2,
                max_slots: 4,
                iroh_endpoint_id: String::from("iroh-desktop"),
            },
            BuilderNode {
                machine: String::from("britton-mac-pro"),
                arch: TargetArch::Aarch64Linux,
                healthy: true,
                paused: false,
                active_slots: 0,
                max_slots: 2,
                iroh_endpoint_id: String::from("iroh-mac-pro"),
            },
        ]
    }

    fn base_event() -> CommitEvent {
        CommitEvent {
            repo: String::from("onixcomputer/onix-core"),
            change_id: String::from("kvwllrqv"),
            commit_sha: GitRevision::parse("deadbeef0123456789")
                .unwrap_or_else(|err| unreachable!("{err}")),
            affected_hosts: vec![
                AffectedHost {
                    host: String::from("britton-mac-pro"),
                    target_arch: TargetArch::Aarch64Linux,
                    priority: 50,
                    cas_publish_target: None,
                },
                AffectedHost {
                    host: String::from("aspen2"),
                    target_arch: TargetArch::X86_64Linux,
                    priority: 100,
                    cas_publish_target: None,
                },
                AffectedHost {
                    host: String::from("aspen1"),
                    target_arch: TargetArch::X86_64Linux,
                    priority: 80,
                    cas_publish_target: Some(String::from("iroh-cas://aspen-override")),
                },
            ],
        }
    }

    #[test]
    fn multi_arch_speculative_dispatch_routes_and_balances_deterministically() {
        let event = base_event();
        let builders = fleet_builders();

        let plan = plan_speculative_builds(&event, &builders, &[], "iroh-cas://fleet-cache")
            .unwrap_or_else(|e| unreachable!("{e:?}"));

        // Repeat with reversed builder order -> identical deterministic output.
        let mut reversed_builders = builders;
        reversed_builders.reverse();
        let plan_rev =
            plan_speculative_builds(&event, &reversed_builders, &[], "iroh-cas://fleet-cache")
                .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(plan, plan_rev);

        assert!(plan.skipped.is_empty());
        assert_eq!(plan.jobs.len(), 3);

        // Priority 100: aspen2 (x86_64) -> aspen2 (4 free slots, 0 active).
        let j0 = plan.jobs.first().unwrap_or_else(|| unreachable!());
        assert_eq!(j0.target_host, "aspen2");
        assert_eq!(j0.target_arch, TargetArch::X86_64Linux);
        assert_eq!(j0.assigned_builder, "aspen2");
        assert_eq!(j0.cas_publish_target, "iroh-cas://fleet-cache");

        // Priority 80: aspen1 (x86_64) -> aspen1 (3 free, 1 active ties aspen2's 3 free, 1 active -> lex aspen1 < aspen2).
        let j1 = plan.jobs.get(1).unwrap_or_else(|| unreachable!());
        assert_eq!(j1.target_host, "aspen1");
        assert_eq!(j1.target_arch, TargetArch::X86_64Linux);
        assert_eq!(j1.assigned_builder, "aspen1");
        assert_eq!(j1.cas_publish_target, "iroh-cas://aspen-override");

        // Priority 50: britton-mac-pro (aarch64) -> britton-mac-pro.
        let j2 = plan.jobs.get(2).unwrap_or_else(|| unreachable!());
        assert_eq!(j2.target_host, "britton-mac-pro");
        assert_eq!(j2.target_arch, TargetArch::Aarch64Linux);
        assert_eq!(j2.assigned_builder, "britton-mac-pro");
        assert_eq!(j2.builder_iroh_endpoint_id, "iroh-mac-pro");

        // JSON round-trip preserves full plan.
        let encoded = serde_json::to_string(&plan).unwrap_or_else(|e| unreachable!("{e:?}"));
        let decoded: SpeculativeBuildPlan =
            serde_json::from_str(&encoded).unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(decoded, plan);
    }

    #[test]
    fn cache_hit_deduplication_skips_without_consuming_builder_slots() {
        let mut event = base_event();
        event.affected_hosts = vec![
            AffectedHost {
                host: String::from("aspen2"),
                target_arch: TargetArch::X86_64Linux,
                priority: 100,
                cas_publish_target: None,
            },
            AffectedHost {
                host: String::from("aspen1"),
                target_arch: TargetArch::X86_64Linux,
                priority: 80,
                cas_publish_target: None,
            },
        ];

        // Single x86_64 builder with only 1 free slot.
        let builders = vec![BuilderNode {
            machine: String::from("aspen1"),
            arch: TargetArch::X86_64Linux,
            healthy: true,
            paused: false,
            active_slots: 0,
            max_slots: 1,
            iroh_endpoint_id: String::from("iroh-aspen1"),
        }];

        let cached = vec![CachedClosure {
            commit_sha: event.commit_sha.clone(),
            target_host: String::from("aspen2"),
        }];

        let plan = plan_speculative_builds(&event, &builders, &cached, "iroh-cas://fleet-cache")
            .unwrap_or_else(|e| unreachable!("{e:?}"));

        // aspen2 skipped due to cache hit, leaving the single slot free for aspen1!
        assert_eq!(plan.jobs.len(), 1);
        assert_eq!(
            plan.jobs.first().map(|j| j.target_host.as_str()),
            Some("aspen1")
        );
        assert_eq!(plan.skipped.len(), 1);
        let skipped = plan.skipped.first().unwrap_or_else(|| unreachable!());
        assert_eq!(skipped.target_host, "aspen2");
        assert_eq!(
            skipped.reason,
            SkippedReason::AlreadyCached {
                commit_sha: event.commit_sha,
            }
        );
    }

    #[test]
    fn slot_exhaustion_skips_overflow_hosts_fail_closed() {
        let mut event = base_event();
        event.affected_hosts = vec![
            AffectedHost {
                host: String::from("aspen2"),
                target_arch: TargetArch::X86_64Linux,
                priority: 100,
                cas_publish_target: None,
            },
            AffectedHost {
                host: String::from("aspen1"),
                target_arch: TargetArch::X86_64Linux,
                priority: 80,
                cas_publish_target: None,
            },
            AffectedHost {
                host: String::from("aspen3"),
                target_arch: TargetArch::X86_64Linux,
                priority: 60,
                cas_publish_target: None,
            },
        ];

        // Total x86_64 capacity: 2 free slots across 2 builders.
        let builders = vec![
            BuilderNode {
                machine: String::from("aspen1"),
                arch: TargetArch::X86_64Linux,
                healthy: true,
                paused: false,
                active_slots: 1,
                max_slots: 2,
                iroh_endpoint_id: String::from("iroh-aspen1"),
            },
            BuilderNode {
                machine: String::from("aspen2"),
                arch: TargetArch::X86_64Linux,
                healthy: true,
                paused: false,
                active_slots: 3,
                max_slots: 4,
                iroh_endpoint_id: String::from("iroh-aspen2"),
            },
        ];

        let plan = plan_speculative_builds(&event, &builders, &[], "iroh-cas://fleet-cache")
            .unwrap_or_else(|e| unreachable!("{e:?}"));

        assert_eq!(plan.jobs.len(), 2);
        assert_eq!(plan.skipped.len(), 1);
        let overflow = plan.skipped.first().unwrap_or_else(|| unreachable!());
        assert_eq!(overflow.target_host, "aspen3");
        assert_eq!(
            overflow.reason,
            SkippedReason::SlotsExhausted {
                arch: TargetArch::X86_64Linux,
                eligible_builders: 2,
            }
        );
    }

    #[test]
    fn unhealthy_paused_and_missing_arch_builders_are_never_scheduled() {
        let event = base_event();
        let builders = vec![
            BuilderNode {
                machine: String::from("aspen1"),
                arch: TargetArch::X86_64Linux,
                healthy: false,
                paused: false,
                active_slots: 0,
                max_slots: 8,
                iroh_endpoint_id: String::from("iroh-aspen1"),
            },
            BuilderNode {
                machine: String::from("aspen2"),
                arch: TargetArch::X86_64Linux,
                healthy: true,
                paused: true,
                active_slots: 0,
                max_slots: 8,
                iroh_endpoint_id: String::from("iroh-aspen2"),
            },
            BuilderNode {
                machine: String::from("britton-desktop"),
                arch: TargetArch::X86_64Linux,
                healthy: true,
                paused: false,
                active_slots: 0,
                max_slots: 8,
                iroh_endpoint_id: String::new(),
            },
        ];

        let plan = plan_speculative_builds(&event, &builders, &[], "iroh-cas://fleet-cache")
            .unwrap_or_else(|e| unreachable!("{e:?}"));

        assert!(plan.jobs.is_empty());
        assert_eq!(plan.skipped.len(), 3);

        // x86_64 hosts report AllBuildersUnavailable (1 unhealthy, 1 paused, 1 missing endpoint).
        for idx in [0usize, 1usize] {
            let entry = plan.skipped.get(idx).unwrap_or_else(|| unreachable!());
            assert_eq!(
                entry.reason,
                SkippedReason::AllBuildersUnavailable {
                    arch: TargetArch::X86_64Linux,
                    unhealthy_count: 1,
                    paused_count: 1,
                    missing_endpoint_count: 1,
                }
            );
        }

        // aarch64 host reports NoBuilderForArch.
        let arm_entry = plan.skipped.get(2).unwrap_or_else(|| unreachable!());
        assert_eq!(arm_entry.target_host, "britton-mac-pro");
        assert_eq!(
            arm_entry.reason,
            SkippedReason::NoBuilderForArch {
                arch: TargetArch::Aarch64Linux,
            }
        );
    }

    #[test]
    fn duplicate_target_in_event_and_invalid_inputs_handled_fail_closed() {
        let mut event = base_event();
        event.affected_hosts.push(AffectedHost {
            host: String::from("aspen2"),
            target_arch: TargetArch::X86_64Linux,
            priority: 10,
            cas_publish_target: None,
        });

        let builders = fleet_builders();
        let plan = plan_speculative_builds(&event, &builders, &[], "iroh-cas://fleet-cache")
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(plan.jobs.len(), 3);
        assert_eq!(plan.skipped.len(), 1);
        assert_eq!(
            plan.skipped.first().map(|s| &s.reason),
            Some(&SkippedReason::DuplicateTargetInEvent)
        );

        // Duplicate builder machine rejected fail-closed.
        let mut dup_builders = builders;
        if let Some(first) = dup_builders.first().cloned() {
            dup_builders.push(first);
        }
        assert_eq!(
            plan_speculative_builds(&event, &dup_builders, &[], "iroh-cas://fleet-cache"),
            Err(SpeculativeBuildError::DuplicateBuilder {
                machine: String::from("aspen1"),
            })
        );

        // Unknown JSON field rejected by deny_unknown_fields.
        let bad_json =
            r#"{"repo":"r","change_id":"c","commit_sha":"s","affected_hosts":[],"extra":1}"#;
        assert!(serde_json::from_str::<CommitEvent>(bad_json).is_err());
    }
}
