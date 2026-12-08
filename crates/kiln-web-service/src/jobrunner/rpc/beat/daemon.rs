use fs2::FileExt;

const SESSION_RANDOM_BYTES: usize = 32;
const SLEEP_STEP_MS: u64 = 25;
const MAX_SLEEP_STEPS: usize = 2048;

struct SessionContext<'a> {
    profile: &'a crate::jobrunner::exec::cfg::WorkerProfile,
    heartbeat: &'a super::model::HeartbeatProfile,
    service: &'a crate::jobrunner::rpc::ServiceClient,
    session_id: String,
    session_started_at_ms: u64,
}

fn generate_session_id() -> Result<String, String> {
    let mut random = [0u8; SESSION_RANDOM_BYTES];
    crate::host::fill_random(&mut random).map_err(|_| "worker session randomness unavailable")?;
    Ok(random
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>())
}

fn send_one(
    ctx: &SessionContext<'_>,
    sequence: u64,
    clock: &crate::host::Clock,
) -> Result<(), String> {
    let (observed_slots, active_slots) = super::model::capacity(ctx.profile)?;
    let body = serde_json::json!({
        "schema": "kiln.worker-heartbeat.v1",
        "worker_id": ctx.heartbeat.worker_id,
        "project_id": ctx.profile.project_id,
        "target_id": ctx.heartbeat.target_id,
        "session_id": ctx.session_id,
        "session_started_at_ms": ctx.session_started_at_ms,
        "sequence": sequence,
        "sent_at_ms": clock.wall_ms(),
        "ttl_ms": ctx.heartbeat.ttl_ms,
        "observed_slots": observed_slots,
        "active_slots": active_slots
    });
    let authorization = ctx.service.authorization_for(
        "worker:heartbeat",
        crate::auth::capability::WorkerAbility::Heartbeat,
    )?;
    let response = ctx
        .service
        .client
        .post(format!("{}/api/workers/heartbeat", ctx.service.origin))
        .header(reqwest::header::AUTHORIZATION, authorization)
        .header(reqwest::header::ORIGIN, ctx.service.origin.as_str())
        .json(&body)
        .send();
    if let Ok(response) = response {
        // The status is the entire acknowledgement contract; no response
        // body is needed. A policy/identity HTTP rejection is terminal,
        // unlike unavailable transport, which leaves the daemon observing.
        if !response.status().is_success() {
            return Err("worker service rejected heartbeat".into());
        }
    }
    Ok(())
}

fn sleep_interval(
    cancellation: &std::sync::atomic::AtomicBool,
    interval_ms: u64,
    clock: &crate::host::Clock,
) {
    let deadline_ms = clock.mono_ms().saturating_add(interval_ms);
    for _ in 0..MAX_SLEEP_STEPS {
        if cancellation.load(std::sync::atomic::Ordering::Acquire) {
            return;
        }
        let remaining_ms = deadline_ms.saturating_sub(clock.mono_ms());
        if remaining_ms == 0 {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(
            SLEEP_STEP_MS.min(remaining_ms),
        ));
    }
}

pub(super) fn run_with_clock(
    profile: &crate::jobrunner::exec::cfg::WorkerProfile,
    cancellation: &std::sync::atomic::AtomicBool,
    clock: &crate::host::Clock,
) -> Result<(), String> {
    profile.admit()?;
    let heartbeat = profile
        .heartbeat
        .as_ref()
        .ok_or("worker heartbeat not configured")?;
    if let Some(policy) = &profile.execution {
        crate::execution::preflight(policy)?;
    }
    let service = crate::jobrunner::rpc::ServiceClient::new_with_clock(profile, clock.clone())?;
    let (root, _) = super::model::ledger(profile)?.ok_or("worker heartbeat not configured")?;
    let owner = super::model::private_file(&root.join("heartbeat.lock"))?;
    owner
        .try_lock_exclusive()
        .map_err(|_| "worker heartbeat already has an owner")?;
    let ctx = SessionContext {
        profile,
        heartbeat,
        service: &service,
        session_id: generate_session_id()?,
        session_started_at_ms: clock.wall_ms(),
    };
    // Each attempt is a new replaceable observation. A lost response may
    // already have committed; never reuse its sequence with different facts.
    for sequence in 0..u64::MAX {
        if cancellation.load(std::sync::atomic::Ordering::Acquire) {
            return Ok(());
        }
        send_one(&ctx, sequence, clock)?;
        sleep_interval(cancellation, heartbeat.interval_ms, clock);
    }
    Err("worker heartbeat sequence exhausted".into())
}

fn register_signals(
    cancelled: &std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Option<[Option<signal_hook::SigId>; 2]> {
    let mut signals = [None, None];
    for (slot, signal) in signals
        .iter_mut()
        .zip([signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM])
    {
        match signal_hook::flag::register(signal, cancelled.clone()) {
            Ok(id) => *slot = Some(id),
            Err(_) => {
                unregister_signals(signals);
                return None;
            }
        }
    }
    Some(signals)
}

fn unregister_signals(signals: [Option<signal_hook::SigId>; 2]) {
    for id in signals.into_iter().flatten() {
        signal_hook::low_level::unregister(id);
    }
}

pub fn cli_main(mut arguments: impl Iterator<Item = String>) -> i32 {
    let parsed = (
        arguments.next(),
        arguments.next(),
        arguments.next(),
        arguments.next(),
        arguments.next(),
    );
    let (Some(flag_a), Some(path), Some(flag_b), Some(identity), None) = parsed else {
        return 2;
    };
    if flag_a != "--profile" || flag_b != "--identity" {
        return 2;
    }
    let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let Some(signals) = register_signals(&cancelled) else {
        return 1;
    };
    let clock = crate::host::clock();
    let result = crate::worker::load_profile(std::path::Path::new(&path), &identity)
        .and_then(|profile| run_with_clock(&profile, &cancelled, &clock));
    unregister_signals(signals);
    match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("kiln worker: {error}");
            1
        }
    }
}
