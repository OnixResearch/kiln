//! Shared PTY stream room state, ring buffer, attach spec, and subscriber handle.

/// Bounded ring buffer of recent terminal bytes retained per active stream (64 KiB).
pub const PANE_STREAM_RING_BYTES: usize = 64 * 1_024;
/// Bounded broadcast channel depth per active pane stream room.
pub const PANE_STREAM_BROADCAST_CAPACITY: usize = 128;
/// Read chunk size from the shared `hc attach` stdout pipe.
pub const PANE_STREAM_READ_CHUNK_BYTES: usize = 4_096;
/// Default scrollback history lines passed to `hc attach --observe --history`.
pub const PANE_STREAM_DEFAULT_HISTORY: u32 = 500;
/// Maximum scrollback history lines accepted by `GET /v1/machines/{m}/windows/{p}/stream`.
pub const PANE_STREAM_MAX_HISTORY: u32 = 5_000;
/// Keepalive comment interval for live pane SSE streams (seconds).
pub const PANE_STREAM_KEEPALIVE_SECS: u64 = 15;
/// Upper bound on concurrently active brokered pane stream subprocesses.
pub const MAX_ACTIVE_PANE_STREAMS: usize = 64;

const _: () = {
    assert!(PANE_STREAM_RING_BYTES >= PANE_STREAM_READ_CHUNK_BYTES);
    assert!(PANE_STREAM_BROADCAST_CAPACITY > 0);
    assert!(PANE_STREAM_DEFAULT_HISTORY <= PANE_STREAM_MAX_HISTORY);
    assert!(MAX_ACTIVE_PANE_STREAMS > 0);
};

/// Subprocess command specification for attaching to one `hc` pane in observe mode.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaneAttachSpec {
    pub executable: std::path::PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// Build the exact `hc attach --observe --history <N> <addr>` command for `(machine, pane_id)`.
///
/// # Errors
/// Returns a diagnostic when the inventory uses the legacy `herdr` backend or
/// does not define `machine`.
pub fn build_hc_attach_spec(
    inventory: &kiln_adapter_herdr::HerdrInventory,
    machine: &str,
    pane_id: &str,
    history: u32,
) -> Result<PaneAttachSpec, String> {
    let backend = inventory.effective_backend();
    if !matches!(
        backend,
        kiln_adapter_herdr::HerdrBackend::Hc | kiln_adapter_herdr::HerdrBackend::Rex
    ) {
        return Err(
            "live PTY streaming requires the Herdr Core (hc) or Rex backend".to_owned(),
        );
    }
    let host = inventory
        .machine(machine)
        .ok_or_else(|| format!("host `{machine}` is not present in Herdr inventory"))?;
    let args = match backend {
        kiln_adapter_herdr::HerdrBackend::Hc => {
            let addr = kiln_adapter_herdr::hc::hc_address(host, pane_id);
            let bounded_history = history.min(PANE_STREAM_MAX_HISTORY);
            vec![
                "attach".to_owned(),
                "--observe".to_owned(),
                "--history".to_owned(),
                bounded_history.to_string(),
                addr,
            ]
        }
        kiln_adapter_herdr::HerdrBackend::Rex => kiln_adapter_herdr::rex::rex_stream_args(host, pane_id),
        kiln_adapter_herdr::HerdrBackend::Herdr => {
            return Err(
                "live PTY streaming requires the Herdr Core (hc) or Rex backend".to_owned(),
            );
        }
    };
    let env = inventory
        .environment
        .entries()
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
    Ok(PaneAttachSpec {
        executable: inventory.executable.clone(),
        args,
        env,
    })
}

/// Live event fanned out to SSE subscribers of a brokered pane stream.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PaneStreamEvent {
    Chunk { seq: u64, data: Vec<u8> },
    Fallback { reason: String },
    Closed,
}

#[derive(Debug, Default)]
pub(super) struct ChunkRing {
    chunks: std::collections::VecDeque<(u64, Vec<u8>)>,
    total_bytes: usize,
    next_seq: u64,
    pub(super) closed: bool,
    pub(super) fallback_reason: Option<String>,
}

