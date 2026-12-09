use std::io::Read;

const READ_BYTES: usize = 8192;
const INITIAL_FLUSH_INTERVAL_MS: u64 = 100;
const STEADY_FLUSH_INTERVAL_MS: u64 = 5_000;
const READ_INTERVAL_MS: u64 = 20;
const READ_INTERVAL: std::time::Duration = std::time::Duration::from_millis(READ_INTERVAL_MS);

struct DrainState {
    retained: usize,
    pending: Vec<u8>,
    last_flush_ms: u64,
    idle_ms: u64,
    teardown_started_ms: Option<u64>,
    teardown_idle_ms: u64,
    has_sent: bool,
}

fn accept_socket(
    listener: &std::os::unix::net::UnixListener,
    done: &std::sync::atomic::AtomicBool,
) -> Result<std::os::unix::net::UnixStream, String> {
    loop {
        match listener.accept() {
            Ok((socket, _)) => return Ok(socket),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if done.load(std::sync::atomic::Ordering::Acquire) {
                    return Err("worker stream helper did not connect".into());
                }
                std::thread::sleep(READ_INTERVAL);
            }
            Err(_) => return Err("worker stream accept failed".into()),
        }
    }
}

fn send_chunk(
    sender: &std::sync::mpsc::SyncSender<super::Chunk>,
    stream: super::Stream,
    bytes: Vec<u8>,
    is_truncated: bool,
    clock: &crate::host::Clock,
) -> Result<u64, String> {
    let started_ms = clock.mono_ms();
    sender
        .send(super::Chunk {
            stream,
            bytes,
            truncated: is_truncated,
        })
        .map_err(|_| "worker log uploader stopped".to_owned())?;
    Ok(clock.mono_ms().saturating_sub(started_ms))
}

fn flush_pending(
    spec: &super::ReadSpec<'_>,
    state: &mut DrainState,
    sender: &std::sync::mpsc::SyncSender<super::Chunk>,
    is_truncated: bool,
) -> Result<(), String> {
    let bytes = std::mem::take(&mut state.pending);
    let blocked_ms = send_chunk(sender, spec.stream, bytes, is_truncated, &spec.clock)?;
    // Waiting for bounded ingress is not a leaked-writer timeout.
    if let Some(started_ms) = &mut state.teardown_started_ms {
        *started_ms = started_ms.saturating_add(blocked_ms);
    }
    state.has_sent = true;
    state.last_flush_ms = spec.clock.mono_ms();
    state.idle_ms = 0;
    Ok(())
}

fn push_retained(
    spec: &super::ReadSpec<'_>,
    state: &mut DrainState,
    sender: &std::sync::mpsc::SyncSender<super::Chunk>,
    mut bytes: &[u8],
) -> Result<(), String> {
    while !bytes.is_empty() {
        let available = spec
            .chunk_bytes
            .checked_sub(state.pending.len())
            .filter(|available| *available > 0)
            .ok_or("worker stream pending chunk bound invalid")?;
        let take = bytes.len().min(available);
        let (next, remaining) = bytes
            .split_at_checked(take)
            .ok_or("worker stream chunk split out of bounds")?;
        state.pending.extend_from_slice(next);
        bytes = remaining;
        if state.pending.len() == spec.chunk_bytes {
            flush_pending(spec, state, sender, false)?;
        }
    }
    Ok(())
}

fn poll_once(
    socket: &mut std::os::unix::net::UnixStream,
    buffer: &mut [u8; READ_BYTES],
) -> Result<Option<usize>, String> {
    match socket.read(buffer) {
        Ok(0) => Ok(None),
        Ok(count) => Ok(Some(count)),
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::WouldBlock
                    | std::io::ErrorKind::TimedOut
                    | std::io::ErrorKind::Interrupted
            ) =>
        {
            Ok(Some(0))
        }
        Err(_) => Err("worker stream read failed".into()),
    }
}

fn check_teardown(
    spec: &super::ReadSpec<'_>,
    state: &mut DrainState,
    is_idle: bool,
) -> Result<(), String> {
    if !spec.done.load(std::sync::atomic::Ordering::Acquire) {
        return Ok(());
    }
    let started_ms = *state
        .teardown_started_ms
        .get_or_insert_with(|| spec.clock.mono_ms());
    if is_idle {
        state.teardown_idle_ms = state.teardown_idle_ms.saturating_add(READ_INTERVAL_MS);
    }
    let elapsed_ms = spec
        .clock
        .mono_ms()
        .saturating_sub(started_ms)
        .max(state.teardown_idle_ms);
    if elapsed_ms > spec.teardown_ms {
        return Err("worker stream did not close after process teardown".into());
    }
    Ok(())
}

pub(super) fn drain(
    spec: &super::ReadSpec<'_>,
    sender: std::sync::mpsc::SyncSender<super::Chunk>,
) -> Result<bounded_exec_core::CapturedOutput, String> {
    if spec.chunk_bytes == 0 {
        return Err("worker log chunk bound invalid".into());
    }
    let mut socket = accept_socket(spec.listener, spec.done)?;
    socket
        .set_read_timeout(Some(READ_INTERVAL))
        .map_err(|_| "worker stream timeout failed")?;
    let mut buffer = [0u8; READ_BYTES];
    let mut capture = bounded_exec_core::CaptureAccumulator::new(spec.limit);
    let mut state = DrainState {
        retained: 0,
        pending: Vec::with_capacity(spec.chunk_bytes),
        last_flush_ms: spec.clock.mono_ms(),
        idle_ms: 0,
        teardown_started_ms: None,
        teardown_idle_ms: 0,
        has_sent: false,
    };
    while let Some(count) = poll_once(&mut socket, &mut buffer)? {
        check_teardown(spec, &mut state, count == 0)?;
        if count == 0 {
            state.idle_ms = state.idle_ms.saturating_add(READ_INTERVAL_MS);
        }
        let observed = buffer
            .get(..count)
            .ok_or("worker stream read count exceeds buffer")?;
        capture
            .observe(observed)
            .map_err(|_| "worker stream counter overflow")?;
        let keep = count.min(spec.limit.saturating_sub(state.retained));
        state.retained += keep;
        let bytes = observed
            .get(..keep)
            .ok_or("worker stream retained prefix exceeds read")?;
        push_retained(spec, &mut state, &sender, bytes)?;
        let elapsed_ms = spec
            .clock
            .mono_ms()
            .saturating_sub(state.last_flush_ms)
            .max(state.idle_ms);
        let flush_interval_ms = if state.has_sent {
            STEADY_FLUSH_INTERVAL_MS
        } else {
            INITIAL_FLUSH_INTERVAL_MS
        };
        if !state.pending.is_empty() && elapsed_ms >= flush_interval_ms {
            flush_pending(spec, &mut state, &sender, false)?;
        }
    }
    let output = capture.finish();
    // A stream needs an explicit empty record if no bytes were sent, and an
    // explicit truncation marker even if the retained prefix already flushed.
    if !state.pending.is_empty() || !state.has_sent || output.truncated {
        flush_pending(spec, &mut state, &sender, output.truncated)?;
    }
    Ok(output)
}
