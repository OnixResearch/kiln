//! Kiln HTTP claims client, background claim renewer, and SLO URL checker for `onix-deploy`.

use std::io::Write;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::common::{format_utc_iso8601, now_utc_ms, now_utc_secs, sanitize_single_line};
use super::deploy_scripts::{
    DeployError, DeployErrorKind, HTTP_TIMEOUT_SECS, MAX_PURPOSE_BYTES, MAX_RELEASE_NOTE_BYTES,
    UNREACHABLE_RETRY_SECS, compute_renew_interval_seconds,
};

/// Active Kiln claim handle tracked across renewals and release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimHandle {
    pub identity: String,
    pub fence: i64,
    pub expires_ms: Option<i64>,
    pub scope: Option<String>,
}

/// Build the JSON payload for `POST /v1/claims`.
#[must_use]
pub fn build_claim_payload(
    host: &str,
    session: &str,
    lease_minutes: i64,
    now_secs: Option<i64>,
) -> Value {
    let now = now_secs.unwrap_or_else(now_utc_secs);
    let eta = format_utc_iso8601(now.saturating_add(lease_minutes.saturating_mul(60)));
    let purpose = sanitize_single_line(
        &format!("onix-deploy {host} (eta: {eta})"),
        MAX_PURPOSE_BYTES,
    );
    json!({
        "scope": format!("{host} system"),
        "tool": "onix-deploy",
        "session": session,
        "purpose": purpose,
        "lease_minutes": lease_minutes,
    })
}

/// Format an HTTP 409 claim conflict response body into a readable operator message.
#[must_use]
pub fn format_conflict_error(data: &Value) -> String {
    let Some(obj) = data.as_object() else {
        return format!("claim conflict (HTTP 409): {data}");
    };
    let conflict = obj.get("conflict").unwrap_or(data);
    let mut details = Vec::new();

    if let Some(cobj) = conflict.as_object() {
        if let Some(claim) = cobj.get("claim").and_then(Value::as_object) {
            for key in ["holder", "fence", "identity", "scope"] {
                if let Some(val) = claim.get(key) {
                    details.push(format!("{key}={}", value_display(val)));
                }
            }
        } else if let Some(foreign) = cobj.get("foreign").and_then(Value::as_object) {
            if let Some(val) = foreign.get("author") {
                details.push(format!("holder={}", value_display(val)));
            }
            if let Some(val) = foreign.get("message_id") {
                details.push(format!("message_id={}", value_display(val)));
            }
            if let Some(val) = foreign.get("scope") {
                details.push(format!("scope={}", value_display(val)));
            }
        } else if let Some(attempt) = cobj.get("attempt").and_then(Value::as_object) {
            if let Some(val) = attempt.get("attempt") {
                details.push(format!("attempt={}", value_display(val)));
            }
            if let Some(val) = attempt.get("scope") {
                details.push(format!("scope={}", value_display(val)));
            }
        } else {
            for key in ["holder", "fence", "identity", "scope"] {
                if let Some(val) = cobj.get(key) {
                    details.push(format!("{key}={}", value_display(val)));
                }
            }
        }
    }

    let base = obj
        .get("error")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("the scope overlaps an existing claim");
    if details.is_empty() {
        format!("claim conflict (HTTP 409): {base}")
    } else {
        format!("claim conflict (HTTP 409): {base} ({})", details.join(", "))
    }
}

