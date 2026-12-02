//! Bounded structured-log builders and status/location formatting helpers.

fn truncate_log_text(raw: &str, max_bytes: usize) -> String {
    if raw.len() <= max_bytes {
        return raw.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !raw.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    raw.get(..end).unwrap_or_default().to_owned()
}

/// Pure bounded structured-log payload builder for `dispatch.deferred`.
///
/// Guarantees every emitted JSON field stays strictly within
/// [`crate::log::MAX_LOG_FIELD_VALUE_BYTES`] even when hundreds of work items
/// are deferred in one tick.
#[must_use]
pub fn bounded_deferred_log_fields(deferred: &[(String, String)]) -> serde_json::Value {
    let mut reason_counts: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    for (_, reason) in deferred {
        let key = truncate_log_text(reason, super::constants::MAX_LOGGED_REASON_BYTES);
        *reason_counts.entry(key).or_insert(0) += 1;
    }
    let reasons: std::collections::BTreeMap<String, usize> = reason_counts
        .into_iter()
        .take(super::constants::MAX_LOGGED_DEFERRED_REASONS)
        .collect();
    let sample: Vec<[String; 2]> = deferred
        .iter()
        .take(super::constants::MAX_LOGGED_DEFERRED_ITEMS)
        .map(|(work, reason)| {
            let short = work.get(..12).unwrap_or(work.as_str()).to_owned();
            [
                short,
                truncate_log_text(reason, super::constants::MAX_LOGGED_REASON_BYTES),
            ]
        })
        .collect();
    serde_json::json!({
        "total": deferred.len(),
        "truncated": deferred.len() > super::constants::MAX_LOGGED_DEFERRED_ITEMS,
        "reasons": reasons,
        "deferred": sample,
    })
}

pub(crate) fn bounded_tick_log_fields(
    free_slots: u32,
    performed: &[kiln_fleet_core::FleetEffect],
) -> serde_json::Value {
    let sample: Vec<&kiln_fleet_core::FleetEffect> = performed
        .iter()
        .take(super::constants::MAX_LOGGED_TICK_ITEMS)
        .collect();
    serde_json::json!({
        "free_slots": free_slots,
        "total": performed.len(),
        "truncated": performed.len() > super::constants::MAX_LOGGED_TICK_ITEMS,
        "performed": sample,
    })
}

pub(crate) const fn core_status(
    status: kiln_adapter_herdr::AgentStatus,
) -> kiln_fleet_core::AgentStatus {
    match status {
        kiln_adapter_herdr::AgentStatus::Idle => kiln_fleet_core::AgentStatus::Idle,
        kiln_adapter_herdr::AgentStatus::Working => kiln_fleet_core::AgentStatus::Working,
        kiln_adapter_herdr::AgentStatus::Blocked => kiln_fleet_core::AgentStatus::Blocked,
        kiln_adapter_herdr::AgentStatus::Done => kiln_fleet_core::AgentStatus::Done,
        kiln_adapter_herdr::AgentStatus::Unknown => kiln_fleet_core::AgentStatus::Unknown,
    }
}

/// Map a herdr status observation onto the core observation.
#[must_use]
pub const fn core_observation(
    observation: kiln_adapter_herdr::AgentObservation,
) -> kiln_fleet_core::Observation {
    match observation {
        kiln_adapter_herdr::AgentObservation::Gone => kiln_fleet_core::Observation::Gone,
        kiln_adapter_herdr::AgentObservation::Status(status) => {
            kiln_fleet_core::Observation::Status {
                status: core_status(status),
            }
        }
    }
}

pub(crate) fn short_identity(identity: &kiln_types::ContentId) -> String {
    identity
        .as_str()
        .chars()
        .take(super::constants::SHORT_IDENTITY_CHARS)
        .collect()
}

/// Where Kiln fetches a session's commit: through the machine's ssh target,
/// which keeps Kiln's account out of the agents' homes, or, only on the
/// coordinator without one, from the worktree path directly.
pub(crate) fn fetch_location(
    machine: &kiln_adapter_herdr::HerdrMachine,
    coordinator: &str,
    path: &str,
) -> Result<String, String> {
    match &machine.ssh_target {
        Some(target) => Ok(format!("{target}:{path}")),
        None if machine.label == coordinator => Ok(path.to_owned()),
        None => Err(format!(
            "machine {} has no ssh_target to fetch handoffs from",
            machine.label
        )),
    }
}

pub(crate) fn bounded_reason(reason: &str) -> String {
    let cleaned: String = reason
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .take(super::constants::MAX_REASON_CHARS)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "unspecified".to_owned()
    } else {
        trimmed.to_owned()
    }
}
