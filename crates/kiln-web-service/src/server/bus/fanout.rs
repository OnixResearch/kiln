pub(crate) struct EventHubState {
    pub(crate) ci_version: u64,
    pub(crate) ci_snapshot: Option<std::sync::Arc<Vec<u8>>>,
    pub(crate) fleet: Option<super::model::CachedFleetData>,
    pub(crate) cairn_version: Option<String>,
    pub(crate) cairn_event: Option<std::sync::Arc<Vec<u8>>>,
    pub(crate) attention_digest: Option<String>,
    pub(crate) attention_event: Option<std::sync::Arc<Vec<u8>>>,
    #[cfg(test)]
    next_sub_id: u64,
    #[cfg(test)]
    pub(crate) subscribers: Vec<super::model::SubscriberHandle>,
}

pub(crate) struct EventHub {
    pub(crate) state: std::sync::Mutex<EventHubState>,
    watcher_wake: tokio::sync::watch::Sender<u64>,
    async_hub: kiln_http_shell::watch_hub::WatchHub<super::model::BroadcastEvent>,
}

#[cfg(test)]
pub(crate) struct EventSubscription<'a> {
    id: u64,
    hub: &'a EventHub,
    pub(crate) queue: std::sync::Arc<(
        std::sync::Mutex<super::model::SubscriberQueue>,
        std::sync::Condvar,
    )>,
}

#[cfg(test)]
impl Drop for EventSubscription<'_> {
    fn drop(&mut self) {
        if let Ok(mut q) = self.queue.0.lock() {
            q.closed = true;
            self.queue.1.notify_all();
        }
        if let Ok(mut state) = self.hub.state.lock() {
            state.subscribers.retain(|sub| sub.id != self.id);
        }
    }
}

fn collect_initial_events(
    state: &EventHubState,
    channels: [bool; 4],
) -> Vec<super::model::BroadcastEvent> {
    let mut initial = Vec::with_capacity(4);
    if channels[super::model::CHANNEL_CI]
        && let Some(data) = &state.ci_snapshot
    {
        initial.push(super::model::BroadcastEvent::Ci {
            data: std::sync::Arc::clone(data),
        });
    }
    if channels[super::model::CHANNEL_FLEET]
        && let Some(fleet) = &state.fleet
    {
        if fleet.available {
            if let (Some(version), Some(data)) = (&fleet.version, &fleet.snapshot_bytes) {
                initial.push(super::model::BroadcastEvent::Fleet {
                    version: version.clone(),
                    data: std::sync::Arc::clone(data),
                });
            }
        } else if let Some(data) = &fleet.snapshot_bytes {
            initial.push(super::model::BroadcastEvent::FleetUnavailable {
                data: std::sync::Arc::clone(data),
            });
        }
    }
    if channels[super::model::CHANNEL_CAIRN]
        && let Some(data) = &state.cairn_event
    {
        initial.push(super::model::BroadcastEvent::Cairn {
            data: std::sync::Arc::clone(data),
        });
    }
    if channels[super::model::CHANNEL_ATTENTION]
        && let Some(data) = &state.attention_event
    {
        initial.push(super::model::BroadcastEvent::Attention {
            data: std::sync::Arc::clone(data),
        });
    }
    initial
}

impl EventHub {
    pub(crate) fn new() -> Self {
        Self {
            state: std::sync::Mutex::new(EventHubState {
                ci_version: 0,
                ci_snapshot: None,
                fleet: None,
                cairn_version: None,
                cairn_event: None,
                attention_digest: None,
                attention_event: None,
                #[cfg(test)]
                next_sub_id: 1,
                #[cfg(test)]
                subscribers: Vec::new(),
            }),
            watcher_wake: tokio::sync::watch::channel(0_u64).0,
            async_hub: kiln_http_shell::watch_hub::WatchHub::new(),
        }
    }

    /// Subscribe to live [`super::model::BroadcastEvent`] fanout over the async
    /// `WatchHub` while atomically capturing the initial channel snapshots so no
    /// event is missed across the snapshot-to-live handoff.
    pub(crate) fn subscribe_async(
        &self,
        channels: [bool; 4],
    ) -> Result<
        (
            kiln_http_shell::watch_hub::WatchSubscription<super::model::BroadcastEvent>,
            super::model::InitialSnapshot,
        ),
        kiln_http_shell::watch_hub::WatchSubscribeError,
    > {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let subscription = self.async_hub.subscribe()?;
        let snapshot = super::model::InitialSnapshot {
            ci_version: state.ci_version,
            fleet_version: state.fleet.as_ref().and_then(|f| f.version.clone()),
            events: collect_initial_events(&state, channels),
        };
        Ok((subscription, snapshot))
    }

    pub(crate) fn versions_snapshot(&self) -> (u64, Option<String>) {
        self.state.lock().ok().map_or((0_u64, None), |state| {
            (
                state.ci_version,
                state.fleet.as_ref().and_then(|fleet| fleet.version.clone()),
            )
        })
    }

    /// Request one coordinator watcher pass. Lock-free for the caller: it bumps a
    /// `watch` generation that unparks the blocked watcher thread.
    pub(crate) fn wake_watcher(&self) {
        self.watcher_wake
            .send_modify(|generation| *generation = generation.wrapping_add(1));
        #[cfg(test)]
        if let Ok(state) = self.state.lock() {
            for sub in &state.subscribers {
                sub.queue.1.notify_all();
            }
        }
    }

    pub(crate) fn subscribe_wake(&self) -> tokio::sync::watch::Receiver<u64> {
        self.watcher_wake.subscribe()
    }

