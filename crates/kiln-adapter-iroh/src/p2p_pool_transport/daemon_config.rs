use std::collections::BTreeSet;
use std::fs;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use iroh::{EndpointAddr, EndpointId, RelayUrl, SecretKey};
use kiln_fleet_core::p2p_builder_pool::LendingCapSpec;
use onix_fleet_wire_core::hex::hex_nibble_lower;
use serde::{Deserialize, Serialize};

use super::DEFAULT_P2P_POOL_RPC_TIMEOUT;
use super::client::PeerDialTarget;
use super::nix_executor::P2pPoolExecutorKind;
use super::protocol::P2pPoolError;

/// Default Unix domain socket shared between `kiln pool daemon`, `kiln pool`, and `mantle-p2p-hook`.
pub const DEFAULT_P2P_POOL_SOCKET: &str = "/run/p2p-builder-pool/socket";

/// Default pool name when none is explicitly configured.
pub const DEFAULT_P2P_POOL_NAME: &str = "default";

/// Persisted 32-byte Ed25519 Iroh secret key filename inside `--state-dir` / `$STATE_DIRECTORY`.
pub const IROH_SECRET_KEY_FILENAME: &str = "iroh-secret.key";

/// Maximum JSON-line RPC payload accepted on the daemon's local Unix domain socket (16 MiB).
pub const MAX_DAEMON_UNIX_RPC_BYTES: usize = 16 * 1024 * 1024;

/// Default periodic background Iroh peer reachability probe interval.
pub const DEFAULT_PEER_PROBE_INTERVAL: Duration = Duration::from_secs(15);

/// Default per-peer Iroh `PoolStatus` reachability probe timeout.
pub const DEFAULT_PEER_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Zero-trust admission mode matching `onix-core/modules/p2p-builder-pool/schema.ncl` and `mantle-p2p-hook`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum P2pPoolAdmissionMode {
    #[default]
    Quorum,
    TrustedFleet,
    ReplayVerified,
}

impl P2pPoolAdmissionMode {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "quorum" => Ok(Self::Quorum),
            "trusted-fleet" => Ok(Self::TrustedFleet),
            "replay-verified" => Ok(Self::ReplayVerified),
            other => Err(format!(
                "invalid --admission-mode '{other}': expected quorum, trusted-fleet, or replay-verified"
            )),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Quorum => "quorum",
            Self::TrustedFleet => "trusted-fleet",
            Self::ReplayVerified => "replay-verified",
        }
    }
}

/// Lending resource cap configuration matching `onix-core/modules/p2p-builder-pool/default.nix`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct P2pPoolLendConfig {
    pub cpus: u16,
    pub memory: String,
    pub jobs: u16,
}

impl Default for P2pPoolLendConfig {
    fn default() -> Self {
        Self {
            cpus: 4,
            memory: "8G".to_owned(),
            jobs: 1,
        }
    }
}

impl P2pPoolLendConfig {
    pub fn memory_mib(&self) -> Result<u32, String> {
        parse_memory_mib(&self.memory)
    }

    pub fn to_lending_cap(&self) -> Result<LendingCapSpec, P2pPoolError> {
        let memory_mib = self.memory_mib().map_err(P2pPoolError::InvalidRequest)?;
        let spec = LendingCapSpec {
            cpus: self.cpus,
            memory_mib,
            max_jobs: self.jobs,
        };
        spec.validate()?;
        Ok(spec)
    }
}

