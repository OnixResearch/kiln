//! Pure `#![no_std]` Zero-Trust P2P Builder Pool governance for Kiln fleets:
//! - Systemd cgroup lending caps (`CPUQuota`, `MemoryMax`, `max_jobs`) adapted from `fzakaria/potluck`.
//! - Fixed-point milli-credit fairness ledger with weekly half-life decay and zero starvation.
//! - Bit-for-bit equivocation quarantine binding Wave 8 `VerifiedBitForBit` onto P2P pool outputs.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Minimum allowed lending memory cap (512 MiB).
pub const MIN_LENDING_MEMORY_MIB: u32 = 512;

/// Maximum allowed single-host lending CPU count.
pub const MAX_LENDING_CPUS: u16 = 256;

/// Weekly half-life for pool credit/debt decay (604,800 seconds).
pub const POOL_CREDIT_HALF_LIFE_SECS: u64 = 604_800;

/// Cgroup resource lending bounds for a NixOS/OnixOS builder-pool host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LendingCapSpec {
    pub cpus: u16,
    pub memory_mib: u32,
    pub max_jobs: u16,
}

/// Validation failure for `LendingCapSpec`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LendingCapError {
    ZeroCpus,
    CpusOutOfBounds,
    MemoryTooSmall,
    ZeroJobs,
    JobsExceedCpus,
}

impl LendingCapSpec {
    /// Validate fail-closed cgroup lending bounds.
    pub const fn validate(self) -> Result<(), LendingCapError> {
        if self.cpus == 0 {
            return Err(LendingCapError::ZeroCpus);
        }
        if self.cpus > MAX_LENDING_CPUS {
            return Err(LendingCapError::CpusOutOfBounds);
        }
        if self.memory_mib < MIN_LENDING_MEMORY_MIB {
            return Err(LendingCapError::MemoryTooSmall);
        }
        if self.max_jobs == 0 {
            return Err(LendingCapError::ZeroJobs);
        }
        if self.max_jobs > self.cpus {
            return Err(LendingCapError::JobsExceedCpus);
        }
        Ok(())
    }

    /// Compute systemd `CPUQuota` percentage (`cpus * 100`) without overflow.
    pub const fn systemd_cpu_quota_percent(self) -> Option<u32> {
        (self.cpus as u32).checked_mul(100)
    }
}

/// Zero-trust admission posture for remote P2P builder outputs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BuilderAdmissionMode {
    /// Require at least `min_distinct_builders` (>= 2) distinct-owner builders agreeing bit-for-bit.
    QuorumVerified { min_distinct_builders: u8 },
    /// Only admit outputs from explicitly allowlisted fleet keys.
    TrustedFleetOnly,
    /// Require local/microVM clean-sandbox replay digest equality.
    ReplayVerified,
}

/// Verdict of comparing two builder attestations for the same derivation hash.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum QuorumCheckVerdict {
    VerifiedBitForBit {
        output_digest: [u8; 32],
    },
    EquivocationDetected {
        builder_a: String,
        builder_b: String,
    },
    SameBuilderRejected,
    QuarantinedBuilderRejected {
        builder: String,
    },
}

/// Fail-closed equivocation tracker shared by Kiln's fleet scheduler.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EquivocationQuarantine {
    quarantined_builders: BTreeSet<String>,
}

impl EquivocationQuarantine {
    pub const fn new() -> Self {
        Self {
            quarantined_builders: BTreeSet::new(),
        }
    }

    pub fn is_quarantined(&self, builder_id: &str) -> bool {
        self.quarantined_builders.contains(builder_id)
    }

    pub fn quarantined_builders(&self) -> &BTreeSet<String> {
        &self.quarantined_builders
    }

