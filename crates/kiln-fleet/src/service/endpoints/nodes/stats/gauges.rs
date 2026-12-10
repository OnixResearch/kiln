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
    raft_noop_sweeps_total: u64,
    transport_mode: kiln_fleet_core::iroh_peer::TransportPolicy,
    process_memory: Option<ProcessMemoryMetrics>,
    cluster: Option<ClusterMetrics>,
}

/// Process resident memory and thread telemetry parsed from `/proc/self/status`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ProcessMemoryMetrics {
    resident_bytes: u64,
    threads: Option<u64>,
}

/// Raft consensus telemetry mirrored from `/v1/health` into Prometheus gauges
/// and counters. Present only while clustering is enabled and readable.
struct ClusterMetrics {
    voters: usize,
    term: u64,
    commit_index: u64,
    has_quorum: bool,
    tick_ms: u64,
    leadership_transfers_sent: u64,
    leadership_transfers_accepted: u64,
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
        let cluster = self
            .cluster()
            .and_then(|node| node.telemetry().ok())
            .map(|telemetry| {
                let voters = if telemetry.voters.is_empty() {
                    telemetry.peer_count.saturating_add(1)
                } else {
                    telemetry.voters.len()
                };
                ClusterMetrics {
                    voters,
                    term: telemetry.term,
                    commit_index: telemetry.commit_index,
                    has_quorum: telemetry.has_quorum,
                    tick_ms: telemetry.tick_ms,
                    leadership_transfers_sent: telemetry.leadership_transfers_sent,
                    leadership_transfers_accepted: telemetry.leadership_transfers_accepted,
                }
            });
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
            raft_noop_sweeps_total: self.raft_noop_sweeps_total(),
            transport_mode: self.config.transport_policy,
            process_memory: read_process_memory_metrics(),
            cluster,
        })
    }
}

fn read_process_memory_metrics() -> Option<ProcessMemoryMetrics> {
    let text = std::fs::read_to_string("/proc/self/status").ok()?;
    parse_proc_status_memory(&text)
}

