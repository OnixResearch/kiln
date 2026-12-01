//! Pure claim and pane-lease renewal scheduling and urgency classification (`#![no_std]` + `alloc`).
//!
//! Centralizes the `<= 1/3` lease renewal math, transient-error retry policy,
//! fatal-conflict stop semantics, lease urgency thresholds, and session-scoped
//! claim selection so CLI loops, supervised holders, cockpit UIs, and server
//! shells share one deterministic pure core.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use serde::{Deserialize, Serialize};

use crate::claims::FleetClaim;

/// Divisor of the lease duration used to schedule proactive renewal (`<= 1/3` lease).
pub const RENEW_DIVISOR: u64 = 3;
/// Default retry delay (10 seconds) when the coordinator is transiently unreachable.
pub const UNREACHABLE_RETRY_MS: u64 = 10_000;
/// Recommended lower bound (1 second) for wall-clock renewal polling timers.
pub const MIN_RENEW_INTERVAL_MS: u64 = 1_000;
/// Remaining TTL threshold (15 minutes) at or below which a live lease is [`LeaseUrgency::ExpiringSoon`].
pub const EXPIRING_SOON_MS: u64 = 900_000;
/// Remaining TTL threshold (3 minutes) at or below which a live lease is [`LeaseUrgency::Critical`].
pub const CRITICAL_TTL_MS: u64 = 180_000;

const fn min_u64(a: u64, b: u64) -> u64 {
    if a <= b { a } else { b }
}

const fn max_u64(a: u64, b: u64) -> u64 {
    if a >= b { a } else { b }
}

/// Urgency tier of a leased claim or pane-control lock relative to `now_ms`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeaseUrgency {
    Healthy,
    ExpiringSoon,
    Critical,
    Expired,
}

/// Classify a lease's urgency at `now_ms` given its expiry timestamp `expires_ms`.
#[must_use]
pub const fn classify_lease_urgency(expires_ms: u64, now_ms: u64) -> LeaseUrgency {
    if now_ms >= expires_ms {
        return LeaseUrgency::Expired;
    }
    let remaining_ms = expires_ms.saturating_sub(now_ms);
    if remaining_ms <= CRITICAL_TTL_MS {
        LeaseUrgency::Critical
    } else if remaining_ms <= EXPIRING_SOON_MS {
        LeaseUrgency::ExpiringSoon
    } else {
        LeaseUrgency::Healthy
    }
}

/// Recommended proactive renewal interval for a lease of `lease_ms` (`<= 1/3`, at least `1` ms).
#[must_use]
pub const fn recommended_renew_after_ms(lease_ms: u64) -> u64 {
    max_u64(lease_ms / RENEW_DIVISOR, 1)
}

const fn compute_next_renew_ms(
    started_ms: u64,
    finished_ms: u64,
    lease_ms: u64,
    expires_ms: u64,
) -> u64 {
    let renew_interval = recommended_renew_after_ms(lease_ms);
    let from_finished = finished_ms.saturating_add(renew_interval);
    let from_started = started_ms.saturating_add(lease_ms.saturating_sub(renew_interval));
    min_u64(min_u64(from_finished, from_started), expires_ms)
}

/// Next control action returned by [`RenewalSchedule`] transitions.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RenewalAction {
    WaitUntilMs(u64),
    RetryAfterMs(u64),
    Expired,
    Stopped,
}

/// Pure deterministic renewal state machine for one fenced leased claim.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RenewalSchedule {
    pub lease_ms: u64,
    pub expires_ms: u64,
    pub next_renew_ms: u64,
    pub fence: u64,
    pub initial_fence: u64,
    pub consecutive_errors: u32,
    pub stopped: bool,
}

impl RenewalSchedule {
    /// Construct a fresh renewal schedule right after acquiring a claim.
    ///
    /// Computes `renew_interval = (lease_ms / RENEW_DIVISOR).max(1)` and schedules
    /// `next_renew_ms = min(acquire_finished_ms + renew_interval, acquire_started_ms + (lease_ms - renew_interval), expires_ms)`,
    /// matching `kiln-fleet hold`.
    #[must_use]
    pub const fn new(
        acquire_started_ms: u64,
        acquire_finished_ms: u64,
        lease_ms: u64,
        expires_ms: u64,
        fence: u64,
    ) -> Self {
        let next_renew_ms = compute_next_renew_ms(
            acquire_started_ms,
            acquire_finished_ms,
            lease_ms,
            expires_ms,
        );
        Self {
            lease_ms,
            expires_ms,
            next_renew_ms,
            fence,
            initial_fence: fence,
            consecutive_errors: 0,
            stopped: false,
        }
    }