    pub(crate) fn cached_fleet_attention(&self) -> Option<super::model::CachedFleetData> {
        self.state.lock().ok().and_then(|state| state.fleet.clone())
    }

    #[cfg(test)]
    pub(crate) fn subscribe(
        &self,
        channels: [bool; 4],
    ) -> (EventSubscription<'_>, super::model::InitialSnapshot) {
        let queue = std::sync::Arc::new((
            std::sync::Mutex::new(super::model::SubscriberQueue::default()),
            std::sync::Condvar::new(),
        ));
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let id = state.next_sub_id;
        state.next_sub_id = state.next_sub_id.saturating_add(1);
        state.subscribers.push(super::model::SubscriberHandle {
            id,
            channels,
            queue: std::sync::Arc::clone(&queue),
        });
        let snapshot = super::model::InitialSnapshot {
            ci_version: state.ci_version,
            fleet_version: state.fleet.as_ref().and_then(|f| f.version.clone()),
            events: collect_initial_events(&state, channels),
        };
        (
            EventSubscription {
                id,
                hub: self,
                queue,
            },
            snapshot,
        )
    }

    fn dispatch_locked(&self, _state: &mut EventHubState, event: super::model::BroadcastEvent) {
        #[cfg(test)]
        {
            let ch = event.channel_index();
            _state.subscribers.retain(|sub| {
                let Ok(mut q) = sub.queue.0.lock() else {
                    return false;
                };
                if q.closed {
                    return false;
                }
                if sub.channels.get(ch).copied().unwrap_or(false) {
                    if q.events.len() >= super::model::MAX_SSE_SUBSCRIBER_QUEUE {
                        if let Some(pos) = q.events.iter().position(|old| old.channel_index() == ch)
                        {
                            q.events.remove(pos);
                        } else {
                            q.events.pop_front();
                        }
                    }
                    q.events.push_back(event.clone());
                    sub.queue.1.notify_one();
                }
                true
            });
        }
        let _notified = self.async_hub.publish(event);
    }

    #[cfg(test)]
    pub(crate) fn publish_ci(&self, version: u64, data: Vec<u8>) -> bool {
        self.publish_ci_shared(version, std::sync::Arc::new(data))
    }

    /// Publish an already shared CI snapshot without copying its bytes.
    pub(crate) fn publish_ci_shared(&self, version: u64, data: std::sync::Arc<Vec<u8>>) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.ci_snapshot.is_some() && state.ci_version == version {
            return false;
        }
        state.ci_version = version;
        state.ci_snapshot = Some(std::sync::Arc::clone(&data));
        self.dispatch_locked(&mut state, super::model::BroadcastEvent::Ci { data });
        true
    }

    pub(crate) fn publish_fleet_available(&self, cached: super::model::CachedFleetData) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let is_same = state.fleet.as_ref().is_some_and(|prev| {
            prev.available
                && prev.version.is_some()
                && prev.version == cached.version
                && prev.head_rv == cached.head_rv
        });
        if is_same {
            return false;
        }
        let Some(version) = cached.version.clone() else {
            return false;
        };
        let Some(data) = cached.snapshot_bytes.clone() else {
            return false;
        };
        state.fleet = Some(cached);
        self.dispatch_locked(
            &mut state,
            super::model::BroadcastEvent::Fleet { version, data },
        );
        true
    }

    pub(crate) fn publish_fleet_unavailable(&self) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.fleet.as_ref().is_some_and(|prev| !prev.available) {
            return false;
        }
        let data = std::sync::Arc::new(
            serde_json::json!({
                "unavailable": true,
                "error": "fleet_unavailable",
            })
            .to_string()
            .into_bytes(),
        );
        state.fleet = Some(super::model::CachedFleetData {
            available: false,
            version: None,
            head_rv: None,
            snapshot_bytes: Some(std::sync::Arc::clone(&data)),
            claims_bytes: None,
            decisions_bytes: None,
            attempts_bytes: None,
        });
        self.dispatch_locked(
            &mut state,
            super::model::BroadcastEvent::FleetUnavailable { data },
        );
        true
    }

    fn publish_deduped(
        &self,
        key: String,
        data: Vec<u8>,
        slot: impl FnOnce(
            &mut EventHubState,
        ) -> (&mut Option<String>, &mut Option<std::sync::Arc<Vec<u8>>>),
        make_event: impl FnOnce(std::sync::Arc<Vec<u8>>) -> super::model::BroadcastEvent,
    ) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let (stored_key, stored_event) = slot(&mut state);
        if stored_key.as_deref() == Some(key.as_str()) {
            return false;
        }
        let arc = std::sync::Arc::new(data);
        *stored_key = Some(key);
        *stored_event = Some(std::sync::Arc::clone(&arc));
        self.dispatch_locked(&mut state, make_event(arc));
        true
    }

    pub(crate) fn publish_cairn(&self, version: String, data: Vec<u8>) -> bool {
        self.publish_deduped(
            version,
            data,
            |state| (&mut state.cairn_version, &mut state.cairn_event),
            |data| super::model::BroadcastEvent::Cairn { data },
        )
    }

    pub(crate) fn publish_attention(&self, digest: String, data: Vec<u8>) -> bool {
        self.publish_deduped(
            digest,
            data,
            |state| (&mut state.attention_digest, &mut state.attention_event),
            |data| super::model::BroadcastEvent::Attention { data },
        )
    }

    pub(crate) fn publish_repositories(&self, _version: String, data: Vec<u8>) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let arc = std::sync::Arc::new(data);
        self.dispatch_locked(
            &mut state,
            super::model::BroadcastEvent::Repositories { data: arc },
        );
    }
}
