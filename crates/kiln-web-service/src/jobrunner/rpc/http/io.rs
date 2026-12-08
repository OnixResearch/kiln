use base64::Engine;
use std::io::Read;

const TOKEN_HEX_BYTES: usize = 32;
const TOKEN_FILE_MAX_BYTES: usize = 64;
const WORKER_UCAN_TTL_MS: u64 = 60_000;

impl super::types::ServiceClient {
    pub(crate) fn new(
        profile: &crate::jobrunner::exec::cfg::WorkerProfile,
    ) -> Result<Self, String> {
        Self::new_with_clock(profile, crate::host::clock())
    }

    pub(crate) fn new_with_clock(
        profile: &crate::jobrunner::exec::cfg::WorkerProfile,
        clock: crate::host::Clock,
    ) -> Result<Self, String> {
        Self::connect_with_clock(
            &super::types::ServiceConnection {
                service_origin: profile.service_origin.clone(),
                tls_ca_path: profile.tls_ca_path.clone(),
                token_file: profile.token_file.clone(),
                http_timeout_ms: profile.http_timeout_ms,
                maximum_response_bytes: profile.maximum_response_bytes,
            },
            clock,
        )
    }

    pub fn connect(profile: &super::types::ServiceConnection) -> Result<Self, String> {
        Self::connect_with_clock(profile, crate::host::clock())
    }

    pub(crate) fn connect_with_clock(
        profile: &super::types::ServiceConnection,
        clock: crate::host::Clock,
    ) -> Result<Self, String> {
        profile.admit()?;
        let ca =
            crate::worker::files::regular(&profile.tls_ca_path, super::types::MAX_CA_BYTES, false)?;
        let ca = reqwest::Certificate::from_pem(&ca).map_err(|_| "worker CA invalid")?;
        let token = zeroize::Zeroizing::new(crate::worker::files::regular(
            &profile.token_file,
            TOKEN_FILE_MAX_BYTES,
            true,
        )?);
        let token_str = std::str::from_utf8(&token).map_err(|_| "worker credential invalid")?;
        if !crate::jobrunner::exec::cfg::hex(token_str, TOKEN_HEX_BYTES) {
            return Err("worker credential invalid".into());
        }
        let authority_seed = zeroize::Zeroizing::new(blake3::derive_key(
            crate::auth::WORKER_AUTHORITY_KEY_CONTEXT,
            token_str.as_bytes(),
        ));
        let worker_authority = crate::auth::capability::WorkerCapabilityAuthority::from_seed(
            *authority_seed,
            &profile.service_origin,
        )?;
        let request_timeout = std::time::Duration::from_millis(profile.http_timeout_ms);
        let client = reqwest::blocking::Client::builder()
            .https_only(true)
            .tls_built_in_root_certs(false)
            .add_root_certificate(ca)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            .timeout(request_timeout)
            .build()
            .map_err(|_| "worker HTTPS client unavailable")?;
        Ok(Self {
            client,
            origin: profile.service_origin.clone(),
            worker_authority,
            maximum_response_bytes: profile.maximum_response_bytes,
            clock,
            request_timeout,
        })
    }

    pub(crate) fn authorization_for(
        &self,
        resource: &str,
        ability: crate::auth::capability::WorkerAbility,
    ) -> Result<reqwest::header::HeaderValue, String> {
        let issued = self
            .worker_authority
            .issue_stateless_token(&crate::auth::capability::WorkerTokenIssueRequest {
                worker_id: "worker:local".to_owned(),
                host_target: "local".to_owned(),
                session_id: "worker-session".to_owned(),
                resource: resource.to_owned(),
                abilities: vec![ability],
                parent_delegation_refs: Vec::new(),
                not_before_ms: self.clock.wall_ms(),
                ttl_ms: WORKER_UCAN_TTL_MS,
            })
            .map_err(|_| "worker capability token issuance failed")?;
        let mut header = reqwest::header::HeaderValue::from_str(&format!("Bearer {}", issued.bearer))
            .map_err(|_| "worker capability token header invalid")?;
        header.set_sensitive(true);
        Ok(header)
    }

    pub(crate) fn response(
        &self,
        response: reqwest::blocking::Response,
    ) -> Result<serde_json::Value, String> {
        if !response.status().is_success() {
            return Err("worker service rejected request".into());
        }
        let max_u64 = u64::try_from(self.maximum_response_bytes)
            .map_err(|_| "worker response bound overflow")?;
        if response.content_length().is_some_and(|n| n > max_u64) {
            return Err("worker service response exceeds bound".into());
        }
        let mut bytes = Vec::new();
        response
            .take(max_u64.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|_| "worker service response failed")?;
        if bytes.len() > self.maximum_response_bytes {
            return Err("worker service response exceeds bound".into());
        }
        serde_json::from_slice(&bytes).map_err(|_| "worker service response invalid".into())
    }