    /// Whether a renewal attempt is due at `now_ms`.
    #[must_use]
    pub const fn should_renew(&self, now_ms: u64) -> bool {
        !self.stopped && now_ms >= self.next_renew_ms
    }

    /// Whether the tracked lease has reached or passed `expires_ms`.
    #[must_use]
    pub const fn is_expired(&self, now_ms: u64) -> bool {
        now_ms >= self.expires_ms
    }

    /// Milliseconds remaining until `expires_ms` (`0` once expired).
    #[must_use]
    pub const fn remaining_ms(&self, now_ms: u64) -> u64 {
        self.expires_ms.saturating_sub(now_ms)
    }

    /// Milliseconds remaining until `next_renew_ms` (`0` once due).
    #[must_use]
    pub const fn time_until_next_renew_ms(&self, now_ms: u64) -> u64 {
        self.next_renew_ms.saturating_sub(now_ms)
    }

    /// Current [`LeaseUrgency`] tier at `now_ms`.
    #[must_use]
    pub const fn urgency(&self, now_ms: u64) -> LeaseUrgency {
        classify_lease_urgency(self.expires_ms, now_ms)
    }

    /// Current control action at `now_ms` without mutating state.
    #[must_use]
    pub const fn next_action(&self, now_ms: u64) -> RenewalAction {
        if self.is_expired(now_ms) {
            RenewalAction::Expired
        } else if self.stopped {
            RenewalAction::Stopped
        } else {
            RenewalAction::WaitUntilMs(self.next_renew_ms)
        }
    }

    /// Record a successful renewal, advancing `fence`, `expires_ms`, and `next_renew_ms`
    /// while clearing `consecutive_errors` and preserving `initial_fence`.
    pub fn record_renewed(
        &mut self,
        renew_started_ms: u64,
        renew_finished_ms: u64,
        new_fence: u64,
        new_expires_ms: u64,
    ) {
        self.fence = new_fence;
        self.expires_ms = new_expires_ms;
        self.consecutive_errors = 0;
        self.next_renew_ms = compute_next_renew_ms(
            renew_started_ms,
            renew_finished_ms,
            self.lease_ms,
            new_expires_ms,
        );
    }

    /// Record a transient transport or `5xx` renewal failure at `now_ms`.
    ///
    /// Increments `consecutive_errors`. If the lease has expired (`now_ms >= expires_ms`),
    /// marks the schedule stopped and returns [`RenewalAction::Expired`]. Otherwise
    /// schedules a retry at `now_ms + min(UNREACHABLE_RETRY_MS, renew_interval, remaining)`
    /// and returns [`RenewalAction::RetryAfterMs`].
    pub fn record_transient_error(&mut self, now_ms: u64) -> RenewalAction {
        if self.stopped {
            return if self.is_expired(now_ms) {
                RenewalAction::Expired
            } else {
                RenewalAction::Stopped
            };
        }
        self.consecutive_errors = self.consecutive_errors.saturating_add(1);
        if now_ms >= self.expires_ms {
            self.stopped = true;
            return RenewalAction::Expired;
        }
        let renew_interval = recommended_renew_after_ms(self.lease_ms);
        let retry_cap = min_u64(UNREACHABLE_RETRY_MS, renew_interval);
        let remaining = self.expires_ms.saturating_sub(now_ms);
        let delay = min_u64(retry_cap, remaining);
        self.next_renew_ms = now_ms.saturating_add(delay);
        RenewalAction::RetryAfterMs(delay)
    }

    /// Record a fatal `4xx` / `409` conflict (claim lost, stale fence, or expired on server),
    /// permanently stopping the schedule.
    pub fn record_fatal_conflict(&mut self) -> RenewalAction {
        self.stopped = true;
        RenewalAction::Stopped
    }
}

/// Decide whether a live pane floor-control lease should be renewed at `now_ms`.
///
/// Returns `true` strictly when `expires_ms` is `Some(exp)`, the lease is still live
/// (`exp > now_ms`), and remaining TTL is at or below `(lease_ms / RENEW_DIVISOR).max(1)`.
#[must_use]
pub const fn should_renew_pane_lease(expires_ms: Option<u64>, lease_ms: u64, now_ms: u64) -> bool {
    match expires_ms {
        Some(exp) if exp > now_ms => {
            exp.saturating_sub(now_ms) <= recommended_renew_after_ms(lease_ms)
        }
        _ => false,
    }
}

