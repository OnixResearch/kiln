//! Background claim-renewal heartbeat loop.

pub(super) struct HeartbeatState {
    pub(super) client: crate::client::ApiClient,
    pub(super) claims: super::ClaimMap,
    pub(super) stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(super) wake: std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
    pub(super) interval: std::time::Duration,
    pub(super) clock: super::ClockSource,
}

struct DueClaim {
    claim_id: String,
    fence: u64,
    lease_minutes: Option<u64>,
}

pub(super) fn heartbeat_loop(state: &HeartbeatState) {
    while !state.stop.load(std::sync::atomic::Ordering::Acquire) {
        for item in collect_due_claims(state) {
            if state.stop.load(std::sync::atomic::Ordering::Acquire) {
                return;
            }
            renew_one_claim(state, item);
        }
        wait_heartbeat(state);
    }
}

fn collect_due_claims(state: &HeartbeatState) -> Vec<DueClaim> {
    let now_ms = (state.clock)();
    state
        .claims
        .lock()
        .map(|guard| {
            guard
                .iter()
                .filter(|(_, entry)| entry.schedule.should_renew(now_ms))
                .map(|(id, entry)| DueClaim {
                    claim_id: id.clone(),
                    fence: entry.schedule.fence,
                    lease_minutes: entry.lease_minutes,
                })
                .collect()
        })
        .unwrap_or_default()
}

fn renew_one_claim(state: &HeartbeatState, item: DueClaim) {
    let renew_started = (state.clock)();
    let mut body = serde_json::json!({ "fence": item.fence });
    if let (Some(minutes), Some(object)) = (item.lease_minutes, body.as_object_mut()) {
        object.insert("lease_minutes".into(), serde_json::json!(minutes));
    }
    let path = format!("/v1/claims/{}/renew", item.claim_id);
    let response = state.client.request("POST", &path, Some(&body));
    let renew_finished = (state.clock)();

    let Ok(mut guard) = state.claims.lock() else {
        return;
    };
    let should_remove = match guard.get_mut(&item.claim_id) {
        Some(entry) if entry.schedule.fence == item.fence => {
            apply_renewal_outcome(entry, item.fence, renew_started, renew_finished, response)
        }
        Some(_) | None => false,
    };
    if should_remove {
        guard.remove(&item.claim_id);
    }
}

fn apply_renewal_outcome(
    entry: &mut super::TrackedClaim,
    fence: u64,
    renew_started: u64,
    renew_finished: u64,
    response: Result<(u16, serde_json::Value), String>,
) -> bool {
    match response {
        Ok((status, value)) if (200..300).contains(&status) => {
            let new_fence = value
                .pointer("/claim/fence")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(fence);
            let fallback_expires = renew_started.saturating_add(entry.schedule.lease_ms);
            let new_expires_ms = value
                .pointer("/claim/expires_ms")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(fallback_expires);
            entry.seen_fences.insert(new_fence);
            entry
                .schedule
                .record_renewed(renew_started, renew_finished, new_fence, new_expires_ms);
            false
        }
        Ok((status, _)) if status == 409 || (400..500).contains(&status) => {
            let _action = entry.schedule.record_fatal_conflict();
            true
        }
        Ok(_) | Err(_) => matches!(
            entry.schedule.record_transient_error(renew_finished),
            kiln_fleet_core::renewal::RenewalAction::Expired
                | kiln_fleet_core::renewal::RenewalAction::Stopped
        ),
    }
}

fn wait_heartbeat(state: &HeartbeatState) {
    let (lock, cvar) = &*state.wake;
    let Ok(guard) = lock.lock() else {
        return;
    };
    if *guard || state.stop.load(std::sync::atomic::Ordering::Acquire) {
        return;
    }
    if let Err(_poisoned) = cvar.wait_timeout(guard, state.interval) {}
}