fn value_display(val: &Value) -> String {
    match val {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Assert an active Kiln claim holds a positive fence matching `<host> system`.
pub fn validate_fence_for_host(
    handle: Option<&ClaimHandle>,
    host: &str,
    stopped_reason: Option<&str>,
) -> Result<(), DeployError> {
    let expected_scope = format!("{host} system");
    let Some(h) = handle else {
        return Err(DeployError::new(
            format!("--require-fence: no active Kiln claim held for {expected_scope}"),
            1,
        ));
    };
    if h.fence <= 0 {
        return Err(DeployError::new(
            format!(
                "--require-fence: expected positive fence for {expected_scope}, got {}",
                h.fence
            ),
            1,
        ));
    }
    if let Some(ref scope) = h.scope
        && scope != &expected_scope
    {
        return Err(DeployError::new(
            format!(
                "--require-fence: claim scope {scope:?} does not match expected {expected_scope:?}"
            ),
            1,
        ));
    }
    if let Some(reason) = stopped_reason
        && (reason == "conflict" || reason == "expired")
    {
        return Err(DeployError::new(
            format!("--require-fence: claim renewer stopped ({reason}) for {expected_scope}"),
            1,
        ));
    }
    Ok(())
}

/// Check an HTTP(S) SLO endpoint and require HTTP 200.
pub fn check_slo_url(url: &str, timeout: Duration) -> Result<u16, DeployError> {
    let agent = ureq::AgentBuilder::new().timeout(timeout).build();
    match agent.get(url).set("Accept", "application/json, */*").call() {
        Ok(resp) => {
            let status = resp.status();
            if status != 200 {
                return Err(DeployError::new(
                    format!("SLO URL {url} returned HTTP {status} (expected 200)"),
                    1,
                ));
            }
            Ok(status)
        }
        Err(ureq::Error::Status(code, _)) => Err(DeployError::new(
            format!("SLO URL {url} returned HTTP {code} (expected 200)"),
            1,
        )),
        Err(ureq::Error::Transport(err)) => Err(DeployError::new(
            format!("SLO URL {url} unreachable: {err}"),
            1,
        )),
    }
}

/// Minimal HTTP/1.1 JSON client for Kiln `/v1/claims` and `/v1/machines` endpoints.
#[derive(Debug, Clone)]
pub struct ClaimsClient {
    base_url: String,
    timeout: Duration,
}

impl ClaimsClient {
    #[must_use]
    pub fn new(base_url: &str, timeout: Duration) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_owned(),
            timeout,
        }
    }

    #[must_use]
    pub fn with_default_timeout(base_url: &str) -> Self {
        Self::new(base_url, Duration::from_secs(HTTP_TIMEOUT_SECS))
    }

    fn post_json(&self, path: &str, body: &Value) -> Result<(u16, Value), DeployError> {
        let url = format!("{}{path}", self.base_url);
        let raw = serde_json::to_string(body)
            .map_err(|e| DeployError::new(format!("failed to serialize request body: {e}"), 1))?;
        let agent = ureq::AgentBuilder::new().timeout(self.timeout).build();

        let (status, text) = match agent
            .post(&url)
            .set("Content-Type", "application/json")
            .set("Accept", "application/json")
            .send_string(&raw)
        {
            Ok(resp) => {
                let st = resp.status();
                let txt = resp.into_string().map_err(|e| {
                    DeployError::transient(format!("failed reading response from {url}: {e}"))
                })?;
                (st, txt)
            }
            Err(ureq::Error::Status(code, resp)) => {
                let txt = resp.into_string().unwrap_or_default();
                (code, txt)
            }
            Err(ureq::Error::Transport(err)) => {
                return Err(DeployError::transient(format!(
                    "cannot reach Kiln claims endpoint {url}: {err}"
                )));
            }
        };

        let parsed: Value = if text.trim().is_empty() {
            Value::Object(serde_json::Map::new())
        } else {
            match serde_json::from_str(&text) {
                Ok(val) => val,
                Err(err) => {
                    if status >= 500 {
                        return Err(DeployError::transient(format!(
                            "transient HTTP {status} from {url} (non-JSON body)"
                        )));
                    }
                    return Err(DeployError::new(
                        format!("invalid JSON from {url} (HTTP {status}): {err}"),
                        1,
                    ));
                }
            }
        };

        if !parsed.is_object() {
            if status >= 500 {
                return Err(DeployError::transient(format!(
                    "transient HTTP {status} from {url} (non-object JSON)"
                )));
            }
            return Err(DeployError::new(
                format!("unexpected non-object JSON from {url} (HTTP {status})"),
                1,
            ));
        }

        Ok((status, parsed))
    }

    pub fn acquire(&self, payload: &Value) -> Result<ClaimHandle, DeployError> {
        let (status, data) = self.post_json("/v1/claims", payload)?;
        if status == 409 {
            return Err(DeployError::conflict(format_conflict_error(&data)));
        }
        if status != 200 && status != 201 {
            let err_msg = data
                .get("error")
                .map(value_display)
                .unwrap_or_else(|| data.to_string());
            return Err(DeployError::new(
                format!("claim acquire failed (HTTP {status}): {err_msg}"),
                1,
            ));
        }
        let outcome = data.get("outcome").and_then(Value::as_str);
        if outcome != Some("granted") && outcome != Some("existing") {
            return Err(DeployError::new(
                format!("unexpected claim acquire outcome: {data}"),
                1,
            ));
        }
        let Some(claim) = data.get("claim").and_then(Value::as_object) else {
            return Err(DeployError::new(
                format!("claim response missing 'claim' object: {data}"),
                1,
            ));
        };
        let identity = claim
            .get("identity")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                DeployError::new(format!("claim response missing identity/fence: {data}"), 1)
            })?
            .to_owned();
        let fence = claim.get("fence").and_then(Value::as_i64).ok_or_else(|| {
            DeployError::new(format!("claim response missing identity/fence: {data}"), 1)
        })?;
        let expires_ms = claim.get("expires_ms").and_then(Value::as_i64);
        let scope = claim
            .get("scope")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        Ok(ClaimHandle {
            identity,
            fence,
            expires_ms,
            scope,
        })
    }

    pub fn renew(
        &self,
        handle: &ClaimHandle,
        lease_minutes: i64,
    ) -> Result<ClaimHandle, DeployError> {
        let (status, data) = self.post_json(
            &format!("/v1/claims/{}/renew", handle.identity),
            &json!({"fence": handle.fence, "lease_minutes": lease_minutes}),
        )?;
        if status == 409 {
            return Err(DeployError::conflict(format_conflict_error(&data)));
        }
        if status >= 500 {
            let err_msg = data
                .get("error")
                .map(value_display)
                .unwrap_or_else(|| data.to_string());
            return Err(DeployError::transient(format!(
                "claim renew transiently failed for {} (HTTP {status}): {err_msg}",
                handle.identity
            )));
        }
        if !(200..300).contains(&status) {
            let err_msg = data
                .get("error")
                .map(value_display)
                .unwrap_or_else(|| data.to_string());
            return Err(DeployError::new(
                format!(
                    "claim renew failed for {} (HTTP {status}): {err_msg}",
                    handle.identity
                ),
                1,
            ));
        }
        if let Some(outcome) = data.get("outcome")
            && outcome.as_str() != Some("renewed")
        {
            return Err(DeployError::new(
                format!("unexpected claim renew outcome: {data}"),
                1,
            ));
        }
        let Some(claim) = data.get("claim").and_then(Value::as_object) else {
            return Err(DeployError::new(
                format!("claim renew response missing 'claim' object: {data}"),
                1,
            ));
        };
        let identity = claim
            .get("identity")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&handle.identity)
            .to_owned();
        let fence = claim.get("fence").and_then(Value::as_i64).ok_or_else(|| {
            DeployError::new(
                format!("claim renew response missing identity/fence: {data}"),
                1,
            )
        })?;
        let expires_ms = claim.get("expires_ms").and_then(Value::as_i64);
        let scope = claim
            .get("scope")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| handle.scope.clone());
        Ok(ClaimHandle {
            identity,
            fence,
            expires_ms,
            scope,
        })
    }

    pub fn release(&self, handle: &ClaimHandle, note: &str) -> Result<(), DeployError> {
        let mut clean_note = sanitize_single_line(note, MAX_RELEASE_NOTE_BYTES);
        if clean_note.is_empty() {
            clean_note = String::from("released");
        }
        let (status, data) = self.post_json(
            &format!("/v1/claims/{}/release", handle.identity),
            &json!({"fence": handle.fence, "note": clean_note}),
        )?;
        if !(200..300).contains(&status) {
            return Err(DeployError::new(
                format!(
                    "claim release failed for {} (HTTP {status}): {data}",
                    handle.identity
                ),
                1,
            ));
        }
        Ok(())
    }

    pub fn pause(&self, host: &str, reason: &str) -> Result<bool, DeployError> {
        let mut clean_reason = sanitize_single_line(reason, MAX_PURPOSE_BYTES);
        if clean_reason.is_empty() {
            clean_reason = String::from("onix-deploy");
        }
        let (status, data) = self.post_json(
            &format!("/v1/machines/{host}/pause"),
            &json!({"reason": clean_reason}),
        )?;
        if status == 404 {
            return Ok(false);
        }
        if status == 409 {
            let err_msg = data
                .get("error")
                .map(value_display)
                .unwrap_or_else(|| data.to_string());
            return Err(DeployError::conflict(format!(
                "disruption budget / pause conflict for {host} (HTTP 409): {err_msg}"
            )));
        }
        if !(200..300).contains(&status) {
            return Err(DeployError::new(
                format!("pause failed for {host} (HTTP {status}): {data}"),
                1,
            ));
        }
        Ok(true)
    }

    pub fn resume(&self, host: &str) -> Result<bool, DeployError> {
        let (status, data) = self.post_json(&format!("/v1/machines/{host}/resume"), &json!({}))?;
        if status == 404 {
            return Ok(false);
        }
        if !(200..300).contains(&status) {
            return Err(DeployError::new(
                format!("resume failed for {host} (HTTP {status}): {data}"),
                1,
            ));
        }
        Ok(true)
    }

    pub fn drain_machine(
        &self,
        host: &str,
        is_draining: bool,
        reason: Option<&str>,
        request_id: Option<&str>,
    ) -> Result<Value, DeployError> {
        let mut payload = json!({ "draining": is_draining });
        if let Some(raw_reason) = reason {
            let clean = sanitize_single_line(raw_reason, MAX_PURPOSE_BYTES);
            if !clean.is_empty()
                && let Some(obj) = payload.as_object_mut()
            {
                obj.insert(String::from("reason"), json!(clean));
            }
        }
        if let Some(req_id) = request_id
            && !req_id.trim().is_empty()
            && let Some(obj) = payload.as_object_mut()
        {
            obj.insert(String::from("request_id"), json!(req_id.trim()));
        }
        let (status, data) = self.post_json(&format!("/v1/machines/{host}/drain"), &payload)?;
        if status == 409 {
            let err_msg = data
                .get("error")
                .map(value_display)
                .unwrap_or_else(|| data.to_string());
            return Err(DeployError::conflict(format!(
                "machine drain conflict for {host} (HTTP 409): {err_msg}"
            )));
        }
        if !(200..300).contains(&status) {
            return Err(DeployError::new(
                format!("machine drain failed for {host} (HTTP {status}): {data}"),
                1,
            ));
        }
        Ok(data)
    }

    pub fn report_status(
        &self,
        host: &str,
        observed_rev: Option<&str>,
        system_path: Option<&str>,
        smoke_passed: bool,
        ready: bool,
        degraded_reason: Option<&str>,
    ) -> Result<bool, DeployError> {
        let now_ms = now_utc_ms();
        let mut conditions = vec![
            json!({
                "kind": "ready",
                "status": if ready { "true" } else { "false" },
                "observed_generation": 0,
                "reason": if ready { "onix-deploy ready" } else { "onix-deploy not ready" },
                "updated_ms": now_ms,
            }),
            json!({
                "kind": "smoke_passed",
                "status": if smoke_passed { "true" } else { "false" },
                "observed_generation": 0,
                "reason": if smoke_passed { "smoke passed" } else { degraded_reason.unwrap_or("smoke failed") },
                "updated_ms": now_ms,
            }),
        ];
        if let Some(reason) = degraded_reason {
            let mut clean = sanitize_single_line(reason, MAX_PURPOSE_BYTES);
            if clean.is_empty() {
                clean = String::from("degraded");
            }
            conditions.push(json!({
                "kind": "degraded",
                "status": "true",
                "observed_generation": 0,
                "reason": clean,
                "updated_ms": now_ms,
            }));
        }
        let (status, data) = self.post_json(
            &format!("/v1/machines/{host}/status"),
            &json!({
                "observed_rev": observed_rev,
                "observed_generation": 0,
                "system_path": system_path,
                "conditions": conditions,
            }),
        )?;
        if status == 404 {
            return Ok(false);
        }
        if !(200..300).contains(&status) {
            return Err(DeployError::new(
                format!("status report failed for {host} (HTTP {status}): {data}"),
                1,
            ));
        }
        Ok(true)
    }
}

