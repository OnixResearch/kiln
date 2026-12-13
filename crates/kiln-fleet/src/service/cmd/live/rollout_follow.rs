//! Incremental cursor-following NDJSON stream for `kiln-fleet rollout-status --follow`.

pub(in crate::service::cmd) const ROLLOUT_STATUS_STREAM_SCHEMA: &str =
    "kiln.fleet-rollout-status-stream.v1";
pub(in crate::service::cmd) const DEFAULT_FOLLOW_INTERVAL_MS: u64 = 1_000;
pub(in crate::service::cmd) const MIN_FOLLOW_INTERVAL_MS: u64 = 50;
pub(in crate::service::cmd) const MAX_FOLLOW_INTERVAL_MS: u64 = 60_000;
pub(in crate::service::cmd) const MIN_FOLLOW_MAX_POLLS: u64 = 1;
pub(in crate::service::cmd) const MAX_FOLLOW_MAX_POLLS: u64 = 10_000;
pub(in crate::service::cmd) const MAX_FOLLOW_HOST_BYTES: usize = 128;
pub(in crate::service::cmd) const MAX_FOLLOW_HOSTS: usize = 64;

/// Parsed configuration for `kiln-fleet rollout-status --follow`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::service::cmd) struct RolloutFollowConfig {
    pub(in crate::service::cmd) server: Option<String>,
    pub(in crate::service::cmd) initial_since_seq: Option<u64>,
    pub(in crate::service::cmd) interval_ms: u64,
    pub(in crate::service::cmd) max_polls: Option<u64>,
    pub(in crate::service::cmd) hosts: Vec<String>,
    pub(in crate::service::cmd) until_settled: bool,
}

/// Pure canary health-gate settlement state for a single target host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::service::cmd) enum HostSettlementState {
    Pending,
    SettledHealthy,
    SettledFailed(String),
}

impl HostSettlementState {
    #[must_use]
    pub(in crate::service::cmd) fn as_label(&self) -> &str {
        match self {
            Self::Pending => "pending",
            Self::SettledHealthy => "healthy",
            Self::SettledFailed(reason) => reason.as_str(),
        }
    }
}

/// Pure atomic wave settlement state across one or more target hosts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::service::cmd) enum WaveSettlementState {
    Pending,
    SettledHealthy,
    SettledFailed { host: String, reason: String },
}

/// Complete per-host and aggregate settlement evaluation for a target wave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::service::cmd) struct WaveSettlementEvaluation {
    pub(in crate::service::cmd) state: WaveSettlementState,
    pub(in crate::service::cmd) host_states:
        std::collections::BTreeMap<String, HostSettlementState>,
}

impl WaveSettlementEvaluation {
    #[must_use]
    pub(in crate::service::cmd) fn host_states_json(&self) -> serde_json::Value {
        let mut map = serde_json::Map::with_capacity(self.host_states.len());
        for (host, state) in &self.host_states {
            map.insert(host.clone(), serde_json::json!(state.as_label()));
        }
        serde_json::Value::Object(map)
    }

    #[must_use]
    pub(in crate::service::cmd) fn pending_hosts(&self, ordered_hosts: &[String]) -> Vec<String> {
        ordered_hosts
            .iter()
            .filter(|host| {
                matches!(
                    self.host_states.get(host.as_str()),
                    None | Some(HostSettlementState::Pending)
                )
            })
            .cloned()
            .collect()
    }
}

/// Pure outcome of processing one rollout-status poll response.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::service::cmd) struct RolloutPollOutcome {
    pub(in crate::service::cmd) next_cursor_seq: u64,
    pub(in crate::service::cmd) emit_line: Option<serde_json::Value>,
    pub(in crate::service::cmd) gap_warning: Option<String>,
    pub(in crate::service::cmd) settlement: Option<WaveSettlementEvaluation>,
    pub(in crate::service::cmd) failure_summary: Option<String>,
}

fn probe_entry_host(entry: &serde_json::Value) -> Option<&str> {
    entry
        .pointer("/probe/host")
        .or_else(|| entry.pointer("/evaluation/host"))
        .or_else(|| entry.get("host"))
        .and_then(serde_json::Value::as_str)
}

fn latest_probe_for_host<'a>(
    snapshot: &'a serde_json::Value,
    target_host: &str,
) -> Option<&'a serde_json::Value> {
    snapshot
        .pointer("/watchdog_inbox/probes")
        .and_then(serde_json::Value::as_array)?
        .iter()
        .rfind(|entry| probe_entry_host(entry) == Some(target_host))
}