    pub(crate) fn lookup(
        &self,
        profile: &crate::jobrunner::exec::cfg::WorkerProfile,
        source: &kiln_ci_core::source::SourceResolution,
    ) -> Result<Option<super::types::RunBinding>, String> {
        self.lookup_with_timeout(
            profile,
            source,
            std::time::Duration::from_millis(profile.http_timeout_ms),
        )
    }

    fn lookup_with_timeout(
        &self,
        profile: &crate::jobrunner::exec::cfg::WorkerProfile,
        source: &kiln_ci_core::source::SourceResolution,
        timeout: std::time::Duration,
    ) -> Result<Option<super::types::RunBinding>, String> {
        let runs = self.fetch_runs_list(
            &profile.project_id,
            source.exact_revision.native_id.as_str(),
            timeout,
        )?;
        if runs.runs.len() > 1 {
            return Err("worker run identity is ambiguous".into());
        }
        let Some(value) = runs.runs.into_iter().next() else {
            return Ok(None);
        };
        if value
            .get("execution")
            .is_none_or(serde_json::Value::is_null)
            || value
                .get("attempt_id")
                .is_none_or(serde_json::Value::is_null)
        {
            return Ok(None);
        }
        let run: super::types::RunBinding =
            serde_json::from_value(value).map_err(|_| "worker run binding invalid")?;
        super::verify::admit_binding(profile, source, &run)?;
        Ok(Some(run))
    }

    pub(crate) fn await_binding(
        &self,
        profile: &crate::jobrunner::exec::cfg::WorkerProfile,
        source: &kiln_ci_core::source::SourceResolution,
        cancellation: &std::sync::atomic::AtomicBool,
    ) -> Result<super::types::RunBinding, String> {
        let deadline_ms = self
            .clock
            .mono_ms()
            .saturating_add(profile.lookup_timeout_ms);
        // Only initial dispatch acceptance may lag behind job startup. Failures
        // are not retried and no mutation is retried.
        let maximum_attempts = profile
            .lookup_timeout_ms
            .checked_div(profile.poll_interval_ms)
            .ok_or("worker poll interval invalid")?
            .saturating_add(1);
        for _ in 0..maximum_attempts {
            if cancellation.load(std::sync::atomic::Ordering::SeqCst) {
                return Err("worker cancelled before run binding".into());
            }
            let remaining_ms = deadline_ms.saturating_sub(self.clock.mono_ms());
            if remaining_ms == 0 {
                return Err("worker active run was not admitted before deadline".into());
            }
            let budget =
                std::time::Duration::from_millis(remaining_ms.min(profile.http_timeout_ms));
            let result = self.lookup_with_timeout(profile, source, budget);
            if cancellation.load(std::sync::atomic::Ordering::SeqCst) {
                return Err("worker cancelled before run binding".into());
            }
            let remaining_ms = deadline_ms.saturating_sub(self.clock.mono_ms());
            if remaining_ms == 0 {
                return Err("worker active run was not admitted before deadline".into());
            }
            if let Some(run) = result? {
                return Ok(run);
            }
            let sleep_ms = remaining_ms.min(profile.poll_interval_ms);
            std::thread::sleep(std::time::Duration::from_millis(sleep_ms));
        }
        Err("worker active run was not admitted before deadline".into())
    }

    pub(crate) fn upload(
        &self,
        target: &super::RunTarget<'_>,
        name: &str,
        bytes: &[u8],
    ) -> Result<(), String> {
        let current = self
            .lookup(target.profile, target.source)?
            .ok_or("worker active run missing")?;
        super::verify::exact_binding(target.binding, &current)?;
        if !current.nodes.iter().any(|node| node.id == target.node_id) {
            return Err("worker artifact node binding invalid".into());
        }
        let request = serde_json::json!({
            "attempt_id": target.binding.attempt_id,
            "execution": target.binding.execution,
            "source_revision": target.binding.source_revision,
            "node_id": target.node_id,
            "name": name,
            "body_base64": base64::engine::general_purpose::STANDARD.encode(bytes),
            "blake3": blake3::hash(bytes).to_hex().to_string(),
        });
        let authorization = self.authorization_for(
            &format!("run:{}", target.binding.id),
            crate::auth::capability::WorkerAbility::ArtifactUpload,
        )?;
        let response = self
            .client
            .post(format!(
                "{}/api/runs/{}/artifacts",
                self.origin, target.binding.id
            ))
            .header(reqwest::header::AUTHORIZATION, authorization)
            .header(reqwest::header::ORIGIN, &self.origin)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(serde_json::to_vec(&request).map_err(|_| "worker artifact encoding failed")?)
            .send()
            .map_err(|_| "worker artifact upload failed")?;
        self.response(response)?;
        Ok(())
    }
}