fn parse_proc_status_memory(text: &str) -> Option<ProcessMemoryMetrics> {
    let mut rss_kib: Option<u64> = None;
    let mut threads: Option<u64> = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let value = rest.split_whitespace().next()?;
            rss_kib = value.parse::<u64>().ok();
        } else if let Some(rest) = line.strip_prefix("Threads:") {
            let value = rest.split_whitespace().next()?;
            threads = value.parse::<u64>().ok();
        }
    }
    let resident_bytes = rss_kib?.saturating_mul(1_024);
    Some(ProcessMemoryMetrics {
        resident_bytes,
        threads,
    })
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
    writeln!(
        text,
        "# HELP kiln_raft_noop_sweeps_total Idle dispatcher sweep passes skipped without committing a Raft no-op entry.\n# TYPE kiln_raft_noop_sweeps_total counter\nkiln_raft_noop_sweeps_total {}",
        counts.raft_noop_sweeps_total
    )?;
    writeln!(
        text,
        "# HELP kiln_fleet_transport_mode Active peer transport authentication mode (1 for the configured mode).\n# TYPE kiln_fleet_transport_mode gauge\nkiln_fleet_transport_mode{{mode=\"{}\"}} 1",
        counts.transport_mode.as_str()
    )?;
    if let Some(mem) = counts.process_memory {
        writeln!(
            text,
            "# HELP kiln_fleet_process_resident_memory_bytes Resident set size (RSS) of the kiln-fleet process in bytes.\n# TYPE kiln_fleet_process_resident_memory_bytes gauge\nkiln_fleet_process_resident_memory_bytes {}",
            mem.resident_bytes
        )?;
        writeln!(
            text,
            "# HELP process_resident_memory_bytes Resident memory size in bytes.\n# TYPE process_resident_memory_bytes gauge\nprocess_resident_memory_bytes {}",
            mem.resident_bytes
        )?;
        if let Some(threads) = mem.threads {
            writeln!(
                text,
                "# HELP kiln_fleet_process_threads OS threads currently active in the kiln-fleet process.\n# TYPE kiln_fleet_process_threads gauge\nkiln_fleet_process_threads {threads}"
            )?;
        }
    }
    if let Some(cluster) = &counts.cluster {
        writeln!(
            text,
            "# HELP kiln_fleet_cluster_voters Total configured static Raft voters in this cluster.\n# TYPE kiln_fleet_cluster_voters gauge\nkiln_fleet_cluster_voters {}",
            cluster.voters
        )?;
        writeln!(
            text,
            "# HELP kiln_fleet_cluster_term Current Raft term of this voter.\n# TYPE kiln_fleet_cluster_term gauge\nkiln_fleet_cluster_term {}",
            cluster.term
        )?;
        writeln!(
            text,
            "# HELP kiln_fleet_cluster_commit_index Highest log index known committed by this voter.\n# TYPE kiln_fleet_cluster_commit_index gauge\nkiln_fleet_cluster_commit_index {}",
            cluster.commit_index
        )?;
        writeln!(
            text,
            "# HELP kiln_fleet_cluster_has_quorum Whether this voter currently has a quorum (1) or not (0).\n# TYPE kiln_fleet_cluster_has_quorum gauge\nkiln_fleet_cluster_has_quorum {}",
            u8::from(cluster.has_quorum)
        )?;
        writeln!(
            text,
            "# HELP kiln_fleet_cluster_tick_ms Active logical Raft tick interval in milliseconds.\n# TYPE kiln_fleet_cluster_tick_ms gauge\nkiln_fleet_cluster_tick_ms {}",
            cluster.tick_ms
        )?;
        writeln!(
            text,
            "# HELP kiln_fleet_cluster_leadership_transfers_sent_total Raft §3.10 TransferLeadership frames this voter sent as outgoing leader.\n# TYPE kiln_fleet_cluster_leadership_transfers_sent_total counter\nkiln_fleet_cluster_leadership_transfers_sent_total {}",
            cluster.leadership_transfers_sent
        )?;
        writeln!(
            text,
            "# HELP kiln_fleet_cluster_leadership_transfers_accepted_total Raft §3.10 TransferLeadership frames this voter accepted by campaigning.\n# TYPE kiln_fleet_cluster_leadership_transfers_accepted_total counter\nkiln_fleet_cluster_leadership_transfers_accepted_total {}",
            cluster.leadership_transfers_accepted
        )?;
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::{
        ClusterMetrics, MetricsCounts, ProcessMemoryMetrics, format_metrics_text,
        parse_proc_status_memory,
    };

    fn counts(cluster: Option<ClusterMetrics>) -> MetricsCounts {
        MetricsCounts {
            version: 11,
            claims: 3,
            claims_whole_open: 1,
            claim_waiters: 2,
            expiring: 1,
            ready: 4,
            blocked: 1,
            attempts: 5,
            decisions: 6,
            open_decisions: 2,
            max_observation_age_ms: 7,
            stale_sessions: 0,
            raft_noop_sweeps_total: 42,
            transport_mode: kiln_fleet_core::iroh_peer::TransportPolicy::DualStack,
            process_memory: Some(ProcessMemoryMetrics {
                resident_bytes: 32 * 1_024 * 1_024,
                threads: Some(6),
            }),
            cluster,
        }
    }

    fn render(cluster: Option<ClusterMetrics>) -> Result<String, String> {
        format_metrics_text(&counts(cluster)).map_err(|error| error.to_string())
    }

    #[test]
    fn standalone_metrics_omit_cluster_series() -> Result<(), String> {
        let text = render(None)?;
        assert!(text.contains("kiln_fleet_claims 3"), "{text}");
        assert!(!text.contains("kiln_fleet_cluster_"), "{text}");
        Ok(())
    }

    #[test]
    fn clustered_metrics_render_raft_series() -> Result<(), String> {
        let text = render(Some(ClusterMetrics {
            voters: 3,
            term: 9,
            commit_index: 128,
            has_quorum: true,
            tick_ms: 100,
            leadership_transfers_sent: 2,
            leadership_transfers_accepted: 1,
        }))?;
        for expected in [
            "# TYPE kiln_fleet_cluster_voters gauge\nkiln_fleet_cluster_voters 3\n",
            "# TYPE kiln_fleet_cluster_term gauge\nkiln_fleet_cluster_term 9\n",
            "# TYPE kiln_fleet_cluster_commit_index gauge\nkiln_fleet_cluster_commit_index 128\n",
            "# TYPE kiln_fleet_cluster_has_quorum gauge\nkiln_fleet_cluster_has_quorum 1\n",
            "# TYPE kiln_fleet_cluster_tick_ms gauge\nkiln_fleet_cluster_tick_ms 100\n",
            "# TYPE kiln_fleet_cluster_leadership_transfers_sent_total counter\nkiln_fleet_cluster_leadership_transfers_sent_total 2\n",
            "# TYPE kiln_fleet_cluster_leadership_transfers_accepted_total counter\nkiln_fleet_cluster_leadership_transfers_accepted_total 1\n",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in {text}");
        }
        Ok(())
    }

    #[test]
    fn clustered_metrics_render_missing_quorum_as_zero() -> Result<(), String> {
        let text = render(Some(ClusterMetrics {
            voters: 5,
            term: 10,
            commit_index: 130,
            has_quorum: false,
            tick_ms: 100,
            leadership_transfers_sent: 0,
            leadership_transfers_accepted: 0,
        }))?;
        assert!(
            text.contains("# TYPE kiln_fleet_cluster_voters gauge\nkiln_fleet_cluster_voters 5\n"),
            "{text}"
        );
        assert!(
            text.contains(
                "# TYPE kiln_fleet_cluster_has_quorum gauge\nkiln_fleet_cluster_has_quorum 0\n"
            ),
            "{text}"
        );
        Ok(())
    }

    #[test]
    fn scorecard_metrics_export_noop_sweeps_transport_mode_and_rss() -> Result<(), String> {
        let mut sample = counts(None);
        sample.transport_mode = kiln_fleet_core::iroh_peer::TransportPolicy::IrohOnly;
        let text = format_metrics_text(&sample).map_err(|error| error.to_string())?;
        for expected in [
            "# TYPE kiln_raft_noop_sweeps_total counter\nkiln_raft_noop_sweeps_total 42\n",
            "# TYPE kiln_fleet_transport_mode gauge\nkiln_fleet_transport_mode{mode=\"iroh_only\"} 1\n",
            "# TYPE kiln_fleet_process_resident_memory_bytes gauge\nkiln_fleet_process_resident_memory_bytes 33554432\n",
            "# TYPE process_resident_memory_bytes gauge\nprocess_resident_memory_bytes 33554432\n",
            "# TYPE kiln_fleet_process_threads gauge\nkiln_fleet_process_threads 6\n",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in {text}");
        }
        Ok(())
    }

    #[test]
    fn parse_proc_status_extracts_vm_rss_and_threads() {
        let sample = "Name:\tkiln-fleet\nVmPeak:\t120000 kB\nVmRSS:\t49152 kB\nThreads:\t8\n";
        assert_eq!(
            parse_proc_status_memory(sample),
            Some(ProcessMemoryMetrics {
                resident_bytes: 49_152 * 1_024,
                threads: Some(8),
            })
        );
        assert_eq!(parse_proc_status_memory("Name:\tkiln-fleet\n"), None);
    }
}