fn classify_probe_evaluation(entry: &serde_json::Value) -> HostSettlementState {
    let Some(eval) = entry.get("evaluation") else {
        return HostSettlementState::Pending;
    };
    let outcome = eval.get("outcome").and_then(serde_json::Value::as_str);
    let action_str = eval.get("action").and_then(serde_json::Value::as_str);
    let is_hold_and_retry = eval
        .get("action")
        .and_then(serde_json::Value::as_object)
        .is_some_and(|obj| obj.contains_key("hold_and_retry"));

    if let Some(action) = action_str
        && matches!(action, "auto_rollback" | "rollback_required")
    {
        return HostSettlementState::SettledFailed(action.to_owned());
    }
    if let Some(out) = outcome {
        if matches!(out, "failed" | "unhealthy" | "stale") {
            return HostSettlementState::SettledFailed(out.to_owned());
        }
        if out == "healthy" && action_str == Some("advance_next_wave") {
            return HostSettlementState::SettledHealthy;
        }
        if out == "degraded" && (is_hold_and_retry || action_str.is_none()) {
            return HostSettlementState::Pending;
        }
    }
    HostSettlementState::Pending
}

fn classify_host_transition(item: &serde_json::Value) -> Option<HostSettlementState> {
    let kind = item.get("kind").and_then(serde_json::Value::as_str)?;
    match kind {
        "watchdog_canary_advanced" => Some(HostSettlementState::SettledHealthy),
        "watchdog_canary_rolled_back" => Some(HostSettlementState::SettledFailed(kind.to_owned())),
        _ => None,
    }
}

/// Pure fail-closed canary settlement evaluator for one `target_host`.
///
/// Inspects both `snapshot.watchdog_inbox.probes` (matching `probe.host`) and
/// `new_host_transitions` (already scoped to `target_host`). Any rollback or
/// failed/unhealthy/stale verdict always fails closed to `SettledFailed`; a
/// `degraded` (`hold_and_retry`) probe keeps the host `Pending` until it either
/// recovers (`healthy` + `advance_next_wave`) or exhausts retries (`failed` +
/// `auto_rollback`).
#[must_use]
pub(in crate::service::cmd) fn evaluate_host_settlement(
    target_host: &str,
    new_host_transitions: &[serde_json::Value],
    snapshot: &serde_json::Value,
) -> HostSettlementState {
    let probe_verdict = latest_probe_for_host(snapshot, target_host).map(classify_probe_evaluation);
    let transition_verdict = new_host_transitions
        .iter()
        .rev()
        .filter(|item| {
            item.get("host")
                .and_then(serde_json::Value::as_str)
                .is_none_or(|host| host == target_host)
        })
        .find_map(classify_host_transition);

    match (probe_verdict, transition_verdict) {
        (Some(HostSettlementState::SettledFailed(reason)), _)
        | (_, Some(HostSettlementState::SettledFailed(reason))) => {
            HostSettlementState::SettledFailed(reason)
        }
        (Some(HostSettlementState::SettledHealthy), _) => HostSettlementState::SettledHealthy,
        (Some(HostSettlementState::Pending), _) => HostSettlementState::Pending,
        (None, Some(HostSettlementState::SettledHealthy)) => HostSettlementState::SettledHealthy,
        (None, Some(HostSettlementState::Pending) | None) => HostSettlementState::Pending,
    }
}

/// Pure atomic fail-closed settlement evaluator across a rollout wave of target hosts.
///
/// Evaluates every host via `evaluate_host_settlement`. Any single host settling
/// `SettledFailed` fails the wave fast (selecting the first failed host in
/// declared order while recording every host's verdict in `host_states`). The
/// wave settles `SettledHealthy` only when `hosts` is non-empty and every target
/// host is `SettledHealthy`.
#[must_use]
pub(in crate::service::cmd) fn evaluate_wave_settlement(
    hosts: &[String],
    new_transitions: &[serde_json::Value],
    snapshot: &serde_json::Value,
) -> WaveSettlementEvaluation {
    let mut host_states = std::collections::BTreeMap::new();
    let mut first_failure: Option<(String, String)> = None;
    let mut all_healthy = !hosts.is_empty();

    for target_host in hosts {
        let host_transitions: Vec<serde_json::Value> = new_transitions
            .iter()
            .filter(|item| {
                item.get("host").and_then(serde_json::Value::as_str) == Some(target_host.as_str())
            })
            .cloned()
            .collect();
        let state = evaluate_host_settlement(target_host, &host_transitions, snapshot);
        match &state {
            HostSettlementState::SettledHealthy => {}
            HostSettlementState::Pending => {
                all_healthy = false;
            }
            HostSettlementState::SettledFailed(reason) => {
                all_healthy = false;
                if first_failure.is_none() {
                    first_failure = Some((target_host.clone(), reason.clone()));
                }
            }
        }
        host_states.insert(target_host.clone(), state);
    }

    let state = if let Some((host, reason)) = first_failure {
        WaveSettlementState::SettledFailed { host, reason }
    } else if all_healthy {
        WaveSettlementState::SettledHealthy
    } else {
        WaveSettlementState::Pending
    };

    WaveSettlementEvaluation { state, host_states }
}

