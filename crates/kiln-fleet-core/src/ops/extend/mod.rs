//! Pure claim and pane-lease renewal scheduling and urgency classification (`#![no_std]` + `alloc`).

#[cfg(test)]
mod tests;

use alloc::string::ToString;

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
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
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
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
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

    #[must_use]
    pub const fn should_renew(&self, now_ms: u64) -> bool {
        !self.stopped && !self.is_expired(now_ms) && now_ms >= self.next_renew_ms
    }

    #[must_use]
    pub const fn is_expired(&self, now_ms: u64) -> bool {
        now_ms >= self.expires_ms
    }

    #[must_use]
    pub const fn remaining_ms(&self, now_ms: u64) -> u64 {
        self.expires_ms.saturating_sub(now_ms)
    }

    #[must_use]
    pub const fn time_until_next_renew_ms(&self, now_ms: u64) -> u64 {
        self.next_renew_ms.saturating_sub(now_ms)
    }

    #[must_use]
    pub const fn urgency(&self, now_ms: u64) -> LeaseUrgency {
        classify_lease_urgency(self.expires_ms, now_ms)
    }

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

    pub fn record_renewed(
        &mut self,
        renew_started_ms: u64,
        renew_finished_ms: u64,
        new_fence: u64,
        new_expires_ms: u64,
    ) {
        if self.stopped {
            return;
        }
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

    pub fn record_fatal_conflict(&mut self) -> RenewalAction {
        self.stopped = true;
        RenewalAction::Stopped
    }
}

/// Decide whether a live pane floor-control lease should be renewed at `now_ms`.
#[must_use]
pub const fn should_renew_pane_lease(expires_ms: Option<u64>, lease_ms: u64, now_ms: u64) -> bool {
    match expires_ms {
        Some(exp) => {
            exp > now_ms && exp.saturating_sub(now_ms) <= recommended_renew_after_ms(lease_ms)
        }
        None => false,
    }
}

/// Select all live, non-expired claims belonging to `(host, session)` (and optional `tool`)
/// at `now_ms`, returning `(identity_hex, fence)` pairs deterministically sorted by identity.
#[must_use]
pub fn session_claims_to_renew(
    claims: &[crate::claims::FleetClaim],
    host: &str,
    session: &str,
    tool: Option<&str>,
    now_ms: u64,
) -> alloc::vec::Vec<(alloc::string::String, u64)> {
    if host.is_empty() || session.is_empty() {
        return alloc::vec::Vec::new();
    }
    if let Some(expected_tool) = tool
        && expected_tool.is_empty()
    {
        return alloc::vec::Vec::new();
    }
    let mut selected: alloc::vec::Vec<(alloc::string::String, u64)> = claims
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
