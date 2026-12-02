//! Shared broker managing at most one `hc attach --observe` subprocess per watched pane.

use std::io::Read;

/// Shared broker managing at most one `hc attach --observe` subprocess per
/// actively watched `(machine, pane_id)`.
#[derive(Debug)]
pub struct PaneStreamBroker {
    rooms: super::session::RoomMap,
    next_room_id: std::sync::atomic::AtomicU64,
}

impl Default for PaneStreamBroker {
    fn default() -> Self {
        Self::new()
    }
}

impl PaneStreamBroker {
    /// Create a new empty [`PaneStreamBroker`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            rooms: std::sync::Arc::new(std::sync::Mutex::new(std::collections::BTreeMap::new())),
            next_room_id: std::sync::atomic::AtomicU64::new(1),
        }
    }

    /// Number of currently active shared pane stream rooms.
    #[must_use]
    pub fn active_stream_count(&self) -> u64 {
        self.rooms.lock().map_or(0, |guard| {
            guard.keys().fold(0_u64, |acc, _| acc.saturating_add(1))
        })
    }

    /// Subscribe to the live byte stream for `(machine, pane_id)` under the shared
    /// `"all"` connection.
    ///
    /// # Errors
    /// Returns a diagnostic reason suitable for an SSE `fallback` event when
    /// capacity is exhausted or spawning the subprocess fails.
    pub fn subscribe(
        &self,
        machine: &str,
        pane_id: &str,
        spec: &super::session::PaneAttachSpec,
    ) -> Result<super::session::PaneStreamSubscription, String> {
        self.subscribe_for(
            kiln_fleet_core::wire_types::HC_CONNECTION_ALL_ID,
            machine,
            pane_id,
            spec,
        )
    }

    /// Subscribe to the live byte stream for `(connection_id, machine, pane_id)`,
    /// reusing an active shared subprocess for that exact connection + pane when
    /// present or spawning one bounded `hc attach` reader thread otherwise.
    ///
    /// # Errors
    /// Returns a diagnostic reason suitable for an SSE `fallback` event when
    /// capacity is exhausted or spawning the subprocess fails.
    pub fn subscribe_for(
        &self,
        connection_id: &str,
        machine: &str,
        pane_id: &str,
        spec: &super::session::PaneAttachSpec,
    ) -> Result<super::session::PaneStreamSubscription, String> {
        let key = (
            connection_id.to_owned(),
            machine.to_owned(),
            pane_id.to_owned(),
        );
        let (room, stdout) = self.acquire_or_create_room(&key, spec)?;
        let Some(stdout) = stdout else {
            return Ok(room);
        };
        let room_id = room.room_id;
        let room_for_thread = std::sync::Arc::clone(&room.room);
        let rooms_for_thread = std::sync::Arc::clone(&self.rooms);
        let key_for_thread = key.clone();
        let spawn_thread = std::thread::Builder::new()
            .name(format!("kiln-pane-stream-{room_id}"))
            .spawn(move || {
                run_stream_reader(stdout, &room_for_thread, &rooms_for_thread, &key_for_thread);
            });
        if let Err(error) = spawn_thread {
            room.room.kill_child();
            remove_room_if_matching(&self.rooms, &key, room_id);
            return Err(format!("cannot spawn pane stream reader thread: {error}"));
        }
        Ok(room)
    }

    fn acquire_or_create_room(
        &self,
        key: &super::session::RoomKey,
        spec: &super::session::PaneAttachSpec,
    ) -> Result<
        (
            super::session::PaneStreamSubscription,
            Option<std::process::ChildStdout>,
        ),
        String,
    > {
        let mut rooms_guard = self
            .rooms
            .lock()
            .map_err(|_| "pane stream broker lock is poisoned".to_owned())?;

        if let Some(existing) = rooms_guard.get(key).cloned() {
            if let Some(sub) = try_join_existing_room(key, &existing, &self.rooms)? {
                return Ok((sub, None));
            }
            rooms_guard.remove(key);
        }

        if rooms_guard.len() >= super::session::MAX_ACTIVE_PANE_STREAMS {
            return Err(format!(
                "pane stream broker is at capacity ({} active streams)",
                super::session::MAX_ACTIVE_PANE_STREAMS
            ));
        }

        let (child, stdout) = spawn_stream_child(spec)?;
        let room_id = self
            .next_room_id
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        let (tx, rx) =
            tokio::sync::broadcast::channel(super::session::PANE_STREAM_BROADCAST_CAPACITY);
        let room = std::sync::Arc::new(super::session::StreamRoom {
            id: room_id,
            subscribers: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1)),
            stopped: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            child: std::sync::Arc::new(std::sync::Mutex::new(Some(child))),
            ring: std::sync::Arc::new(std::sync::Mutex::new(super::session::ChunkRing::default())),
            tx,
        });
        rooms_guard.insert(key.clone(), std::sync::Arc::clone(&room));
        let subscription = super::session::PaneStreamSubscription {
            key: key.clone(),
            room_id,
            replay: std::collections::VecDeque::new(),
            last_replayed_seq: 0,
            fallback_reason: None,
            rx,
            room,
            rooms: std::sync::Arc::clone(&self.rooms),
        };
        Ok((subscription, Some(stdout)))
    }
}

