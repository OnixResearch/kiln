//! Session-scoped claim tracking and background renewal lifecycle.

mod pulse;

pub(super) type ClaimMap =
    std::sync::Arc<std::sync::Mutex<std::collections::BTreeMap<String, TrackedClaim>>>;
pub(super) type ClockSource = std::sync::Arc<dyn Fn() -> u64 + Send + Sync>;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct TrackedClaim {
    pub(super) schedule: kiln_fleet_core::renewal::RenewalSchedule,
    pub(super) lease_minutes: Option<u64>,
    pub(super) seen_fences: std::collections::BTreeSet<u64>,
}

pub(super) struct ClaimRegistration {
    pub(super) claim_id: String,
    pub(super) fence: u64,
    pub(super) expires_ms: u64,
    pub(super) lease_minutes: Option<u64>,
    pub(super) started_ms: u64,
    pub(super) finished_ms: u64,
}

pub(super) struct RenewUpdate {
    pub(super) started_ms: u64,
    pub(super) finished_ms: u64,
    pub(super) new_fence: u64,
    pub(super) new_expires_ms: u64,
}

pub(super) struct ClaimTracker {
    claims: ClaimMap,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    wake: std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
    thread: Option<std::thread::JoinHandle<()>>,
    heartbeat_interval: std::time::Duration,
    clock: ClockSource,
}

impl std::fmt::Debug for ClaimTracker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let tracked_count = self.claims.lock().map(|guard| guard.len()).unwrap_or(0);
        f.debug_struct("ClaimTracker")
            .field("tracked_count", &tracked_count)
            .field(
                "stopped",
                &self.stop.load(std::sync::atomic::Ordering::Relaxed),
            )
            .field("heartbeat_started", &self.thread.is_some())
            .field("heartbeat_interval", &self.heartbeat_interval)
            .finish()
    }
}

impl ClaimTracker {
    pub(super) fn new() -> Self {
        Self {
            claims: std::sync::Arc::new(std::sync::Mutex::new(std::collections::BTreeMap::new())),
            stop: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            wake: std::sync::Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new())),
            thread: None,
            heartbeat_interval: std::time::Duration::from_millis(
                super::DEFAULT_HEARTBEAT_INTERVAL_MS,
            ),
            clock: std::sync::Arc::new(crate::log::now_ms),
        }
    }

    pub(super) fn set_heartbeat_interval(&mut self, interval: std::time::Duration) {
        self.heartbeat_interval = interval.max(std::time::Duration::from_millis(1));
    }

    pub(super) fn set_clock(&mut self, clock: ClockSource) {
        self.clock = clock;
    }

    pub(super) fn now_ms(&self) -> u64 {
        (self.clock)()
    }

    pub(super) fn register_claim(
        &mut self,
        client: &crate::client::ApiClient,
        reg: ClaimRegistration,
    ) {
        let observed = reg.expires_ms.saturating_sub(reg.started_ms);
        let lease_ms = match reg.lease_minutes {
            Some(mins) => {
                let requested = mins.saturating_mul(super::MS_PER_MINUTE);
                if observed > 0 {
                    requested.min(observed)
                } else {
                    requested
                }
            }
            None if observed > 0 => observed,
            None => kiln_fleet_core::DEFAULT_CLAIM_LEASE_MS,
        };
        let schedule = kiln_fleet_core::renewal::RenewalSchedule::new(
            reg.started_ms,
            reg.finished_ms,
            lease_ms,
            reg.expires_ms,
            reg.fence,
        );
        let mut seen_fences = std::collections::BTreeSet::new();
        seen_fences.insert(reg.fence);
        if let Ok(mut guard) = self.claims.lock() {
            if let Some(existing) = guard.get_mut(&reg.claim_id) {
                existing.seen_fences.insert(reg.fence);
                if reg.lease_minutes.is_some() {
                    existing.lease_minutes = reg.lease_minutes;
                }
                existing.schedule.record_renewed(
                    reg.started_ms,
                    reg.finished_ms,
                    reg.fence,
                    reg.expires_ms,
                );
            } else {
                guard.insert(
                    reg.claim_id,
                    TrackedClaim {
                        schedule,
                        lease_minutes: reg.lease_minutes,
                        seen_fences,
                    },
                );
            }
        }
        self.ensure_heartbeat_started(client);
    }

    fn ensure_heartbeat_started(&mut self, client: &crate::client::ApiClient) {
        if self.thread.is_some() || self.stop.load(std::sync::atomic::Ordering::Acquire) {
            return;
        }
        let state = self::pulse::HeartbeatState {
            client: client.clone(),
            claims: std::sync::Arc::clone(&self.claims),
            stop: std::sync::Arc::clone(&self.stop),
            wake: std::sync::Arc::clone(&self.wake),
            interval: self.heartbeat_interval,
            clock: std::sync::Arc::clone(&self.clock),
        };
        let handle = std::thread::Builder::new()
            .name("kiln-mcp-claim-heartbeat".to_owned())
            .spawn(move || {
                self::pulse::heartbeat_loop(&state);
            });
        if let Ok(join_handle) = handle {
            self.thread = Some(join_handle);
        }
    }

    pub(super) fn resolve_fence(
        &self,
        claim_id: &str,
        provided: Option<u64>,
        operation_name: &str,
    ) -> Result<u64, String> {
        if let Ok(guard) = self.claims.lock()
            && let Some(tracked) = guard.get(claim_id)
        {
            return match provided {
                None => Ok(tracked.schedule.fence),
                Some(fence)
                    if fence == tracked.schedule.initial_fence
                        || tracked.seen_fences.contains(&fence) =>
                {
                    Ok(tracked.schedule.fence)
                }
                Some(explicit_other) => Ok(explicit_other),
            };
        }
        provided.ok_or_else(|| format!("{operation_name} needs an integer fence"))
    }

    pub(super) fn record_manual_renew(&self, claim_id: &str, update: RenewUpdate) {
        if let Ok(mut guard) = self.claims.lock()
            && let Some(tracked) = guard.get_mut(claim_id)
        {
            tracked.seen_fences.insert(update.new_fence);
            tracked.schedule.record_renewed(
                update.started_ms,
                update.finished_ms,
                update.new_fence,
                update.new_expires_ms,
            );
        }
    }

    pub(super) fn remove_if_fence_matches(&self, claim_id: &str, used_fence: u64) {
        if let Ok(mut guard) = self.claims.lock()
            && guard
                .get(claim_id)
                .is_some_and(|tracked| tracked.schedule.fence == used_fence)
        {
            guard.remove(claim_id);
        }
    }

    pub(super) fn remove(&self, claim_id: &str) {
        if let Ok(mut guard) = self.claims.lock() {
            guard.remove(claim_id);
        }
    }

    pub(super) fn tracked_fence(&self, claim_id: &str) -> Option<u64> {
        self.claims
            .lock()
            .ok()
            .and_then(|guard| guard.get(claim_id).map(|entry| entry.schedule.fence))
    }

    pub(super) fn shutdown(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        let (lock, cvar) = &*self.wake;
        if let Ok(mut is_signalled) = lock.lock() {
            *is_signalled = true;
            cvar.notify_all();
        }
        let Some(handle) = self.thread.take() else {
            return;
        };
        if let Err(_join_error) = handle.join() {}
    }
}
