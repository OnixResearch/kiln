//! Prometheus text exposition metrics endpoint.

use std::fmt::Write;

const CLAIM_EXPIRY_HORIZON_MINUTES: u64 = 15;

struct MetricsCounts {
    version: u64,
    claims: usize,
    claims_whole_open: u64,
    claim_waiters: u64,
    expiring: usize,
    ready: u32,
    blocked: usize,
    attempts: usize,
    decisions: usize,
    open_decisions: usize,
    max_observation_age_ms: u64,
    stale_sessions: usize,
}

impl crate::gateway::core::Service {
    pub(in crate::gateway) fn metrics(&self, now_ms: u64) -> crate::gateway::core::Handled {
        let mut pool = self.open("GET /v1/metrics")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let counts = self.collect_metrics_counts(implementer, now_ms)?;
        let text = format_metrics_text(&counts).map_err(|error| {
            crate::gateway::core::err_reply(
                500,
                "fleet_metrics_format",
                format!("failed to format metrics: {error}"),
            )
        })?;
        Ok(crate::http::Response::text(200, text))
    }

    fn collect_metrics_counts(
        &self,
        implementer: &mut kiln_implementer::Implementer,
        now_ms: u64,
    ) -> Result<MetricsCounts, crate::gateway::core::ReplyErr> {
        let state = implementer
            .fleet_state()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let version = implementer
            .fleet_version()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let ledger = implementer
            .work()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let ready = implementer
            .fleet_ready_work(now_ms)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let attempts = implementer
            .fleet_attempt_views(now_ms)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?
            .len();
        let claims = state.claims.live(now_ms).count();
        let claims_whole_open = state.claims.whole_open_count(now_ms);
        let claim_waiters = state.claims.waiter_count();
        let horizon = now_ms
            .saturating_add(CLAIM_EXPIRY_HORIZON_MINUTES * crate::gateway::core::MS_PER_MINUTE);
        let expiring = state
            .claims
            .live(now_ms)
            .filter(|claim| claim.expires_ms <= horizon)
            .count();
        let blocked = count_blocked_work(&ledger);
        let decisions = state.decisions.decisions.values().count();
        let open_decisions = state
            .decisions
            .decisions
            .values()
            .filter(|decision| decision.is_open())
            .count();
        let policy = self.config.policy.fleet();
        let max_observation_age_ms = state
            .sessions
            .sessions
            .values()
            .filter(|session| session.state.requires_observation())
            .map(|session| session.observation_age_ms(now_ms))
            .max()
            .unwrap_or(0);
        let stale_sessions = state
            .sessions
            .sessions
            .values()
            .filter(|session| session.is_observation_stale(now_ms, &policy))
            .count();
        Ok(MetricsCounts {
            version,
            claims,
            claims_whole_open,
            claim_waiters,
            expiring,
            ready,
            blocked,
            attempts,
            decisions,
            open_decisions,
            max_observation_age_ms,
            stale_sessions,
        })
    }
}

fn count_blocked_work(ledger: &kiln_impl_core::WorkLedger) -> usize {
    ledger
        .current()
        .filter_map(|work| {
            let key = work.canonical_key().ok()?;
            matches!(
                ledger.eligibility_of(&key)?,
                kiln_impl_core::Eligibility::Blocked { .. }
            )
            .then_some(())
        })
        .count()
}

fn format_metrics_text(counts: &MetricsCounts) -> Result<String, std::fmt::Error> {
    let mut text = String::new();
    writeln!(
        text,
        "# HELP kiln_fleet_state_version Monotonic persisted fleet state version.\n# TYPE kiln_fleet_state_version gauge\nkiln_fleet_state_version {}",
        counts.version
    )?;
    writeln!(
        text,
        "# HELP kiln_fleet_claims Live claims.\n# TYPE kiln_fleet_claims gauge\nkiln_fleet_claims {}",
        counts.claims
    )?;
    writeln!(
        text,
        "# HELP kiln_fleet_claims_whole_open Live whole-repository (.) claims currently open.\n# TYPE kiln_fleet_claims_whole_open gauge\nkiln_fleet_claims_whole_open {}",
        counts.claims_whole_open
    )?;
    writeln!(
        text,
        "# HELP kiln_fleet_claim_waiters Queued waiters waiting on live claims.\n# TYPE kiln_fleet_claim_waiters gauge\nkiln_fleet_claim_waiters {}",
        counts.claim_waiters
    )?;
    writeln!(
        text,
        "# HELP kiln_fleet_claims_expiring_15m Live claims expiring within 15 minutes.\n# TYPE kiln_fleet_claims_expiring_15m gauge\nkiln_fleet_claims_expiring_15m {}",
        counts.expiring
    )?;
    writeln!(
        text,
        "# HELP kiln_fleet_ready_work Canonical work currently eligible for a new attempt.\n# TYPE kiln_fleet_ready_work gauge\nkiln_fleet_ready_work {}",
        counts.ready
    )?;
    writeln!(
        text,
        "# HELP kiln_fleet_blocked_work Canonical work with a recorded eligibility reason.\n# TYPE kiln_fleet_blocked_work gauge\nkiln_fleet_blocked_work {}",
        counts.blocked
    )?;
    writeln!(
        text,
        "# HELP kiln_fleet_attempts Current attempt views.\n# TYPE kiln_fleet_attempts gauge\nkiln_fleet_attempts {}",
        counts.attempts
    )?;
    writeln!(
        text,
        "# HELP kiln_fleet_decisions Decisions retained by the coordinator.\n# TYPE kiln_fleet_decisions gauge\nkiln_fleet_decisions {}",
        counts.decisions
    )?;
    writeln!(
        text,
        "# HELP kiln_fleet_decisions_open Decisions neither answered nor closed.\n# TYPE kiln_fleet_decisions_open gauge\nkiln_fleet_decisions_open {}",
        counts.open_decisions
    )?;
    writeln!(
        text,
        "# HELP kiln_fleet_session_max_observation_age_ms Maximum observation age across live observed sessions in milliseconds.\n# TYPE kiln_fleet_session_max_observation_age_ms gauge\nkiln_fleet_session_max_observation_age_ms {}",
        counts.max_observation_age_ms
    )?;
    writeln!(
        text,
        "# HELP kiln_fleet_sessions_stale Live sessions whose observation age reached the stale bound.\n# TYPE kiln_fleet_sessions_stale gauge\nkiln_fleet_sessions_stale {}",
        counts.stale_sessions
    )?;
    Ok(text)
}