/// Parse a systemd-style memory limit string (e.g. `8G`, `4096M`, `512MiB`, `16GiB`) into MiB.
pub fn parse_memory_mib(raw: &str) -> Result<u32, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("--memory must be non-empty".to_owned());
    }
    let split_idx = trimmed
        .find(|ch: char| !ch.is_ascii_digit())
        .unwrap_or(trimmed.len());
    let (digits, unit) = trimmed
        .split_at_checked(split_idx)
        .ok_or_else(|| format!("invalid --memory '{raw}': invalid UTF-8 boundary"))?;
    if digits.is_empty() {
        return Err(format!("invalid --memory '{raw}': missing numeric prefix"));
    }
    let amount = digits
        .parse::<u64>()
        .map_err(|err| format!("invalid --memory '{raw}': {err}"))?;
    let unit_lower = unit.trim().to_ascii_lowercase();
    let mib: u64 = match unit_lower.as_str() {
        "" | "m" | "mb" | "mib" => amount,
        "g" | "gb" | "gib" => amount
            .checked_mul(1024)
            .ok_or_else(|| format!("--memory '{raw}' overflows MiB"))?,
        "t" | "tb" | "tib" => amount
            .checked_mul(1024 * 1024)
            .ok_or_else(|| format!("--memory '{raw}' overflows MiB"))?,
        "k" | "kb" | "kib" => amount / 1024,
        other => {
            return Err(format!(
                "invalid --memory unit '{other}' in '{raw}': expected K, M, G, or T"
            ));
        }
    };
    u32::try_from(mib).map_err(|_| format!("--memory '{raw}' exceeds u32 MiB range"))
}

/// Parsed CLI `--peer=<endpoint_id>@<ip>:<port>` override (also supporting optional
/// `<builder_id>=<endpoint_id>@<ip>:<port>` or `<builder_id>:<owner_id>=<endpoint_id>@<ip>:<port>`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PeerCliSpec {
    pub builder_id: Option<String>,
    pub owner_id: Option<String>,
    pub endpoint_id: EndpointId,
    pub socket_addr: SocketAddr,
}

impl PeerCliSpec {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        let Some((lhs, addr_str)) = trimmed.rsplit_once('@') else {
            return Err(format!(
                "invalid --peer '{raw}': expected <endpoint_id>@<ip>:<port>"
            ));
        };
        let socket_addr: SocketAddr = addr_str.trim().parse().map_err(|err| {
            format!("invalid socket address '{addr_str}' in --peer '{raw}': {err}")
        })?;
        let (builder_id, owner_id, ep_raw) = if let Some((id_part, ep_part)) = lhs.split_once('=') {
            let id_trimmed = id_part.trim();
            if id_trimmed.is_empty() {
                return Err(format!("empty builder id before '=' in --peer '{raw}'"));
            }
            if let Some((builder, owner)) = id_trimmed.split_once(':') {
                if builder.trim().is_empty() || owner.trim().is_empty() {
                    return Err(format!("invalid builder:owner prefix in --peer '{raw}'"));
                }
                (
                    Some(builder.trim().to_owned()),
                    Some(owner.trim().to_owned()),
                    ep_part.trim(),
                )
            } else {
                (Some(id_trimmed.to_owned()), None, ep_part.trim())
            }
        } else {
            (None, None, lhs.trim())
        };
        let ep_clean = ep_raw.strip_prefix("iroh://").unwrap_or(ep_raw);
        let endpoint_id: EndpointId = ep_clean.parse().map_err(|err| {
            format!("invalid Iroh EndpointId '{ep_raw}' in --peer '{raw}': {err}")
        })?;
        Ok(Self {
            builder_id,
            owner_id,
            endpoint_id,
            socket_addr,
        })
    }
}

/// Configuration for the live Iroh QUIC P2P Builder Pool daemon (`kiln pool daemon`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct P2pPoolDaemonConfig {
    pub socket_path: PathBuf,
    pub group: String,
    pub pool: String,
    pub builder_id: Option<String>,
    pub owner_id: Option<String>,
    pub admission_mode: P2pPoolAdmissionMode,
    pub quorum_min_builders: u8,
    pub relay_url: Option<String>,
    pub bind_ip: IpAddr,
    pub listen_port: u16,
    pub peer_port: Option<u16>,
    pub iroh_secret_key: Option<PathBuf>,
    pub executor_kind: P2pPoolExecutorKind,
    pub mantle_bin: PathBuf,
    pub nix_store_bin: PathBuf,
    pub state_dir: Option<PathBuf>,
    pub peers_file: Option<PathBuf>,
    pub peers: Vec<PeerCliSpec>,
    pub trusted_builder_keys: BTreeSet<String>,
    pub lend: Option<P2pPoolLendConfig>,
    pub initial_speed_milli: u64,
    pub peer_probe_timeout: Duration,
    pub probe_interval: Duration,
    pub rpc_timeout: Duration,
}

