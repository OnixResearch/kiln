//! Kiln Fleet `/v1/watch` mirror step and concurrent dual-loop bridge driver.

impl<M, K> super::state::ZulipBridge<M, K>
where
    M: kiln_provider_api::messaging::MessagingPort,
    K: crate::gateway::KilnFleetTransport,
{
    /// Execute one Kiln Fleet `/v1/watch` poll and mirror any new events through
    /// [`kiln_provider_api::messaging::MessagingPort::post`].
    ///
    /// Individual send failures are isolated and counted in `mirror_failures`
    /// so a transient outage never halts watch cursor advancement or crashes
    /// the bridge.
    ///
    /// # Errors
    /// Returns a diagnostic if polling Kiln `/v1/watch` fails.
    pub fn step_fleet_watch(
        &mut self,
        wait_ms: u64,
    ) -> Result<super::state::WatchStepSummary, String> {
        let mut summary = super::state::WatchStepSummary::default();
        let has_topic_support = self.messaging.capabilities().supports_topics;
        match self.kiln.watch_since(self.watch_cursor_rv, wait_ms)? {
            crate::gateway::WatchPollOutcome::ResyncRequired { current_head_rv } => {
                self.watch_cursor_rv = current_head_rv;
                summary.resynced = true;
                summary.head_rv = current_head_rv;
                Ok(summary)
            }
            crate::gateway::WatchPollOutcome::Events { head_rv, events } => {
                for event in &events {
                    if event.rv > self.watch_cursor_rv {
                        self.watch_cursor_rv = event.rv;
                    }
                    if !self.mirror_dedup.admit(event.rv) {
                        continue;
                    }
                    if let Some(routed) = crate::relay::project_watch_event(event, &self.config) {
                        let outbound = match routed.to_port_message() {
                            Ok(mut msg) => {
                                if !has_topic_support {
                                    msg.thread = None;
                                }
                                msg
                            }
                            Err(_) => {
                                summary.mirror_failures = summary.mirror_failures.saturating_add(1);
                                continue;
                            }
                        };
                        match self.messaging.post(&outbound) {
                            Ok(_) => {
                                summary.events_mirrored = summary.events_mirrored.saturating_add(1);
                            }
                            Err(_) => {
                                summary.mirror_failures = summary.mirror_failures.saturating_add(1);
                            }
                        }
                    }
                }
                if head_rv > self.watch_cursor_rv {
                    self.watch_cursor_rv = head_rv;
                }
                summary.head_rv = self.watch_cursor_rv;
                Ok(summary)
            }
        }
    }
}

/// Run both the messaging poll loop and the Kiln `/v1/watch` mirror loop
/// concurrently until `shutdown` becomes `true`.
pub fn run_dual_loops<M, K>(
    config: crate::settings::ZulipAdapterConfig,
    messaging: M,
    kiln: K,
    shutdown: &std::sync::Arc<std::sync::atomic::AtomicBool>,
) where
    M: kiln_provider_api::messaging::MessagingPort + Clone + Send + 'static,
    K: crate::gateway::KilnFleetTransport + Clone + Send + 'static,
{
    let watch_config = config.clone();
    let watch_messaging = messaging.clone();
    let watch_kiln = kiln.clone();
    let watch_shutdown = std::sync::Arc::clone(shutdown);

    let watch_handle = std::thread::spawn(move || {
        let mut watch_bridge =
            super::state::ZulipBridge::new(watch_config.clone(), watch_messaging, watch_kiln);
        let backoff = std::time::Duration::from_millis(watch_config.retry.base_backoff_ms);
        let wait_ms = watch_config.limits.watch_wait_ms;
        while !watch_shutdown.load(std::sync::atomic::Ordering::Relaxed) {
            if let Err(err) = watch_bridge.step_fleet_watch(wait_ms) {
                eprintln!("kiln-zulip-bridge watch error: {err}");
                std::thread::sleep(backoff);
            }
        }
    });

    let mut event_bridge = super::state::ZulipBridge::new(config.clone(), messaging, kiln);
    let backoff = std::time::Duration::from_millis(config.retry.base_backoff_ms);
    while !shutdown.load(std::sync::atomic::Ordering::Relaxed) {
        if let Err(err) = event_bridge.step_zulip_events(false) {
            eprintln!("kiln-zulip-bridge event-queue error: {err:?}");
            std::thread::sleep(backoff);
        }
    }

    if let Err(err) = watch_handle.join() {
        eprintln!("kiln-zulip-bridge watch thread panicked: {err:?}");
    }
}