/// Select all live, non-expired claims belonging to `(host, session)` (and optional `tool`)
/// at `now_ms`, returning `(identity_hex, fence)` pairs deterministically sorted by identity.
#[must_use]
pub fn session_claims_to_renew(
    claims: &[FleetClaim],
    host: &str,
    session: &str,
    tool: Option<&str>,
    now_ms: u64,
) -> Vec<(String, u64)> {
    if host.is_empty() || session.is_empty() {
        return Vec::new();
    }
    if let Some(expected_tool) = tool
        && expected_tool.is_empty()
    {
        return Vec::new();
    }
    let mut selected: Vec<(String, u64)> = claims
        .iter()
        .filter(|claim| {
            claim.is_live(now_ms)
                && claim.holder.host == host
                && claim.holder.session == session
                && tool.is_none_or(|expected| claim.holder.tool == expected)
        })
        .map(|claim| (claim.identity.as_str().to_string(), claim.fence))
        .collect();
    selected.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));
    selected
}

const _: () = {
    assert!(RENEW_DIVISOR == 3);
    assert!(UNREACHABLE_RETRY_MS == 10_000);
    assert!(MIN_RENEW_INTERVAL_MS == 1_000);
    assert!(EXPIRING_SOON_MS == 900_000);
    assert!(CRITICAL_TTL_MS == 180_000);
    assert!(CRITICAL_TTL_MS > 0);
    assert!(CRITICAL_TTL_MS < EXPIRING_SOON_MS);
    assert!(MIN_RENEW_INTERVAL_MS > 0);
    assert!(UNREACHABLE_RETRY_MS >= MIN_RENEW_INTERVAL_MS);
    assert!(recommended_renew_after_ms(0) == 1);
    assert!(recommended_renew_after_ms(RENEW_DIVISOR) == 1);
    assert!(recommended_renew_after_ms(EXPIRING_SOON_MS) == 300_000);
};

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;
    use crate::claims::{ClaimState, FleetAgent, MirrorStatus};
    use crate::scope::{FleetScope, FleetTarget, ScopePath};
    use crate::types::ContentId;

    fn sample_claim(
        hex_fill: char,
        tool: &str,
        host: &str,
        session: &str,
        fence: u64,
        expires_ms: u64,
        state: ClaimState,
    ) -> FleetClaim {
        let hex: String = core::iter::repeat_n(hex_fill, 64).collect();
        let identity = match ContentId::from_blake3_hex(hex) {
            Ok(id) => id,
            Err(_) => {
                // Unreachable for valid hex characters in tests; avoid panic/unwrap lint denies.
                return sample_claim('0', tool, host, session, fence, expires_ms, state);
            }
        };
        let scope = FleetScope {
            target: FleetTarget::Repository("onixresearch/kiln".to_string()),
            path: ScopePath::Path("crates/kiln-fleet-core".to_string()),
        };
        FleetClaim {
            identity,
            scope,
            holder: FleetAgent {
                tool: tool.to_string(),
                host: host.to_string(),
                session: session.to_string(),
            },
            purpose: "renewal test".to_string(),
            fence,
            initial_fence: Some(fence),
            granted_ms: 1_000,
            expires_ms,
            state,
            attempt: None,
            claim_mirror: MirrorStatus::Pending,
            release_mirror: MirrorStatus::Pending,
        }
    }

    #[test]
    fn classify_lease_urgency_covers_all_thresholds_and_ordering() {
        let now = 1_000_000;
        assert_eq!(classify_lease_urgency(now - 1, now), LeaseUrgency::Expired);
        assert_eq!(classify_lease_urgency(now, now), LeaseUrgency::Expired);
        assert_eq!(classify_lease_urgency(now + 1, now), LeaseUrgency::Critical);
        assert_eq!(
            classify_lease_urgency(now + CRITICAL_TTL_MS, now),
            LeaseUrgency::Critical
        );
        assert_eq!(
            classify_lease_urgency(now + CRITICAL_TTL_MS + 1, now),
            LeaseUrgency::ExpiringSoon
        );
        assert_eq!(
            classify_lease_urgency(now + EXPIRING_SOON_MS, now),
            LeaseUrgency::ExpiringSoon
        );
        assert_eq!(
            classify_lease_urgency(now + EXPIRING_SOON_MS + 1, now),
            LeaseUrgency::Healthy
        );
        assert!(LeaseUrgency::Healthy < LeaseUrgency::ExpiringSoon);
        assert!(LeaseUrgency::ExpiringSoon < LeaseUrgency::Critical);
        assert!(LeaseUrgency::Critical < LeaseUrgency::Expired);

        // Serde snake_case roundtrip.
        for (variant, expected_json) in [
            (LeaseUrgency::Healthy, "\"healthy\""),
            (LeaseUrgency::ExpiringSoon, "\"expiring_soon\""),
            (LeaseUrgency::Critical, "\"critical\""),
            (LeaseUrgency::Expired, "\"expired\""),
        ] {
            let encoded = serde_json::to_string(&variant).unwrap_or_default();
            assert_eq!(encoded, expected_json);
            assert_eq!(
                serde_json::from_str::<LeaseUrgency>(&encoded).ok(),
                Some(variant)
            );
        }
    }

    #[test]
    fn recommended_renew_after_ms_enforces_floor_and_third_ratio() {
        assert_eq!(recommended_renew_after_ms(0), 1);
        assert_eq!(recommended_renew_after_ms(1), 1);
        assert_eq!(recommended_renew_after_ms(2), 1);
        assert_eq!(recommended_renew_after_ms(3), 1);
        assert_eq!(recommended_renew_after_ms(30 * 60 * 1_000), 600_000);
        assert_eq!(recommended_renew_after_ms(60 * 60 * 1_000), 1_200_000);
    }

    #[test]
    fn renewal_schedule_tracks_initial_fence_renewals_and_slow_requests() {
        let lease_ms = 900_000; // 15m -> interval 300_000 (5m)
        let mut sched = RenewalSchedule::new(10_000, 10_050, lease_ms, 910_000, 42);
        assert_eq!(sched.fence, 42);
        assert_eq!(sched.initial_fence, 42);
        assert_eq!(sched.next_renew_ms, 310_050);
        assert!(!sched.should_renew(310_049));
        assert!(sched.should_renew(310_050));
        assert!(!sched.is_expired(909_999));
        assert!(sched.is_expired(910_000));
        assert_eq!(sched.remaining_ms(10_000), 900_000);
        assert_eq!(sched.remaining_ms(950_000), 0);
        assert_eq!(sched.time_until_next_renew_ms(10_050), 300_000);
        assert_eq!(sched.time_until_next_renew_ms(400_000), 0);
        assert_eq!(sched.urgency(10_000), LeaseUrgency::ExpiringSoon);
        assert_eq!(sched.urgency(730_000), LeaseUrgency::Critical);
        assert_eq!(sched.urgency(910_000), LeaseUrgency::Expired);
        assert_eq!(
            sched.next_action(20_000),
            RenewalAction::WaitUntilMs(310_050)
        );

        // Simulate a transient failure followed by a successful renewal.
        assert_eq!(
            sched.record_transient_error(310_050),
            RenewalAction::RetryAfterMs(UNREACHABLE_RETRY_MS)
        );
        assert_eq!(sched.consecutive_errors, 1);
        assert_eq!(sched.next_renew_ms, 320_050);

        sched.record_renewed(320_050, 320_100, 43, 1_220_050);
        assert_eq!(sched.fence, 43);
        assert_eq!(sched.initial_fence, 42);
        assert_eq!(sched.consecutive_errors, 0);
        assert_eq!(sched.expires_ms, 1_220_050);
        assert_eq!(sched.next_renew_ms, 620_100);

        // Slow request taking > 1/3 lease is clamped to started + 2/3 lease.
        let slow = RenewalSchedule::new(10_000, 510_000, lease_ms, 910_000, 7);
        assert_eq!(slow.next_renew_ms, 610_000);

        // Server-clamped shorter expiry never schedules past expires_ms.
        let clamped = RenewalSchedule::new(10_000, 10_050, 7_200_000, 1_810_000, 9);
        assert_eq!(clamped.next_renew_ms, 1_810_000);
    }

    #[test]
    fn renewal_schedule_transient_error_short_lease_and_expiry_and_conflict() {
        // Short lease caps retry delay to renew_interval.
        let mut short = RenewalSchedule::new(1_000, 1_000, 12_000, 13_000, 5);
        assert_eq!(short.next_renew_ms, 5_000);
        assert_eq!(
            short.record_transient_error(5_000),
            RenewalAction::RetryAfterMs(4_000)
        );
        assert_eq!(short.next_renew_ms, 9_000);
        assert_eq!(short.consecutive_errors, 1);

        // Near expiry clamps delay to remaining time.
        assert_eq!(
            short.record_transient_error(11_500),
            RenewalAction::RetryAfterMs(1_500)
        );
        assert_eq!(short.next_renew_ms, 13_000);
        assert_eq!(short.consecutive_errors, 2);

        // At expiry transitions permanently to Expired + stopped.
        assert_eq!(short.record_transient_error(13_000), RenewalAction::Expired);
        assert!(short.stopped);
        assert!(!short.should_renew(13_000));
        assert_eq!(short.next_action(13_000), RenewalAction::Expired);
        assert_eq!(short.record_transient_error(14_000), RenewalAction::Expired);

        // Fatal conflict stops immediately even while unexpired.
        let mut live = RenewalSchedule::new(1_000, 1_000, 900_000, 901_000, 11);
        assert_eq!(live.record_fatal_conflict(), RenewalAction::Stopped);
        assert!(live.stopped);
        assert!(!live.should_renew(500_000));
        assert_eq!(live.next_action(500_000), RenewalAction::Stopped);
        assert_eq!(live.record_transient_error(500_000), RenewalAction::Stopped);
    }

    #[test]
    fn should_renew_pane_lease_handles_none_expired_and_threshold() {
        let lease_ms = 90_000; // threshold = 30_000
        assert!(!should_renew_pane_lease(None, lease_ms, 50_000));
        assert!(!should_renew_pane_lease(Some(50_000), lease_ms, 50_000));
        assert!(!should_renew_pane_lease(Some(49_999), lease_ms, 50_000));
        assert!(!should_renew_pane_lease(Some(80_001), lease_ms, 50_000));
        assert!(should_renew_pane_lease(Some(80_000), lease_ms, 50_000));
        assert!(should_renew_pane_lease(Some(50_001), lease_ms, 50_000));

        // Zero lease falls back to 1ms floor.
        assert!(should_renew_pane_lease(Some(101), 0, 100));
        assert!(!should_renew_pane_lease(Some(102), 0, 100));
    }

    #[test]
    fn session_claims_to_renew_filters_live_matches_and_sorts_deterministically() {
        let now = 10_000;
        let claims = vec![
            // Matching live claim (higher hex id -> must sort second)
            sample_claim(
                'b',
                "codex",
                "aspen3",
                "sess-1",
                12,
                20_000,
                ClaimState::Open,
            ),
            // Matching live claim (lower hex id -> must sort first)
            sample_claim(
                'a',
                "codex",
                "aspen3",
                "sess-1",
                9,
                15_000,
                ClaimState::Open,
            ),
            // Same host+session, different tool
            sample_claim('c', "omp", "aspen3", "sess-1", 15, 25_000, ClaimState::Open),
            // Expired at exact boundary (expires_ms == now)
            sample_claim('d', "codex", "aspen3", "sess-1", 16, now, ClaimState::Open),
            // Released claim
            sample_claim(
                'e',
                "codex",
                "aspen3",
                "sess-1",
                17,
                30_000,
                ClaimState::Released {
                    at_ms: 9_000,
                    note: "done".to_string(),
                },
            ),
            // Expired state
            sample_claim(
                'f',
                "codex",
                "aspen3",
                "sess-1",
                18,
                30_000,
                ClaimState::Expired { at_ms: 9_500 },
            ),
            // Different host
            sample_claim(
                '1',
                "codex",
                "britton-desktop",
                "sess-1",
                19,
                30_000,
                ClaimState::Open,
            ),
            // Different session
            sample_claim(
                '2',
                "codex",
                "aspen3",
                "sess-2",
                20,
                30_000,
                ClaimState::Open,
            ),
        ];

        let id_a: String = core::iter::repeat_n('a', 64).collect();
        let id_b: String = core::iter::repeat_n('b', 64).collect();
        let id_c: String = core::iter::repeat_n('c', 64).collect();

        // Filter with tool = Some("codex")
        assert_eq!(
            session_claims_to_renew(&claims, "aspen3", "sess-1", Some("codex"), now),
            vec![(id_a.clone(), 9), (id_b.clone(), 12)]
        );

        // Filter with tool = None includes both codex and omp for (aspen3, sess-1)
        assert_eq!(
            session_claims_to_renew(&claims, "aspen3", "sess-1", None, now),
            vec![(id_a, 9), (id_b, 12), (id_c, 15)]
        );

        // Negative cases: empty host, empty session, empty tool, unknown session
        assert!(session_claims_to_renew(&claims, "", "sess-1", None, now).is_empty());
        assert!(session_claims_to_renew(&claims, "aspen3", "", None, now).is_empty());
        assert!(session_claims_to_renew(&claims, "aspen3", "sess-1", Some(""), now).is_empty());
        assert!(session_claims_to_renew(&claims, "aspen3", "missing", None, now).is_empty());
    }
}