impl Default for P2pPoolDaemonConfig {
    fn default() -> Self {
        Self {
            socket_path: PathBuf::from(DEFAULT_P2P_POOL_SOCKET),
            group: "wheel".to_owned(),
            pool: DEFAULT_P2P_POOL_NAME.to_owned(),
            builder_id: None,
            owner_id: None,
            admission_mode: P2pPoolAdmissionMode::Quorum,
            quorum_min_builders: 2,
            relay_url: None,
            bind_ip: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            listen_port: 0,
            peer_port: None,
            iroh_secret_key: None,
            executor_kind: P2pPoolExecutorKind::Auto,
            mantle_bin: PathBuf::from("mantle"),
            nix_store_bin: PathBuf::from("nix-store"),
            state_dir: None,
            peers_file: None,
            peers: Vec::new(),
            trusted_builder_keys: BTreeSet::new(),
            lend: None,
            initial_speed_milli: 1_000,
            peer_probe_timeout: DEFAULT_PEER_PROBE_TIMEOUT,
            probe_interval: DEFAULT_PEER_PROBE_INTERVAL,
            rpc_timeout: DEFAULT_P2P_POOL_RPC_TIMEOUT,
        }
    }
}

impl P2pPoolDaemonConfig {
    /// Enforce fail-closed startup invariants matching `onix-core/modules/p2p-builder-pool/default.nix`.
    pub fn validate(&self) -> Result<(), String> {
        if self.socket_path.as_os_str().is_empty() {
            return Err("--socket must be non-empty".to_owned());
        }
        if self.group.trim().is_empty() {
            return Err("--group must be non-empty".to_owned());
        }
        if self.pool.trim().is_empty() {
            return Err("--pool must be non-empty".to_owned());
        }
        if self.peer_port == Some(0) {
            return Err("--peer-port must be in 1..=65535".to_owned());
        }
        if let Some(ref key_path) = self.iroh_secret_key
            && key_path.as_os_str().is_empty()
        {
            return Err("--iroh-secret-key must be non-empty".to_owned());
        }
        if self.mantle_bin.as_os_str().is_empty() {
            return Err("--mantle-bin must be non-empty".to_owned());
        }
        if self.nix_store_bin.as_os_str().is_empty() {
            return Err("--nix-store-bin must be non-empty".to_owned());
        }
        if self.admission_mode == P2pPoolAdmissionMode::Quorum && self.quorum_min_builders < 2 {
            return Err(
                "admission-mode='quorum' requires --quorum-min-builders >= 2 (fail-closed zero-trust boundary)"
                    .to_owned(),
            );
        }
        if self.admission_mode == P2pPoolAdmissionMode::TrustedFleet
            && self.trusted_builder_keys.is_empty()
        {
            return Err(
                "admission-mode='trusted-fleet' requires at least one --trusted-builder-key"
                    .to_owned(),
            );
        }
        if let Some(ref relay) = self.relay_url {
            relay
                .parse::<RelayUrl>()
                .map_err(|err| format!("invalid --relay URL '{relay}': {err}"))?;
        }
        if let Some(ref lend) = self.lend {
            lend.to_lending_cap().map_err(|err| err.to_string())?;
        }
        Ok(())
    }

    pub(super) fn effective_lending_cap(&self) -> Result<LendingCapSpec, P2pPoolError> {
        match &self.lend {
            Some(lend) => lend.to_lending_cap(),
            None => Ok(LendingCapSpec {
                cpus: 4,
                memory_mib: 8_192,
                max_jobs: 1,
            }),
        }
    }
}