#[derive(Debug)]
struct RenewerShared {
    handle: ClaimHandle,
    stop: bool,
    stopped_reason: Option<String>,
    out_log: Vec<u8>,
    err_log: Vec<u8>,
}

/// Background worker that renews a Kiln claim at `<= lease / 3` and tracks bumped fences.
#[derive(Debug)]
pub struct ClaimRenewer {
    shared: Arc<(Mutex<RenewerShared>, Condvar)>,
    thread: Option<JoinHandle<()>>,
    renew_interval_seconds: f64,
}

impl ClaimRenewer {
    pub fn start(
        client: ClaimsClient,
        host: String,
        handle: ClaimHandle,
        lease_minutes: i64,
        renew_interval_seconds: Option<f64>,
        retry_delay_seconds: Option<f64>,
        lease_duration_seconds: Option<f64>,
    ) -> Result<Self, String> {
        let interval =
            renew_interval_seconds.unwrap_or_else(|| compute_renew_interval_seconds(lease_minutes));
        if interval <= 0.0 || !interval.is_finite() {
            return Err(format!(
                "renew_interval_seconds must be > 0, got {interval}"
            ));
        }
        let retry_delay = retry_delay_seconds.unwrap_or(UNREACHABLE_RETRY_SECS);
        if retry_delay <= 0.0 || !retry_delay.is_finite() {
            return Err(format!(
                "retry_delay_seconds must be > 0, got {retry_delay}"
            ));
        }
        let lease_duration = lease_duration_seconds.unwrap_or((lease_minutes as f64) * 60.0);
        if lease_duration <= 0.0 || !lease_duration.is_finite() {
            return Err(format!(
                "lease_duration_seconds must be > 0, got {lease_duration}"
            ));
        }

        let shared = Arc::new((
            Mutex::new(RenewerShared {
                handle,
                stop: false,
                stopped_reason: None,
                out_log: Vec::new(),
                err_log: Vec::new(),
            }),
            Condvar::new(),
        ));
        let shared_bg = Arc::clone(&shared);

        let thread = thread::Builder::new()
            .name(format!("onix-deploy-renew-{host}"))
            .spawn(move || {
                run_renewer_loop(
                    &shared_bg,
                    &client,
                    &host,
                    lease_minutes,
                    interval,
                    retry_delay,
                    lease_duration,
                );
            })
            .map_err(|e| format!("failed to spawn renewer thread: {e}"))?;

        Ok(Self {
            shared,
            thread: Some(thread),
            renew_interval_seconds: interval,
        })
    }