impl ChunkRing {
    pub(super) fn push(&mut self, data: Vec<u8>) -> u64 {
        self.next_seq = self.next_seq.saturating_add(1);
        let seq = self.next_seq;
        let len = data.len();
        self.total_bytes = self.total_bytes.saturating_add(len);
        self.chunks.push_back((seq, data));
        while self.total_bytes > PANE_STREAM_RING_BYTES {
            if let Some((_, dropped)) = self.chunks.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(dropped.len());
            } else {
                self.total_bytes = 0;
                break;
            }
        }
        seq
    }

    pub(super) fn snapshot(&self) -> Vec<(u64, Vec<u8>)> {
        self.chunks.iter().cloned().collect()
    }
}

pub(super) fn reap_child(child: &mut std::process::Child) {
    if child.kill().is_ok() && child.wait().is_err() {
        // Child exited before wait completed.
    }
}

#[derive(Debug)]
pub(super) struct StreamRoom {
    pub(super) id: u64,
    pub(super) subscribers: std::sync::Arc<std::sync::atomic::AtomicU64>,
    pub(super) stopped: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(super) child: std::sync::Arc<std::sync::Mutex<Option<std::process::Child>>>,
    pub(super) ring: std::sync::Arc<std::sync::Mutex<ChunkRing>>,
    pub(super) tx: tokio::sync::broadcast::Sender<PaneStreamEvent>,
}

impl StreamRoom {
    pub(super) fn kill_child(&self) {
        self.stopped
            .store(true, std::sync::atomic::Ordering::Release);
        if let Ok(mut guard) = self.child.lock()
            && let Some(mut child) = guard.take()
        {
            reap_child(&mut child);
        }
    }
}

pub(super) type RoomKey = (String, String, String);
pub(super) type RoomMap = std::sync::Arc<
    std::sync::Mutex<std::collections::BTreeMap<RoomKey, std::sync::Arc<StreamRoom>>>,
>;

/// Active subscription to a shared brokered pane stream.
///
/// Dropping the last subscription for a `(connection_id, machine, pane_id)`
/// automatically terminates and reaps the shared `hc attach` child process.
#[derive(Debug)]
pub struct PaneStreamSubscription {
    pub(super) key: RoomKey,
    pub(super) room_id: u64,
    pub(super) replay: std::collections::VecDeque<(u64, Vec<u8>)>,
    pub(super) last_replayed_seq: u64,
    pub(super) fallback_reason: Option<String>,
    pub(super) rx: tokio::sync::broadcast::Receiver<PaneStreamEvent>,
    pub(super) room: std::sync::Arc<StreamRoom>,
    pub(super) rooms: RoomMap,
}

impl PaneStreamSubscription {
    /// Receive the next ordered [`PaneStreamEvent`] (draining any ring-buffer
    /// replay chunks before reading live broadcast frames).
    pub async fn next_event(&mut self) -> Option<PaneStreamEvent> {
        if let Some((seq, data)) = self.replay.pop_front() {
            return Some(PaneStreamEvent::Chunk { seq, data });
        }
        if let Some(reason) = self.fallback_reason.take() {
            return Some(PaneStreamEvent::Fallback { reason });
        }
        loop {
            match self.rx.recv().await {
                Ok(PaneStreamEvent::Chunk { seq, data }) => {
                    if seq <= self.last_replayed_seq {
                        continue;
                    }
                    return Some(PaneStreamEvent::Chunk { seq, data });
                }
                Ok(PaneStreamEvent::Fallback { reason }) => {
                    return Some(PaneStreamEvent::Fallback { reason });
                }
                Ok(PaneStreamEvent::Closed)
                | Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    return None;
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    return Some(PaneStreamEvent::Fallback {
                        reason: "pane stream subscriber lagged; falling back".to_owned(),
                    });
                }
            }
        }
    }

    /// Number of active subscribers currently sharing this room.
    #[must_use]
    pub fn subscriber_count(&self) -> u64 {
        self.room
            .subscribers
            .load(std::sync::atomic::Ordering::Acquire)
    }
}

impl Drop for PaneStreamSubscription {
    fn drop(&mut self) {
        let prev = self
            .room
            .subscribers
            .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        if prev == 1 {
            self.room.kill_child();
            if let Ok(mut map) = self.rooms.lock()
                && map
                    .get(&self.key)
                    .is_some_and(|existing| existing.id == self.room_id)
            {
                map.remove(&self.key);
            }
        }
    }
}