fn hex_nibble_any_case(byte: u8) -> Option<u8> {
    hex_nibble_lower(byte.to_ascii_lowercase())
}

fn decode_hex_32(trimmed_hex: &str) -> Option<[u8; 32]> {
    if trimmed_hex.len() != 64 {
        return None;
    }
    let bytes = trimmed_hex.as_bytes();
    let mut out = [0u8; 32];
    for (idx, slot) in out.iter_mut().enumerate() {
        let hi_idx = idx.checked_mul(2)?;
        let lo_idx = hi_idx.checked_add(1)?;
        let hi = hex_nibble_any_case(*bytes.get(hi_idx)?)?;
        let lo = hex_nibble_any_case(*bytes.get(lo_idx)?)?;
        *slot = (hi << 4) | lo;
    }
    Some(out)
}

/// Load an Ed25519 Iroh secret key **read-only** (never creating or mutating the file).
///
/// Supports both:
/// - raw 32-byte binary key files (format of `<state_dir>/iroh-secret.key`), and
/// - 64-character hex ASCII key files trimmed of leading/trailing whitespace/newline
///   (format of `/var/lib/kiln-mantle/cas/iroh-secret.key` across the fleet).
///
/// Fails closed on unreadable files, wrong byte lengths, or invalid hex characters.
pub fn load_iroh_secret_key_readonly(path: &Path) -> Result<SecretKey, P2pPoolError> {
    let raw = fs::read(path).map_err(|err| {
        P2pPoolError::Transport(format!(
            "failed to read Iroh secret key {}: {err}",
            path.display()
        ))
    })?;
    if raw.len() == 32 {
        let bytes: [u8; 32] = raw.try_into().map_err(|_| {
            P2pPoolError::InvalidRequest(format!(
                "Iroh secret key {} had unexpected length",
                path.display()
            ))
        })?;
        return Ok(SecretKey::from_bytes(&bytes));
    }
    let text = std::str::from_utf8(&raw).map_err(|_| {
        P2pPoolError::InvalidRequest(format!(
            "Iroh secret key {} must be 32 raw bytes or 64 hex chars (found {} non-UTF-8 bytes)",
            path.display(),
            raw.len()
        ))
    })?;
    let trimmed = text.trim();
    let bytes = decode_hex_32(trimmed).ok_or_else(|| {
        P2pPoolError::InvalidRequest(format!(
            "Iroh secret key {} must be 32 raw bytes or 64 valid hex chars (found {} trimmed chars)",
            path.display(),
            trimmed.len()
        ))
    })?;
    Ok(SecretKey::from_bytes(&bytes))
}

