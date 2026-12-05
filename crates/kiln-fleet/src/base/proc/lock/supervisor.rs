enum RenewOutcome {
    Continue,
    Abort(i32),
}

struct LoopContext<'a> {
    client: &'a crate::client::ApiClient,
    spec: &'a super::HoldSpec,
    clock: &'a dyn super::HoldClock,
    signals: &'a super::HoldSignals,
    claim_id: &'a str,
    lease_ms: u64,
    clock_anchor: Option<(u64, u64)>,
}

/// Acquire a fleet claim, run the wrapped command while renewing, and release on exit or signal.
#[must_use]
pub fn run(client: &crate::client::ApiClient, spec: &super::HoldSpec) -> i32 {
    let (signals, _guard) = match super::HoldSignals::register() {
        Ok(registered) => registered,
        Err(error) => {
            super::acquire::write_stderr(&serde_json::json!({ "error": error }));
            return super::EXIT_REFUSED;
        }
    };
    run_with(client, spec, &super::SystemClock, &signals)
}

/// Run [`run`] with injectable clock and signal flags.
#[must_use]
pub fn run_with(
    client: &crate::client::ApiClient,
    spec: &super::HoldSpec,
    clock: &dyn super::HoldClock,
    signals: &super::HoldSignals,
) -> i32 {
    let Some((program, args)) = spec.command.split_first() else {
        super::acquire::write_stderr(
            &serde_json::json!({ "error": "hold requires a command after --" }),
        );
        return super::EXIT_REFUSED;
    };
    let acquire_now = clock.now_ms();
    let lease_ms = spec.lease_minutes.saturating_mul(super::MS_PER_MINUTE);
    let lease = match super::acquire::acquire_claim(client, spec, acquire_now, lease_ms) {
        Ok(lease) => lease,
        Err(code) => return code,
    };
    let acquire_after = clock.now_ms();
    let mut schedule = kiln_fleet_core::renewal::RenewalSchedule::new(
        acquire_now,
        acquire_after,
        lease_ms,
        lease.expires_ms,
        lease.fence,
    );
    if let Some((sig_name, exit_code)) = super::posix::check_signal(signals) {
        let note = format!("signal {sig_name}");
        release_claim(client, &lease.claim_id, schedule.fence, &note);
        return exit_code;
    }
    let mut child = match spawn_child(program, args) {
        Ok(child) => child,
        Err(error) => {
            super::acquire::write_stderr(
                &serde_json::json!({ "error": format!("cannot start {program}: {error}") }),
            );
            release_claim(client, &lease.claim_id, schedule.fence, "spawn failed");
            return super::EXIT_REFUSED;
        }
    };
    let ctx = LoopContext {
        client,
        spec,
        clock,
        signals,
        claim_id: &lease.claim_id,
        lease_ms,
        clock_anchor: lease.clock_anchor,
    };
    run_supervise_loop(&ctx, &mut schedule, &mut child)
}

fn spawn_child(program: &str, args: &[String]) -> std::io::Result<std::process::Child> {
    let mut command = std::process::Command::new(program);
    command
        .args(args)
        .stdin(std::process::Stdio::inherit())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::inherit());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }
    command.spawn()
}

fn run_supervise_loop(
    ctx: &LoopContext<'_>,
    schedule: &mut kiln_fleet_core::renewal::RenewalSchedule,
    child: &mut std::process::Child,
) -> i32 {
    loop {
        if let Some((sig_name, exit_code)) = super::posix::check_signal(ctx.signals) {
            super::posix::terminate_child(child);
            let note = format!("signal {sig_name}");
            release_claim(ctx.client, ctx.claim_id, schedule.fence, &note);
            return exit_code;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                let (exit_code, note) = super::posix::exit_outcome(status);
                release_claim(ctx.client, ctx.claim_id, schedule.fence, &note);
                return exit_code;
            }
            Ok(None) => {}
            Err(error) => {
                crate::log::warn(
                    "hold.wait_failed",
                    serde_json::json!({ "claim": ctx.claim_id, "error": error.to_string() }),
                );
                release_claim(ctx.client, ctx.claim_id, schedule.fence, "wait failed");
                return super::EXIT_REFUSED;
            }
        }
        if let RenewOutcome::Abort(code) = maybe_renew(ctx, schedule, child) {
            return code;
        }
        let remaining = schedule.time_until_next_renew_ms(ctx.clock.now_ms());
        let sleep_for = super::POLL_INTERVAL_MS.min(remaining.max(1));
        ctx.clock.sleep_ms(sleep_for);
    }
}

