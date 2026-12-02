//! Developer profile schema, admission validation, and pinned loading.

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeveloperProfile {
    pub schema: String,
    pub service_origin: String,
    pub token_file: std::path::PathBuf,
    pub tls_ca_path: std::path::PathBuf,
    pub http_timeout_ms: u64,
    pub poll_interval_ms: u64,
    pub watch_timeout_ms: u64,
    pub maximum_request_bytes: usize,
    pub maximum_response_bytes: usize,
}

impl DeveloperProfile {
    pub fn admit(&self) -> Result<(), String> {
        let url =
            reqwest::Url::parse(&self.service_origin).map_err(|_| "developer origin invalid")?;
        if self.schema != "kiln.web-developer.v1"
            || url.scheme() != "https"
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.path() != "/"
            || self.service_origin.ends_with('/')
            || !self.token_file.is_absolute()
            || !self.tls_ca_path.is_absolute()
            || self.http_timeout_ms == 0
            || self.http_timeout_ms > super::MAX_WATCH_MS
            || self.poll_interval_ms == 0
            || self.poll_interval_ms > self.watch_timeout_ms
            || self.watch_timeout_ms == 0
            || self.watch_timeout_ms > super::MAX_WATCH_MS
            || self.maximum_request_bytes == 0
            || self.maximum_request_bytes > super::MAX_HTTP_BYTES
            || self.maximum_response_bytes == 0
            || self.maximum_response_bytes > super::MAX_HTTP_BYTES
        {
            return Err("developer profile invalid".into());
        }
        Ok(())
    }
}

pub fn load_profile(path: &std::path::Path, identity: &str) -> Result<DeveloperProfile, String> {
    load_profile_with_env(path, identity, &crate::host::env())
}

pub(super) fn load_profile_with_env(
    path: &std::path::Path,
    identity: &str,
    env: &crate::host::ProcessEnv,
) -> Result<DeveloperProfile, String> {
    if !crate::snapshot::hex(identity, 32) {
        return Err("developer profile identity invalid".into());
    }
    let path = absolute(path, env)?;
    let bytes = crate::worker::files::regular(&path, super::MAX_PROFILE_BYTES, false)?;
    if blake3::hash(&bytes).to_hex().as_str() != identity {
        return Err("developer original profile identity mismatch".into());
    }
    let profile: DeveloperProfile =
        serde_json::from_slice(&bytes).map_err(|_| "developer profile JSON invalid")?;
    profile.admit()?;
    Ok(profile)
}

pub(super) fn absolute(
    path: &std::path::Path,
    env: &crate::host::ProcessEnv,
) -> Result<std::path::PathBuf, String> {
    if path.is_absolute() {
        Ok(path.to_owned())
    } else {
        Ok(env
            .current_dir()
            .map_err(|_| "developer directory unavailable")?
            .join(path))
    }
}