fn format_settlement_failure_summary(
    target_host: &str,
    reason: &str,
    snapshot: &serde_json::Value,
    new_host_transitions: &[serde_json::Value],
) -> String {
    let detail = latest_probe_for_host(snapshot, target_host)
        .and_then(|entry| entry.pointer("/evaluation/summary"))
        .and_then(serde_json::Value::as_str)
        .or_else(|| {
            new_host_transitions
                .iter()
                .rev()
                .find(|item| {
                    item.get("host")
                        .and_then(serde_json::Value::as_str)
                        .is_none_or(|host| host == target_host)
                        && item.get("kind").and_then(serde_json::Value::as_str)
                            == Some("watchdog_canary_rolled_back")
                })
                .and_then(|item| item.get("detail"))
                .and_then(serde_json::Value::as_str)
        })
        .map(|text| text.replace(['\r', '\n'], " "))
        .filter(|text| !text.trim().is_empty());

    match detail {
        Some(detail) => {
            format!("rollout status for host '{target_host}' settled failed ({reason}): {detail}")
        }
        None => format!("rollout status for host '{target_host}' settled failed ({reason})"),
    }
}

/// Compute the next monotonic `since_seq` cursor from the current cursor and
/// the latest poll snapshot.
#[must_use]
pub(in crate::service::cmd) fn advance_cursor(
    requested_since_seq: Option<u64>,
    max_observed_seq: Option<u64>,
    transitions_total: u64,
    cursor_gap_detected: bool,
) -> u64 {
    if let Some(max_seq) = max_observed_seq {
        return requested_since_seq.map_or(max_seq, |prev| prev.max(max_seq));
    }
    match requested_since_seq {
        Some(prev) if cursor_gap_detected => prev.max(transitions_total),
        Some(prev) => prev,
        None => transitions_total,
    }
}