fn try_join_existing_room(
    key: &super::session::RoomKey,
    existing: &std::sync::Arc<super::session::StreamRoom>,
    rooms: &super::session::RoomMap,
) -> Result<Option<super::session::PaneStreamSubscription>, String> {
    let ring_guard = existing
        .ring
        .lock()
        .map_err(|_| "pane stream ring lock is poisoned".to_owned())?;
    if ring_guard.closed || existing.stopped.load(std::sync::atomic::Ordering::Acquire) {
        return Ok(None);
    }
    existing
        .subscribers
        .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    let replay_vec = ring_guard.snapshot();
    let last_replayed_seq = replay_vec.last().map_or(0, |(seq, _)| *seq);
    let fallback_reason = ring_guard.fallback_reason.clone();
    let rx = existing.tx.subscribe();
    Ok(Some(super::session::PaneStreamSubscription {
        key: key.clone(),
        room_id: existing.id,
        replay: std::collections::VecDeque::from(replay_vec),
        last_replayed_seq,
        fallback_reason,
        rx,
        room: std::sync::Arc::clone(existing),
        rooms: std::sync::Arc::clone(rooms),
    }))
}

fn spawn_stream_child(
    spec: &super::session::PaneAttachSpec,
) -> Result<(std::process::Child, std::process::ChildStdout), String> {
    let mut command = std::process::Command::new(&spec.executable);
    command
        .args(&spec.args)
        .env_clear()
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    for (env_key, env_val) in &spec.env {
        command.env(env_key, env_val);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("cannot start pane stream process: {error}"))?;
    let Some(stdout) = child.stdout.take() else {
        super::session::reap_child(&mut child);
        return Err("pane stream subprocess had no stdout pipe".to_owned());
    };
    Ok((child, stdout))
}

fn run_stream_reader(
    mut stdout: std::process::ChildStdout,
    room: &super::session::StreamRoom,
    rooms: &super::session::RoomMap,
    key: &super::session::RoomKey,
) {
    let mut buf = [0_u8; super::session::PANE_STREAM_READ_CHUNK_BYTES];
    let mut has_emitted_any = false;
    loop {
        match stdout.read(&mut buf) {
            Ok(0) => break,
            Ok(read_len) => {
                let Some(slice) = buf.get(..read_len) else {
                    break;
                };
                let data = slice.to_vec();
                has_emitted_any = true;
                let seq = if let Ok(mut ring) = room.ring.lock() {
                    ring.push(data.clone())
                } else {
                    break;
                };
                if room
                    .tx
                    .send(super::session::PaneStreamEvent::Chunk { seq, data })
                    .is_err()
                {
                    // All current receivers dropped; ring retains chunk for late joiners until stop.
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
        if room.stopped.load(std::sync::atomic::Ordering::Acquire) {
            break;
        }
    }
    finish_stream_room(room, rooms, key, has_emitted_any);
}

fn finish_stream_room(
    room: &super::session::StreamRoom,
    rooms: &super::session::RoomMap,
    key: &super::session::RoomKey,
    has_emitted_any: bool,
) {
    if let Ok(mut guard) = room.child.lock()
        && let Some(mut child) = guard.take()
    {
        super::session::reap_child(&mut child);
    }
    let was_stopped = room.stopped.load(std::sync::atomic::Ordering::Acquire);
    if let Ok(mut ring) = room.ring.lock() {
        ring.closed = true;
        if !was_stopped && !has_emitted_any {
            ring.fallback_reason =
                Some("pane stream exited before producing terminal output".to_owned());
        }
    }
    let terminal_event = if !was_stopped && !has_emitted_any {
        super::session::PaneStreamEvent::Fallback {
            reason: "pane stream exited before producing terminal output".to_owned(),
        }
    } else {
        super::session::PaneStreamEvent::Closed
    };
    if room.tx.send(terminal_event).is_err() {
        // No active receivers remain for terminal notification.
    }
    remove_room_if_matching(rooms, key, room.id);
}

fn remove_room_if_matching(
    rooms: &super::session::RoomMap,
    key: &super::session::RoomKey,
    room_id: u64,
) {
    if let Ok(mut map) = rooms.lock()
        && map.get(key).is_some_and(|existing| existing.id == room_id)
    {
        map.remove(key);
    }
}