/// Load a persisted 32-byte Ed25519 Iroh secret key from `<state_dir>/iroh-secret.key` or
/// generate and atomically persist a new key (mode `0o600`). When `state_dir` is `None`,
/// returns an ephemeral key.
pub fn load_or_create_iroh_secret_key(state_dir: Option<&Path>) -> Result<SecretKey, P2pPoolError> {
    let Some(dir) = state_dir else {
        let bytes = read_system_entropy_32()?;
        return Ok(SecretKey::from_bytes(&bytes));
    };

    fs::create_dir_all(dir).map_err(|err| {
        P2pPoolError::Transport(format!(
            "failed to create state directory {}: {err}",
            dir.display()
        ))
    })?;
    let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));

    let key_path = dir.join(IROH_SECRET_KEY_FILENAME);
    if key_path.exists() {
        let raw = fs::read(&key_path).map_err(|err| {
            P2pPoolError::Transport(format!(
                "failed to read persisted Iroh secret key {}: {err}",
                key_path.display()
            ))
        })?;
        let bytes: [u8; 32] = raw.try_into().map_err(|vec: Vec<u8>| {
            P2pPoolError::InvalidRequest(format!(
                "persisted Iroh secret key {} must be exactly 32 bytes, found {}",
                key_path.display(),
                vec.len()
            ))
        })?;
        return Ok(SecretKey::from_bytes(&bytes));
    }

    let bytes = read_system_entropy_32()?;
    let tmp_path = dir.join(format!("{IROH_SECRET_KEY_FILENAME}.tmp"));
    {
        let mut file = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp_path)
            .map_err(|err| {
                P2pPoolError::Transport(format!(
                    "failed to create temp Iroh secret key {}: {err}",
                    tmp_path.display()
                ))
            })?;
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600)).map_err(|err| {
            P2pPoolError::Transport(format!(
                "failed to set 0600 permissions on {}: {err}",
                tmp_path.display()
            ))
        })?;
        file.write_all(&bytes).map_err(|err| {
            P2pPoolError::Transport(format!(
                "failed to write Iroh secret key {}: {err}",
                tmp_path.display()
            ))
        })?;
        file.sync_all().map_err(|err| {
            P2pPoolError::Transport(format!(
                "failed to sync Iroh secret key {}: {err}",
                tmp_path.display()
            ))
        })?;
    }
    fs::rename(&tmp_path, &key_path).map_err(|err| {
        P2pPoolError::Transport(format!(
            "failed to rename {} to {}: {err}",
            tmp_path.display(),
            key_path.display()
        ))
    })?;
    Ok(SecretKey::from_bytes(&bytes))
}

#[allow(
    unknown_lints,
    ambient_random,
    reason = "live Iroh daemon generates Ed25519 identity and link-code nonces from OS entropy"
)]
pub(super) fn read_system_entropy_32() -> Result<[u8; 32], P2pPoolError> {
    let mut buf = [0u8; 32];
    let mut file = fs::File::open("/dev/urandom")
        .map_err(|err| P2pPoolError::Transport(format!("failed to open /dev/urandom: {err}")))?;
    file.read_exact(&mut buf).map_err(|err| {
        P2pPoolError::Transport(format!("failed to read 32 bytes from /dev/urandom: {err}"))
    })?;
    Ok(buf)
}

pub(super) fn default_host_identifier(endpoint_id: EndpointId) -> String {
    if let Ok(raw) = fs::read_to_string("/proc/sys/kernel/hostname") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    let hex = endpoint_id.to_string();
    let prefix: String = hex.chars().take(12).collect();
    format!("kiln-{prefix}")
}

pub(super) fn default_local_system() -> &'static str {
    #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
    {
        "x86_64-linux"
    }
    #[cfg(all(target_arch = "aarch64", target_os = "linux"))]
    {
        "aarch64-linux"
    }
    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    {
        "aarch64-darwin"
    }
    #[cfg(all(target_arch = "x86_64", target_os = "macos"))]
    {
        "x86_64-darwin"
    }
    #[cfg(not(any(
        all(target_arch = "x86_64", target_os = "linux"),
        all(target_arch = "aarch64", target_os = "linux"),
        all(target_arch = "aarch64", target_os = "macos"),
        all(target_arch = "x86_64", target_os = "macos"),
    )))]
    {
        "unknown-linux"
    }
}

pub(super) fn is_nix_system_capability(cap: &str) -> bool {
    matches!(
        cap,
        "x86_64-linux" | "aarch64-linux" | "x86_64-darwin" | "aarch64-darwin"
    )
}

pub(super) fn build_peer_dial_target(
    peer_id: EndpointId,
    direct_addr: Option<SocketAddr>,
    relay_url: Option<&RelayUrl>,
) -> Option<PeerDialTarget> {
    if let Some(sock) = direct_addr {
        let mut addr = EndpointAddr::new(peer_id).with_ip_addr(sock);
        if let Some(relay) = relay_url {
            addr = addr.with_relay_url(relay.clone());
        }
        Some(PeerDialTarget::DirectAddr(addr))
    } else {
        relay_url.map(|relay| PeerDialTarget::RelayFirst {
            peer_id,
            relay_url: relay.clone(),
        })
    }
}
