//! Fleet bridge profile and census wire types (defined outside `fleet` to avoid path repetition).

/// Largest mutation body forwarded to the fleet coordinator.
pub const MAX_FLEET_REQUEST_BYTES: usize = 65_536;
pub const FLEET_PROFILE_SCHEMA: &str = "kiln.web-fleet.v1";
pub const MAX_FLEET_PROFILE_BYTES: usize = 4_096;
pub const MIN_FLEET_TIMEOUT_MS: u64 = 250;
pub const MAX_FLEET_TIMEOUT_MS: u64 = 10_000;
/// Worst-case JSON escaping for a 64 KiB visible ANSI snapshot (`\x1b` -> `\u001b`)
/// expands up to ~384 KiB plus envelope metadata; require at least 512 KiB so an
/// admitted Fleet bridge profile cannot silently reject valid viewer responses.
pub const MIN_FLEET_RESPONSE_BYTES: usize = 524_288;
pub const MAX_FLEET_RESPONSE_BYTES: usize = 4_194_304;
pub const MAX_MACHINE_LABEL_BYTES: usize = 63;
pub const MAX_PANE_READ_LINES: u32 = 1_000;
pub const MAX_WINDOW_STREAM_HISTORY: u32 = 5_000;
pub const MAX_WORK_OWNER_QUERY_BYTES: usize = 128;
pub const MAX_WATCH_WAIT_MS: u64 = 30_000;
pub const MAX_WATCH_QUERY_BYTES: usize = 256;
pub const MAX_WORK_LIST_QUERY_BYTES: usize = 512;
pub const MAX_WINDOWS_CONNECTION_QUERY_BYTES: usize = 128;
pub const MAX_WINDOWS_LIST_QUERY_BYTES: usize = 512;
pub const MAX_WINDOWS_STREAM_QUERY_BYTES: usize = 256;
pub const MAX_WINDOW_CAPTURE_QUERY_BYTES: usize = 256;
pub const MAX_FORWARDED_HEADER_BYTES: usize = 1_024;

/// Runtime-only console projection policy. It is deliberately outside the
/// canonical service profile: adding an observation endpoint must not change
/// the durable CI profile binding.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FleetProfile {
    pub schema: String,
    /// A loopback socket address such as `127.0.0.1:8095` or `[::1]:8095`.
    pub address: String,
    pub timeout_ms: u64,
    pub max_response_bytes: usize,
}

impl FleetProfile {
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        let bytes = crate::worker::files::regular(path, MAX_FLEET_PROFILE_BYTES, false)
            .map_err(|_| "fleet profile unavailable or unsafe")?;
        let profile: Self =
            serde_json::from_slice(&bytes).map_err(|_| "fleet profile malformed")?;
        profile.admit()?;
        Ok(profile)
    }

    pub fn admit(&self) -> Result<(), String> {
        let address: std::net::SocketAddr = self
            .address
            .parse()
            .map_err(|_| "fleet address must be one loopback socket address")?;
        if self.schema != FLEET_PROFILE_SCHEMA
            || !address.ip().is_loopback()
            || address.port() == 0
            || !(MIN_FLEET_TIMEOUT_MS..=MAX_FLEET_TIMEOUT_MS).contains(&self.timeout_ms)
            || !(MIN_FLEET_RESPONSE_BYTES..=MAX_FLEET_RESPONSE_BYTES)
                .contains(&self.max_response_bytes)
        {
            return Err("fleet endpoint bounds rejected".into());
        }
        Ok(())
    }
}

/// Typed host reachability row returned by `kiln-fleet` `GET /v1/repositories`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct FleetRepositoryHost {
    pub machine: String,
    pub health: String,
    pub error: Option<String>,
    pub copy_count: usize,
}

/// Typed census snapshot returned by `kiln-fleet` `GET /v1/repositories`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct FleetRepositoriesSnapshot {
    pub schema: String,
    pub observed_at_ms: u64,
    pub hosts: Vec<FleetRepositoryHost>,
    pub copies: Vec<kiln_ci_core::repository_catalog::FleetLocalCopy>,
    pub bounded: bool,
    pub truncated: bool,
}
