//! Profile-pinned HTTPS client, watch loops, and JSON output helpers.

use std::io::Read as _;
use std::io::Write as _;

pub(super) struct Client {
    http: reqwest::blocking::Client,
    authorization: reqwest::header::HeaderValue,
    pub(super) profile: super::DeveloperProfile,
    pub(super) clock: crate::host::Clock,
    pub(super) env: crate::host::ProcessEnv,
}

impl Client {
    pub(super) fn new(
        profile: super::DeveloperProfile,
        clock: crate::host::Clock,
        env: crate::host::ProcessEnv,
    ) -> Result<Self, String> {
        profile.admit()?;
        let ca = crate::worker::files::regular(&profile.tls_ca_path, 1_048_576, false)?;
        let ca = reqwest::Certificate::from_pem(&ca).map_err(|_| "developer CA invalid")?;
        let token = zeroize::Zeroizing::new(crate::worker::files::regular(
            &profile.token_file,
            64,
            true,
        )?);
        let token = std::str::from_utf8(&token).map_err(|_| "developer credential invalid")?;
        if !crate::snapshot::hex(token, 32) {
            return Err("developer credential invalid".into());
        }
        let mut authorization = reqwest::header::HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| "developer credential invalid")?;
        authorization.set_sensitive(true);
        let http = reqwest::blocking::Client::builder()
            .https_only(true)
            .tls_built_in_root_certs(false)
            .add_root_certificate(ca)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            .timeout(std::time::Duration::from_millis(profile.http_timeout_ms))
            .build()
            .map_err(|_| "developer HTTPS client unavailable")?;
        Ok(Self {
            http,
            authorization,
            profile,
            clock,
            env,
        })
    }

    pub(super) fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<serde_json::Value, String> {
        let mut request = self
            .http
            .request(method, format!("{}{}", self.profile.service_origin, path))
            .header(reqwest::header::AUTHORIZATION, self.authorization.clone());
        if let Some(body) = body {
            let bytes =
                serde_json::to_vec(body).map_err(|_| "developer request encoding failed")?;
            if bytes.len() > self.profile.maximum_request_bytes {
                return Err("developer request exceeds bound".into());
            }
            request = request
                .header(reqwest::header::ORIGIN, &self.profile.service_origin)
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(bytes);
        }
        let response = request.send().map_err(|_| {
            "developer HTTPS request failed; mutation outcome may be unknown; do not blindly retry"
        })?;
        let status = response.status();
        let bytes = self.read_bounded_response(response)?;
        if !status.is_success() {
            return Err(format_rejected_response(status.as_u16(), &bytes));
        }
        serde_json::from_slice(&bytes).map_err(|_| "developer response JSON invalid".into())
    }

    fn read_bounded_response(
        &self,
        response: reqwest::blocking::Response,
    ) -> Result<Vec<u8>, String> {
        let max_bytes = u64::try_from(self.profile.maximum_response_bytes)
            .map_err(|_| "developer response bound invalid")?;
        if response.content_length().is_some_and(|n| n > max_bytes) {
            return Err("developer response exceeds bound".into());
        }
        let mut bytes = Vec::with_capacity(self.profile.maximum_response_bytes.min(65_536));
        response
            .take(max_bytes.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|_| "developer response read failed")?;
        if bytes.len() > self.profile.maximum_response_bytes {
            return Err("developer response exceeds bound".into());
        }
        Ok(bytes)
    }

    pub(super) fn run(&self, id: &str) -> Result<serde_json::Value, String> {
        self.request(reqwest::Method::GET, &format!("/api/runs/{id}"), None)
    }

    pub(super) fn list_project_runs(&self, project: &str) -> Result<serde_json::Value, String> {
        let path = format!(
            "/api/runs?project_id={}",
            super::shadow_status::percent_encode(project)
        );
        self.request(reqwest::Method::GET, &path, None)
    }

    pub(super) fn watch(&self, id: &str) -> Result<i32, String> {
        let deadline_ms = self.watch_deadline_ms();
        let mut previous = None;
        loop {
            let run = self.run(id)?;
            let state = (
                text(&run, "phase")?.to_owned(),
                text(&run, "outcome")?.to_owned(),
            );
            if previous.as_ref() != Some(&state) {
                print_json(&run)?;
                previous = Some(state);
            }
            if let Some(code) = outcome_exit(text(&run, "outcome")?)? {
                return Ok(code);
            }
            self.pause(deadline_ms)?;
        }
    }

    pub(super) fn watch_fanout(&self, id: &str) -> Result<i32, String> {
        let deadline_ms = self.watch_deadline_ms();
        let mut previous = None;
        loop {
            let fanout = self.request(
                reqwest::Method::GET,
                &format!("/api/runbooks/fanouts/{id}"),
                None,
            )?;
            let phase = text(&fanout, "phase")?.to_owned();
            let admission = text(&fanout, "admission")?.to_owned();
            let counts = fanout
                .get("counts")
                .cloned()
                .ok_or("developer response field counts invalid")?;
            let state = (phase.clone(), admission.clone(), counts.clone());
            if previous.as_ref() != Some(&state) {
                print_json(&fanout)?;
                previous = Some(state);
            }
            if let Some(code) = super::ops::plans::fanout_exit(&phase, &admission, &counts)? {
                return Ok(code);
            }
            self.pause(deadline_ms)?;
        }
    }

    pub(super) fn watch_deadline_ms(&self) -> u64 {
        self.clock
            .mono_ms()
            .saturating_add(self.profile.watch_timeout_ms)
    }

    pub(super) fn pause(&self, deadline_ms: u64) -> Result<(), String> {
        pause_until(&self.clock, deadline_ms, self.profile.poll_interval_ms)
    }
}