    #[must_use]
    pub fn renew_interval_seconds(&self) -> f64 {
        self.renew_interval_seconds
    }

    #[must_use]
    pub fn current_handle(&self) -> ClaimHandle {
        lock_shared(&self.shared).handle.clone()
    }

    #[must_use]
    pub fn stopped_reason(&self) -> Option<String> {
        lock_shared(&self.shared).stopped_reason.clone()
    }

    /// Stop the background renewer cleanly, wait for any in-flight renewal to finish,
    /// flush its buffered logs into `out`/`err`, and return the latest bumped handle.
    pub fn stop_and_drain(&mut self, out: &mut dyn Write, err: &mut dyn Write) -> ClaimHandle {
        {
            let (lock, cvar) = &*self.shared;
            let mut guard = match lock.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard.stop = true;
            cvar.notify_all();
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        let (lock, _) = &*self.shared;
        let mut guard = match lock.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if !guard.out_log.is_empty() {
            let _ = out.write_all(&guard.out_log);
            let _ = out.flush();
            guard.out_log.clear();
        }
        if !guard.err_log.is_empty() {
            let _ = err.write_all(&guard.err_log);
            let _ = err.flush();
            guard.err_log.clear();
        }
        guard.handle.clone()
    }
}

impl Drop for ClaimRenewer {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.shared;
        let mut guard = match lock.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.stop = true;
        cvar.notify_all();
        drop(guard);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn lock_shared(
    shared: &(Mutex<RenewerShared>, Condvar),
) -> std::sync::MutexGuard<'_, RenewerShared> {
    shared
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn set_stopped_reason(shared: &(Mutex<RenewerShared>, Condvar), reason: &str) {
    let mut guard = lock_shared(shared);
    if guard.stopped_reason.is_none() {
        guard.stopped_reason = Some(reason.to_owned());
    }
}

fn append_err_log(shared: &(Mutex<RenewerShared>, Condvar), msg: &str) {
    lock_shared(shared)
        .err_log
        .extend_from_slice(msg.as_bytes());
}

fn run_renewer_loop(
    shared: &(Mutex<RenewerShared>, Condvar),
    client: &ClaimsClient,
    host: &str,
    lease_minutes: i64,
    interval_secs: f64,
    retry_delay_secs: f64,
    lease_duration_secs: f64,
) {
    let mut lease_deadline = Instant::now() + Duration::from_secs_f64(lease_duration_secs);
    let mut wait_secs = interval_secs;

    loop {
        let handle_snapshot = {
            let mut guard = match shared.0.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if guard.stop {
                if guard.stopped_reason.is_none() {
                    guard.stopped_reason = Some(String::from("stopped"));
                }
                return;
            }
            let wait_dur = Duration::from_secs_f64(wait_secs.max(0.0));
            let wait_res = shared.1.wait_timeout(guard, wait_dur);
            guard = match wait_res {
                Ok((g, _)) => g,
                Err(p) => p.into_inner().0,
            };
            if guard.stop {
                if guard.stopped_reason.is_none() {
                    guard.stopped_reason = Some(String::from("stopped"));
                }
                return;
            }
            guard.handle.clone()
        };

        let req_start = Instant::now();
        match client.renew(&handle_snapshot, lease_minutes) {
            Ok(updated) => {
                lease_deadline = req_start + Duration::from_secs_f64(lease_duration_secs);
                wait_secs = interval_secs;
                let line = format!(
                    "RENEWED {host} system (identity={}, fence={}, lease_minutes={lease_minutes})\n",
                    updated.identity, updated.fence
                );
                let mut guard = match shared.0.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                guard.handle = updated;
                guard.out_log.extend_from_slice(line.as_bytes());
            }
            Err(err) => match err.kind {
                DeployErrorKind::ClaimConflict => {
                    append_err_log(
                        shared,
                        &format!(
                            "WARNING: claim renewal conflict for {host} system (identity={}, fence={}): {err}; stopping renewer\n",
                            handle_snapshot.identity, handle_snapshot.fence
                        ),
                    );
                    set_stopped_reason(shared, "conflict");
                    return;
                }
                DeployErrorKind::ClaimTransient => {
                    let stopped_now = match shared.0.lock() {
                        Ok(g) => g.stop,
                        Err(p) => p.into_inner().stop,
                    };
                    if stopped_now {
                        set_stopped_reason(shared, "stopped");
                        return;
                    }
                    let now = Instant::now();
                    if now >= lease_deadline {
                        append_err_log(
                            shared,
                            &format!(
                                "WARNING: claim renewal failed and lease expired while Kiln unreachable for {host} system (identity={}, fence={}): {err}\n",
                                handle_snapshot.identity, handle_snapshot.fence
                            ),
                        );
                        set_stopped_reason(shared, "expired");
                        return;
                    }
                    let remaining = lease_deadline.saturating_duration_since(now).as_secs_f64();
                    wait_secs = retry_delay_secs.min(interval_secs).min(remaining);
                    append_err_log(
                        shared,
                        &format!(
                            "WARNING: transient claim renewal failure for {host} system (identity={}, fence={}): {err}; retrying in {wait_secs:.1}s\n",
                            handle_snapshot.identity, handle_snapshot.fence
                        ),
                    );
                }
                DeployErrorKind::Operational => {
                    append_err_log(
                        shared,
                        &format!(
                            "WARNING: claim renewal failed for {host} system (identity={}, fence={}): {err}; stopping renewer\n",
                            handle_snapshot.identity, handle_snapshot.fence
                        ),
                    );
                    set_stopped_reason(shared, "error");
                    return;
                }
            },
        }
    }
}