/// Pure state transition and NDJSON formatter for one `--follow` poll.
///
/// Poll 1 always emits a line so operators immediately observe live fleet
/// state and the active cursor. Subsequent polls emit a line only when new
/// (host-filtered, when `--host` is set) transitions arrive,
/// `cursor_gap_detected` is `true`, `--until-settled` reaches a terminal
/// settlement state, or (in multi-host wave mode) any target host's settlement
/// state changes. Cursor advancement always tracks the unfiltered ring so
/// events for other hosts are never re-fetched.
#[must_use]
pub(in crate::service::cmd) fn evaluate_rollout_poll(
    poll: u64,
    requested_since_seq: Option<u64>,
    hosts: &[String],
    until_settled: bool,
    previous_host_states: Option<&std::collections::BTreeMap<String, HostSettlementState>>,
    snapshot: serde_json::Value,
) -> RolloutPollOutcome {
    let all_transitions = snapshot
        .pointer("/loop_state/recent_transitions")
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    let cursor_gap_detected = snapshot
        .pointer("/loop_state/cursor_gap_detected")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let transitions_total = snapshot
        .pointer("/loop_state/transitions_total")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);

    let max_observed_seq = all_transitions
        .iter()
        .filter_map(|item| item.get("seq").and_then(serde_json::Value::as_u64))
        .max();
    let earliest_retained_seq = all_transitions
        .iter()
        .filter_map(|item| item.get("seq").and_then(serde_json::Value::as_u64))
        .min();

    let next_cursor_seq = advance_cursor(
        requested_since_seq,
        max_observed_seq,
        transitions_total,
        cursor_gap_detected,
    );

    let new_transitions: Vec<serde_json::Value> = if hosts.is_empty() {
        all_transitions
    } else {
        all_transitions
            .into_iter()
            .filter(|item| {
                item.get("host")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|host| hosts.iter().any(|target| target == host))
            })
            .collect()
    };

    let settlement =
        (!hosts.is_empty()).then(|| evaluate_wave_settlement(hosts, &new_transitions, &snapshot));
    let is_multi_host = hosts.len() >= 2;

    let (settled_label, failed_host): (Option<String>, Option<String>) = if until_settled {
        match settlement.as_ref().map(|eval| &eval.state) {
            Some(WaveSettlementState::SettledHealthy) => (Some("healthy".to_owned()), None),
            Some(WaveSettlementState::SettledFailed { host, reason }) => {
                (Some(reason.clone()), Some(host.clone()))
            }
            Some(WaveSettlementState::Pending) | None => (None, None),
        }
    } else {
        (None, None)
    };

    let failure_summary = if until_settled
        && let Some(WaveSettlementState::SettledFailed { host, reason }) =
            settlement.as_ref().map(|eval| &eval.state)
    {
        Some(format_settlement_failure_summary(
            host,
            reason,
            &snapshot,
            &new_transitions,
        ))
    } else {
        None
    };

    let gap_warning = cursor_gap_detected.then(|| {
        let requested_label = requested_since_seq
            .or_else(|| {
                snapshot
                    .pointer("/loop_state/filtered_since_seq")
                    .and_then(serde_json::Value::as_u64)
            })
            .map_or_else(|| "none".to_owned(), |seq| seq.to_string());
        let earliest_label =
            earliest_retained_seq.map_or_else(|| "none".to_owned(), |seq| seq.to_string());
        format!(
            "warning: rollout transition cursor gap detected (requested since_seq={requested_label}, earliest retained seq={earliest_label}, resynced cursor_seq={next_cursor_seq})"
        )
    });

    let host_states_changed = is_multi_host
        && settlement
            .as_ref()
            .is_some_and(|eval| previous_host_states.is_some_and(|prev| prev != &eval.host_states));

    let should_emit = poll == 1
        || !new_transitions.is_empty()
        || cursor_gap_detected
        || settled_label.is_some()
        || host_states_changed;
    let emit_line = should_emit.then(|| {
        let mut record = serde_json::json!({
            "schema": ROLLOUT_STATUS_STREAM_SCHEMA,
            "poll": poll,
            "requested_since_seq": requested_since_seq,
            "cursor_seq": next_cursor_seq,
            "cursor_gap_detected": cursor_gap_detected,
            "new_transitions_count": new_transitions.len(),
            "new_transitions": new_transitions,
            "snapshot": snapshot,
        });
        if let Some(obj) = record.as_object_mut() {
            if let [single_host] = hosts {
                obj.insert("host".to_owned(), serde_json::json!(single_host));
            } else if is_multi_host {
                obj.insert("hosts".to_owned(), serde_json::json!(hosts));
                if let Some(eval) = settlement.as_ref() {
                    obj.insert("host_states".to_owned(), eval.host_states_json());
                }
            }
            if let Some(label) = settled_label {
                obj.insert("settled".to_owned(), serde_json::json!(label));
            }
            if is_multi_host && let Some(host) = failed_host {
                obj.insert("failed_host".to_owned(), serde_json::json!(host));
            }
        }
        record
    });

    RolloutPollOutcome {
        next_cursor_seq,
        emit_line,
        gap_warning,
        settlement,
        failure_summary,
    }
}