pub(super) fn pause_until(
    clock: &crate::host::Clock,
    deadline_ms: u64,
    poll_interval_ms: u64,
) -> Result<(), String> {
    let remaining_ms = deadline_ms.saturating_sub(clock.mono_ms());
    if remaining_ms == 0 {
        return Err("developer watch deadline exceeded; run was not cancelled".into());
    }
    std::thread::sleep(std::time::Duration::from_millis(
        remaining_ms.min(poll_interval_ms),
    ));
    if clock.mono_ms() >= deadline_ms {
        return Err("developer watch deadline exceeded; run was not cancelled".into());
    }
    Ok(())
}

fn format_rejected_response(status_code: u16, bytes: &[u8]) -> String {
    if let Ok(error_body) = serde_json::from_slice::<serde_json::Value>(bytes)
        && let (Some(code), Some(message)) = (
            error_body.get("code").and_then(serde_json::Value::as_str),
            error_body
                .get("message")
                .and_then(serde_json::Value::as_str),
        )
    {
        return format!(
            "developer service rejected request (HTTP {status_code}, {code}): {message}"
        );
    }
    format!("developer service rejected request (HTTP {status_code})")
}

pub(super) fn text<'a>(value: &'a serde_json::Value, key: &str) -> Result<&'a str, String> {
    value
        .get(key)
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| format!("developer response field {key} invalid"))
}

pub(super) fn number(value: &serde_json::Value, key: &str) -> Result<u64, String> {
    value
        .get(key)
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| format!("developer response field {key} invalid"))
}

pub fn outcome_exit(outcome: &str) -> Result<Option<i32>, String> {
    match outcome {
        "Pending" => Ok(None),
        "Success" => Ok(Some(0)),
        "Cancelled" => Ok(Some(130)),
        "Unknown" => Ok(Some(3)),
        "DomainFailure" | "Denied" | "TimedOut" | "ProviderError" => Ok(Some(1)),
        _ => Err("developer run outcome invalid".into()),
    }
}

pub(super) fn print_json(value: &serde_json::Value) -> Result<(), String> {
    let mut output = std::io::stdout().lock();
    serde_json::to_writer(&mut output, value).map_err(|_| "developer output failed")?;
    writeln!(output).map_err(|_| "developer output failed".into())
}