    /// Compare two independent builders' output digests for the same derivation; any bit-for-bit
    /// disagreement immediately quarantines both conflicting builders until operator review.
    pub fn verify_pair(
        &mut self,
        builder_a: &str,
        digest_a: [u8; 32],
        builder_b: &str,
        digest_b: [u8; 32],
    ) -> QuorumCheckVerdict {
        if self.quarantined_builders.contains(builder_a) {
            return QuorumCheckVerdict::QuarantinedBuilderRejected {
                builder: builder_a.to_string(),
            };
        }
        if self.quarantined_builders.contains(builder_b) {
            return QuorumCheckVerdict::QuarantinedBuilderRejected {
                builder: builder_b.to_string(),
            };
        }
        if builder_a == builder_b {
            return QuorumCheckVerdict::SameBuilderRejected;
        }
        if digest_a == digest_b {
            QuorumCheckVerdict::VerifiedBitForBit {
                output_digest: digest_a,
            }
        } else {
            self.quarantined_builders.insert(builder_a.to_string());
            self.quarantined_builders.insert(builder_b.to_string());
            QuorumCheckVerdict::EquivocationDetected {
                builder_a: builder_a.to_string(),
                builder_b: builder_b.to_string(),
            }
        }
    }
}

/// Pure `#![no_std]` fixed-point milli-credit ledger for P2P builder pool fairness.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PoolCreditLedger {
    balances_milli: BTreeMap<String, i64>,
}

impl PoolCreditLedger {
    pub const fn new() -> Self {
        Self {
            balances_milli: BTreeMap::new(),
        }
    }

    pub fn balance(&self, member: &str) -> i64 {
        self.balances_milli.get(member).copied().unwrap_or(0)
    }

    /// Transfer speed-normalized credit from requester to worker owner (`cpu_secs * speed_milli`).
    pub fn record_completed_build(
        &mut self,
        requester: &str,
        worker_owner: &str,
        cpu_secs: u64,
        speed_milli: u64,
    ) {
        if requester == worker_owner {
            return;
        }
        let delta_u128 = u128::from(cpu_secs).saturating_mul(u128::from(speed_milli));
        let delta_i64 = i64::try_from(delta_u128).unwrap_or(i64::MAX);
        let owner_entry = self
            .balances_milli
            .entry(worker_owner.to_string())
            .or_insert(0);
        *owner_entry = owner_entry.saturating_add(delta_i64);

        let req_entry = self
            .balances_milli
            .entry(requester.to_string())
            .or_insert(0);
        *req_entry = req_entry.saturating_sub(delta_i64);
    }

    /// Accrue `0.1x` readiness credit on physical cores only (never hyperthreads).
    pub fn record_idle_readiness(
        &mut self,
        worker_owner: &str,
        physical_cores: u16,
        idle_secs: u64,
        speed_milli: u64,
    ) {
        let num = u128::from(physical_cores)
            .saturating_mul(u128::from(idle_secs))
            .saturating_mul(u128::from(speed_milli));
        let earned_u128 = num.checked_div(10).unwrap_or(0);
        let earned = i64::try_from(earned_u128).unwrap_or(i64::MAX);
        let entry = self
            .balances_milli
            .entry(worker_owner.to_string())
            .or_insert(0);
        *entry = entry.saturating_add(earned);
    }

    /// Apply symmetric weekly half-life decay to all member balances (credit and debt alike).
    pub fn decay_all(&mut self, elapsed_secs: u64) {
        if elapsed_secs == 0 {
            return;
        }
        let full_weeks = elapsed_secs.checked_div(POOL_CREDIT_HALF_LIFE_SECS).unwrap_or(0);
        for balance in self.balances_milli.values_mut() {
            if full_weeks >= 63 {
                *balance = 0;
                continue;
            }
            let shift = u32::try_from(full_weeks).unwrap_or(63);
            let abs_val = balance.unsigned_abs();
            let shifted = abs_val.checked_shr(shift).unwrap_or(0);
            let signed = i64::try_from(shifted).unwrap_or(i64::MAX);
            *balance = if *balance < 0 {
                signed.saturating_neg()
            } else {
                signed
            };
        }
    }