/// Execute the `--follow` streaming loop with injectable fetch, sleep, stdout,
/// and stderr sinks so live HTTP and unit tests share one code path.
pub(in crate::service::cmd) fn run_follow_loop<F, S>(
    config: &RolloutFollowConfig,
    mut fetch: F,
    mut sleep: S,
    stdout: &mut dyn std::io::Write,
    stderr: &mut dyn std::io::Write,
) -> i32
where
    F: FnMut(Option<u64>) -> Result<(u16, serde_json::Value), String>,
    S: FnMut(std::time::Duration),
{
    if config.until_settled && config.hosts.is_empty() {
        let _ = writeln!(
            stderr,
            "{}",
            serde_json::json!({
                "error": "--until-settled requires at least one --host <HOST>",
            })
        );
        let _ = stderr.flush();
        return super::super::EXIT_REFUSED;
    }

    let mut cursor = config.initial_since_seq;
    let mut poll = 0_u64;
    let mut previous_host_states: Option<std::collections::BTreeMap<String, HostSettlementState>> =
        None;
    let interval = std::time::Duration::from_millis(config.interval_ms);

    loop {
        poll = poll.saturating_add(1);
        let requested_since_seq = cursor;
        let snapshot = match fetch(requested_since_seq) {
            Ok((200, body)) => body,
            Ok((status, body)) => {
                let _ = writeln!(
                    stderr,
                    "{}",
                    serde_json::json!({
                        "status": status,
                        "response": body,
                    })
                );
                let _ = stderr.flush();
                return super::super::EXIT_REFUSED;
            }
            Err(error) => {
                let _ = writeln!(stderr, "{}", serde_json::json!({ "error": error }));
                let _ = stderr.flush();
                return super::super::EXIT_REFUSED;
            }
        };

        let outcome = evaluate_rollout_poll(
            poll,
            requested_since_seq,
            &config.hosts,
            config.until_settled,
            previous_host_states.as_ref(),
            snapshot,
        );
        cursor = Some(outcome.next_cursor_seq);

        if let Some(warning) = outcome.gap_warning {
            let _ = writeln!(stderr, "{warning}");
            let _ = stderr.flush();
        }
        if let Some(record) = outcome.emit_line {
            let line = match serde_json::to_string(&record) {
                Ok(serialized) => serialized,
                Err(error) => {
                    let _ = writeln!(
                        stderr,
                        "{}",
                        serde_json::json!({
                            "error": format!("failed to serialize rollout status stream record: {error}"),
                        })
                    );
                    let _ = stderr.flush();
                    return super::super::EXIT_REFUSED;
                }
            };
            if writeln!(stdout, "{line}").is_err() || stdout.flush().is_err() {
                return super::super::EXIT_REFUSED;
            }
        }

        if config.until_settled {
            match outcome.settlement.as_ref().map(|eval| &eval.state) {
                Some(WaveSettlementState::SettledHealthy) => {
                    return super::super::EXIT_OK;
                }
                Some(WaveSettlementState::SettledFailed { host, reason }) => {
                    let summary = outcome.failure_summary.unwrap_or_else(|| {
                        format!("rollout status for host '{host}' settled failed ({reason})")
                    });
                    let _ = writeln!(stderr, "{summary}");
                    let _ = stderr.flush();
                    return super::super::EXIT_REFUSED;
                }
                Some(WaveSettlementState::Pending) | None => {}
            }
        }

        if let Some(max_polls) = config.max_polls
            && poll >= max_polls
        {
            if config.until_settled {
                let pending_hosts = outcome.settlement.as_ref().map_or_else(
                    || config.hosts.clone(),
                    |eval| eval.pending_hosts(&config.hosts),
                );
                let timeout_body = if let [single_host] = config.hosts.as_slice() {
                    serde_json::json!({
                        "error": format!(
                            "rollout status for host '{single_host}' did not settle within {max_polls} polls"
                        ),
                        "host": single_host,
                        "pending_hosts": pending_hosts,
                        "polls": poll,
                        "max_polls": max_polls,
                        "cursor_seq": outcome.next_cursor_seq,
                    })
                } else {
                    let host_states = outcome.settlement.as_ref().map_or_else(
                        || serde_json::json!({}),
                        WaveSettlementEvaluation::host_states_json,
                    );
                    let pending_display = pending_hosts.join(", ");
                    serde_json::json!({
                        "error": format!(
                            "rollout status for hosts [{pending_display}] did not settle within {max_polls} polls"
                        ),
                        "hosts": config.hosts,
                        "pending_hosts": pending_hosts,
                        "host_states": host_states,
                        "polls": poll,
                        "max_polls": max_polls,
                        "cursor_seq": outcome.next_cursor_seq,
                    })
                };
                let _ = writeln!(stderr, "{timeout_body}");
                let _ = stderr.flush();
                return super::super::EXIT_REFUSED;
            }
            return super::super::EXIT_OK;
        }
        previous_host_states = outcome.settlement.map(|eval| eval.host_states);
        sleep(interval);
    }
}

pub(in crate::service::cmd) fn run_with_client(
    client: &crate::client::ApiClient,
    config: &RolloutFollowConfig,
    stdout: &mut dyn std::io::Write,
    stderr: &mut dyn std::io::Write,
) -> i32 {
    run_follow_loop(
        config,
        |since_seq| client.rollout_status_since(since_seq),
        std::thread::sleep,
        stdout,
        stderr,
    )
}

pub(in crate::service::cmd) fn run(
    config: &RolloutFollowConfig,
) -> Result<i32, super::super::args::Usage> {
    let client = super::super::transport::resolve_client(config.server.as_deref())?;
    let mut stdout = std::io::stdout().lock();
    let mut stderr = std::io::stderr().lock();
    Ok(run_with_client(&client, config, &mut stdout, &mut stderr))
}