fn maybe_renew(
    ctx: &LoopContext<'_>,
    schedule: &mut kiln_fleet_core::renewal::RenewalSchedule,
    child: &mut std::process::Child,
) -> RenewOutcome {
    let now = ctx.clock.now_ms();
    if schedule.is_expired(now) {
        let _action = schedule.record_fatal_conflict();
        let detail = serde_json::json!({
            "error": "claim lease expired before renewal completed",
            "expires_ms": schedule.expires_ms,
            "now_ms": now,
        });
        crate::log::warn(
            "hold.renew_expired",
            serde_json::json!({ "claim": ctx.claim_id, "detail": detail }),
        );
        super::acquire::write_stderr(&detail);
        super::posix::terminate_child(child);
        return RenewOutcome::Abort(super::EXIT_REFUSED);
    }
    if !schedule.should_renew(now) {
        return RenewOutcome::Continue;
    }
    let path = format!("/v1/claims/{}/renew", ctx.claim_id);
    let body = serde_json::json!({
        "fence": schedule.fence,
        "lease_minutes": ctx.spec.lease_minutes,
    });
    let response = ctx.client.request("POST", &path, Some(&body));
    let now_after = ctx.clock.now_ms();
    match response {
        Ok((status, value)) if (200..300).contains(&status) => {
            let new_fence = value
                .pointer("/claim/fence")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(schedule.fence);
            let local_deadline_ms = now.saturating_add(ctx.lease_ms);
            let new_expires_ms = value
                .pointer("/claim/expires_ms")
                .and_then(serde_json::Value::as_u64)
                .map_or(local_deadline_ms, |server_expires| {
                    let mapped_expires = match ctx.clock_anchor {
                        Some((server_origin, local_origin)) => local_origin
                            .saturating_add(server_expires.saturating_sub(server_origin)),
                        None => server_expires,
                    };
                    mapped_expires.min(local_deadline_ms)
                });
            schedule.record_renewed(now, now_after, new_fence, new_expires_ms);
            RenewOutcome::Continue
        }
        Ok((status, value)) if (400..500).contains(&status) => {
            let _action = schedule.record_fatal_conflict();
            super::acquire::write_stderr(
                &serde_json::json!({ "status": status, "response": value }),
            );
            super::posix::terminate_child(child);
            RenewOutcome::Abort(super::EXIT_REFUSED)
        }
        Ok((status, value)) => handle_transient_renew(
            ctx.claim_id,
            schedule,
            now_after,
            child,
            serde_json::json!({ "status": status, "response": value }),
        ),
        Err(error) => handle_transient_renew(
            ctx.claim_id,
            schedule,
            now_after,
            child,
            serde_json::json!({ "error": error }),
        ),
    }
}

fn handle_transient_renew(
    claim_id: &str,
    schedule: &mut kiln_fleet_core::renewal::RenewalSchedule,
    now_after: u64,
    child: &mut std::process::Child,
    detail: serde_json::Value,
) -> RenewOutcome {
    match schedule.record_transient_error(now_after) {
        kiln_fleet_core::renewal::RenewalAction::Expired
        | kiln_fleet_core::renewal::RenewalAction::Stopped => {
            crate::log::warn(
                "hold.renew_expired_unreachable",
                serde_json::json!({ "claim": claim_id, "detail": detail }),
            );
            super::acquire::write_stderr(&detail);
            super::posix::terminate_child(child);
            RenewOutcome::Abort(super::EXIT_REFUSED)
        }
        kiln_fleet_core::renewal::RenewalAction::WaitUntilMs(_)
        | kiln_fleet_core::renewal::RenewalAction::RetryAfterMs(_) => {
            crate::log::warn(
                "hold.renew_unreachable",
                serde_json::json!({
                    "claim": claim_id,
                    "detail": detail,
                    "expires_ms": schedule.expires_ms,
                }),
            );
            RenewOutcome::Continue
        }
    }
}

fn release_claim(client: &crate::client::ApiClient, claim_id: &str, fence: u64, note: &str) {
    let path = format!("/v1/claims/{claim_id}/release");
    let body = serde_json::json!({ "fence": fence, "note": note });
    match client.request("POST", &path, Some(&body)) {
        Ok((status, _)) if (200..300).contains(&status) => {}
        Ok((status, value)) => crate::log::warn(
            "hold.release_refused",
            serde_json::json!({ "claim": claim_id, "status": status, "response": value }),
        ),
        Err(error) => crate::log::warn(
            "hold.release_failed",
            serde_json::json!({ "claim": claim_id, "error": error }),
        ),
    }
}