    /// Order member requests `(member_id, turn)` by highest credit first, tie-breaking by FIFO
    /// arrival `turn` — never refusing or starving members in debt.
    pub fn rank_requests(&self, requests: &[(String, u64)]) -> Vec<usize> {
        let mut keyed: Vec<(usize, i64, u64)> = requests
            .iter()
            .enumerate()
            .map(|(idx, (member, turn))| (idx, self.balance(member), *turn))
            .collect();
        keyed.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.2.cmp(&b.2)));
        keyed.into_iter().map(|(idx, _, _)| idx).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn lending_caps_validate_fail_closed_and_compute_cpu_quota() {
        let valid = LendingCapSpec {
            cpus: 8,
            memory_mib: 16_384,
            max_jobs: 2,
        };
        assert_eq!(valid.validate(), Ok(()));
        assert_eq!(valid.systemd_cpu_quota_percent(), Some(800));

        assert_eq!(
            LendingCapSpec {
                cpus: 0,
                memory_mib: 8_192,
                max_jobs: 1
            }
            .validate(),
            Err(LendingCapError::ZeroCpus)
        );
        assert_eq!(
            LendingCapSpec {
                cpus: 4,
                memory_mib: 256,
                max_jobs: 1
            }
            .validate(),
            Err(LendingCapError::MemoryTooSmall)
        );
        assert_eq!(
            LendingCapSpec {
                cpus: 4,
                memory_mib: 4_096,
                max_jobs: 8
            }
            .validate(),
            Err(LendingCapError::JobsExceedCpus)
        );
    }

    #[test]
    fn equivocation_quarantine_verifies_match_and_blocks_conflicting_builders() {
        let mut q = EquivocationQuarantine::new();
        let good = [0x42u8; 32];
        let bad = [0x99u8; 32];

        assert_eq!(
            q.verify_pair("aspen3", good, "aspen3", good),
            QuorumCheckVerdict::SameBuilderRejected
        );
        assert_eq!(
            q.verify_pair("aspen3", good, "leviathan", good),
            QuorumCheckVerdict::VerifiedBitForBit {
                output_digest: good
            }
        );
        assert_eq!(
            q.verify_pair("aspen3", good, "rogue-peer", bad),
            QuorumCheckVerdict::EquivocationDetected {
                builder_a: "aspen3".to_string(),
                builder_b: "rogue-peer".to_string(),
            }
        );
        assert!(q.is_quarantined("rogue-peer"));
        assert_eq!(
            q.verify_pair("leviathan", good, "rogue-peer", good),
            QuorumCheckVerdict::QuarantinedBuilderRejected {
                builder: "rogue-peer".to_string()
            }
        );
    }

    #[test]
    fn credit_ledger_transfers_decays_and_ranks_without_starvation() {
        let mut ledger = PoolCreditLedger::new();
        ledger.record_completed_build("alice", "bob", 10, 2_000);
        assert_eq!(ledger.balance("bob"), 20_000);
        assert_eq!(ledger.balance("alice"), -20_000);

        ledger.record_idle_readiness("carol", 16, 10, 1_000);
        assert_eq!(ledger.balance("carol"), 16_000);

        let reqs = vec![
            ("alice".to_string(), 1),
            ("carol".to_string(), 2),
            ("bob".to_string(), 3),
        ];
        // Bob (+20k) -> Carol (+16k) -> Alice (-20k, still ranked & never dropped).
        assert_eq!(ledger.rank_requests(&reqs), vec![2, 1, 0]);

        ledger.decay_all(POOL_CREDIT_HALF_LIFE_SECS);
        assert_eq!(ledger.balance("bob"), 10_000);
        assert_eq!(ledger.balance("alice"), -10_000);
        assert_eq!(ledger.balance("carol"), 8_000);
    }
}
