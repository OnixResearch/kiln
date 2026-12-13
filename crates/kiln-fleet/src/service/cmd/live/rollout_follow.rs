//! Incremental cursor-following NDJSON stream for `kiln-fleet rollout-status --follow`.

pub(in crate::service::cmd) const ROLLOUT_STATUS_STREAM_SCHEMA: &str =
    "kiln.fleet-rollout-status-stream.v1";
pub(in crate::service::cmd) const DEFAULT_FOLLOW_INTERVAL_MS: u64 = 1_000;
pub(in crate::service::cmd) const MIN_FOLLOW_INTERVAL_MS: u64 = 50;
pub(in crate::service::cmd) const MAX_FOLLOW_INTERVAL_MS: u64 = 60_000;
pub(in crate::service::cmd) const MIN_FOLLOW_MAX_POLLS: u64 = 1;
pub(in crate::service::cmd) const MAX_FOLLOW_MAX_POLLS: u64 = 10_000;

/// Parsed configuration for `kiln-fleet rollout-status --follow`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::service::cmd) struct RolloutFollowConfig {
    pub(in crate::service::cmd) server: Option<String>,
    pub(in crate::service::cmd) initial_since_seq: Option<u64>,
    pub(in crate::service::cmd) interval_ms: u64,
    pub(in crate::service::cmd) max_polls: Option<u64>,
}

/// Pure outcome of processing one rollout-status poll response.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::service::cmd) struct RolloutPollOutcome {
    pub(in crate::service::cmd) next_cursor_seq: u64,
    pub(in crate::service::cmd) emit_line: Option<serde_json::Value>,
    pub(in crate::service::cmd) gap_warning: Option<String>,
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
/// transitions arrive or `cursor_gap_detected` is `true`, preventing idle
/// duplicate spam while surfacing eviction gaps immediately.
#[must_use]
pub(in crate::service::cmd) fn evaluate_rollout_poll(
    poll: u64,
    requested_since_seq: Option<u64>,
    snapshot: serde_json::Value,
) -> RolloutPollOutcome {
    let new_transitions = snapshot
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

    let max_observed_seq = new_transitions
        .iter()
        .filter_map(|item| item.get("seq").and_then(serde_json::Value::as_u64))
        .max();
    let earliest_retained_seq = new_transitions
        .iter()
        .filter_map(|item| item.get("seq").and_then(serde_json::Value::as_u64))
        .min();

    let next_cursor_seq = advance_cursor(
        requested_since_seq,
        max_observed_seq,
        transitions_total,
        cursor_gap_detected,
    );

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

    let should_emit = poll == 1 || !new_transitions.is_empty() || cursor_gap_detected;
    let emit_line = should_emit.then(|| {
        serde_json::json!({
            "schema": ROLLOUT_STATUS_STREAM_SCHEMA,
            "poll": poll,
            "requested_since_seq": requested_since_seq,
            "cursor_seq": next_cursor_seq,
            "cursor_gap_detected": cursor_gap_detected,
            "new_transitions_count": new_transitions.len(),
            "new_transitions": new_transitions,
            "snapshot": snapshot,
        })
    });

    RolloutPollOutcome {
        next_cursor_seq,
        emit_line,
        gap_warning,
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
    let mut cursor = config.initial_since_seq;
    let mut poll = 0_u64;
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

        let outcome = evaluate_rollout_poll(poll, requested_since_seq, snapshot);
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

        if let Some(max_polls) = config.max_polls
            && poll >= max_polls
        {
            return super::super::EXIT_OK;
        }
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
