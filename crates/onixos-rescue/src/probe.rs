//! Direct-LAN Ed25519-authenticated `/onix/rescue/1` Iroh QUIC `probe` client.
//!
//! Connects directly to a host's `onixos-rescue-iroh.service` over Iroh QUIC
//! (`RelayMode::Disabled`, explicit direct socket address), sends a read-only
//! [`RescueRequest::Status`] RPC authenticated by the caller's Ed25519 secret key,
//! validates the returned [`RescueStatusPayload`], and produces a structured
//! Rising-Tide `cross_host_live` observation with explicit `non_claims`.

#![forbid(unsafe_code)]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode};
use onix_fleet_wire_core::{
    DiskHealthReport, parse_ed25519_public_key_hex, validate_nix_store_path,
};
use serde::{Deserialize, Serialize};

use crate::allowlist::load_secret_key_from_file;
use crate::protocol::{
    BlessedGenerationState, FORBIDDEN_RESCUE_HTTP_PORT, MAX_RESCUE_FRAME_BYTES, RESCUE_ALPN_STR,
    RescueError, RescueRequest, RescueResponse, RescueStatusPayload, RollbackAttemptsState,
};
use crate::transport::RescueClient;

/// Schema identifier for structured `onixos-rescue probe --json` reports.
pub const RESCUE_PROBE_REPORT_SCHEMA: &str = "onix.rescue-probe.v1";
/// Default end-to-end timeout in seconds for `onixos-rescue probe`.
pub const DEFAULT_PROBE_TIMEOUT_SECS: u64 = 10;
/// Maximum permitted timeout in seconds for `onixos-rescue probe`.
pub const MAX_PROBE_TIMEOUT_SECS: u64 = 300;
/// Rising-Tide verification class emitted by a live direct-LAN `/onix/rescue/1` probe.
pub const PROBE_VERIFICATION_CLASS_CROSS_HOST_LIVE: &str = "cross_host_live";
/// Canonical direct-LAN transport identifier for `/onix/rescue/1` probes.
pub const PROBE_TRANSPORT_IROH_QUIC_DIRECT: &str = "iroh_quic_direct";

/// Explicit Rising-Tide non-claims carried on every `onixos-rescue probe` report.
pub const RESCUE_PROBE_NON_CLAIMS: &[&str] = &[
    "Read-only /onix/rescue/1 Status probe does not mutate host generations, boot entries, or GC state.",
    "Direct-LAN Iroh QUIC reachability does not prove fresh physical-host cold boot or deterministic ChaosControl VM execution.",
    "Probe observation reflects remote rescue daemon state at probe time and does not verify unprobed systemd units or Aspen Vault unseal state.",
];

/// Validated configuration for a direct-LAN `/onix/rescue/1` probe.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RescueProbeConfig {
    pub target_endpoint_id: EndpointId,
    pub direct_addr: SocketAddr,
    pub key_file: PathBuf,
    pub alpn: String,
    pub timeout: Duration,
}

impl RescueProbeConfig {
    /// Fail-closed validation of probe target, ALPN, key path, and timeout bounds.
    ///
    /// # Errors
    /// Returns [`RescueError::InvalidRequest`] or [`RescueError::InvalidBounds`] on invalid inputs.
    pub fn validate(&self) -> Result<(), RescueError> {
        let _addr = validate_direct_addr(self.direct_addr)?;
        if self.key_file.as_os_str().is_empty() {
            return Err(RescueError::InvalidRequest {
                reason: "probe requires a non-empty --key-file path".to_owned(),
            });
        }
        if self.alpn != RESCUE_ALPN_STR {
            return Err(RescueError::InvalidRequest {
                reason: format!(
                    "unsupported --alpn '{}': expected '{RESCUE_ALPN_STR}'",
                    self.alpn
                ),
            });
        }
        let max_timeout = Duration::from_secs(MAX_PROBE_TIMEOUT_SECS);
        if self.timeout.is_zero() || self.timeout > max_timeout {
            return Err(RescueError::InvalidBounds {
                reason: format!("probe timeout must be in [1, {MAX_PROBE_TIMEOUT_SECS}] seconds"),
            });
        }
        Ok(())
    }
}

/// Rising-Tide `cross_host_live` observation produced by a verified `/onix/rescue/1` probe.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrossHostLiveObservation {
    pub verification_class: String,
    pub transport: String,
    pub alpn: String,
    pub caller_endpoint_id: String,
    pub target_endpoint_id: String,
    pub direct_addr: String,
    pub rtt_ms: u64,
    pub current_system: String,
    pub blessed_generation: Option<BlessedGenerationState>,
    pub non_claims: Vec<String>,
}

/// Complete structured JSON output for a successful `onixos-rescue probe`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RescueProbeReport {
    pub schema: String,
    pub status: String,
    pub verification_class: String,
    pub alpn: String,
    pub caller_endpoint_id: String,
    pub target_endpoint_id: String,
    pub direct_addr: String,
    pub rtt_ms: u64,
    pub current_system: String,
    pub blessed_generation: Option<BlessedGenerationState>,
    pub disk_health: DiskHealthReport,
    pub rollback_attempts: RollbackAttemptsState,
    pub observation: CrossHostLiveObservation,
    pub non_claims: Vec<String>,
}

/// Structured fail-closed JSON output when `onixos-rescue probe --json` is denied or fails.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RescueProbeErrorReport {
    pub schema: String,
    pub status: String,
    pub error_code: String,
    pub error: String,
    pub target_endpoint_id: String,
    pub direct_addr: String,
    pub non_claims: Vec<String>,
}

/// Parse and validate a target Iroh Ed25519 [`EndpointId`] from canonical lowercase 64-hex.
///
/// # Errors
/// Returns [`RescueError::InvalidRequest`] if not canonical lowercase 64-hex or not on the Ed25519 curve.
pub fn parse_target_endpoint_id(raw: &str) -> Result<EndpointId, RescueError> {
    let verifying_key = parse_ed25519_public_key_hex(raw, "--endpoint-id").map_err(|err| {
        RescueError::InvalidRequest {
            reason: err.to_string(),
        }
    })?;
    EndpointId::from_bytes(verifying_key.as_bytes()).map_err(|err| RescueError::InvalidRequest {
        reason: format!("invalid --endpoint-id bytes: {err}"),
    })
}

/// Validate a direct-LAN `<IP:PORT>` socket address fail-closed.
///
/// Rejects unspecified IPs (`0.0.0.0`, `::`), port `0`, and forbidden HTTP port `7782`.
///
/// # Errors
/// Returns [`RescueError::InvalidRequest`] on forbidden or unroutable addresses.
pub fn validate_direct_addr(addr: SocketAddr) -> Result<SocketAddr, RescueError> {
    if addr.ip().is_unspecified() {
        return Err(RescueError::InvalidRequest {
            reason: format!(
                "invalid --direct-addr '{addr}': target IP must not be unspecified (0.0.0.0 or ::)"
            ),
        });
    }
    let port = addr.port();
    if port == 0 || port == FORBIDDEN_RESCUE_HTTP_PORT {
        return Err(RescueError::InvalidRequest {
            reason: format!(
                "invalid --direct-addr port {port}: port must be non-zero and not {FORBIDDEN_RESCUE_HTTP_PORT}"
            ),
        });
    }
    Ok(addr)
}

/// Fail-closed verification of a wire [`RescueResponse`] returned to a `Status` probe.
///
/// # Errors
/// Returns [`RescueError`] if the daemon returned an error, unexpected variant, or invalid
/// store-path / blessed-generation metadata.
pub fn verify_status_response(
    response: RescueResponse,
) -> Result<RescueStatusPayload, RescueError> {
    match response {
        RescueResponse::Status(payload) => {
            validate_nix_store_path(&payload.current_system).map_err(|err| {
                RescueError::StateCorrupt {
                    path: "remote:current-system".to_owned(),
                    detail: format!("invalid remote current_system store path: {err}"),
                }
            })?;
            if let Some(blessed) = &payload.blessed_generation {
                blessed.validate("remote:blessed-generation.json")?;
            }
            Ok(payload)
        }
        RescueResponse::Error { code, message } => Err(RescueError::Transport {
            detail: format!("remote rescue daemon returned error ({code}): {message}"),
        }),
        RescueResponse::Gc(_) | RescueResponse::Rollback(_) | RescueResponse::Reboot(_) => {
            Err(RescueError::Transport {
                detail: "remote rescue daemon returned unexpected non-status response variant"
                    .to_owned(),
            })
        }
    }
}

/// Build a canonical [`RescueProbeReport`] from a verified [`RescueStatusPayload`].
#[must_use]
pub fn build_probe_report(
    caller_endpoint_id: EndpointId,
    target_endpoint_id: EndpointId,
    direct_addr: SocketAddr,
    rtt_ms: u64,
    payload: RescueStatusPayload,
) -> RescueProbeReport {
    let non_claims: Vec<String> = RESCUE_PROBE_NON_CLAIMS
        .iter()
        .map(|entry| (*entry).to_owned())
        .collect();
    let caller_hex = caller_endpoint_id.to_string();
    let target_hex = target_endpoint_id.to_string();
    let addr_str = direct_addr.to_string();
    let observation = CrossHostLiveObservation {
        verification_class: PROBE_VERIFICATION_CLASS_CROSS_HOST_LIVE.to_owned(),
        transport: PROBE_TRANSPORT_IROH_QUIC_DIRECT.to_owned(),
        alpn: RESCUE_ALPN_STR.to_owned(),
        caller_endpoint_id: caller_hex.clone(),
        target_endpoint_id: target_hex.clone(),
        direct_addr: addr_str.clone(),
        rtt_ms,
        current_system: payload.current_system.clone(),
        blessed_generation: payload.blessed_generation.clone(),
        non_claims: non_claims.clone(),
    };

    RescueProbeReport {
        schema: RESCUE_PROBE_REPORT_SCHEMA.to_owned(),
        status: "ok".to_owned(),
        verification_class: PROBE_VERIFICATION_CLASS_CROSS_HOST_LIVE.to_owned(),
        alpn: RESCUE_ALPN_STR.to_owned(),
        caller_endpoint_id: caller_hex,
        target_endpoint_id: target_hex,
        direct_addr: addr_str,
        rtt_ms,
        current_system: payload.current_system,
        blessed_generation: payload.blessed_generation,
        disk_health: payload.disk_health,
        rollback_attempts: payload.rollback_attempts,
        observation,
        non_claims,
    }
}

/// Determine whether a [`RescueError`] reflects an explicit peer allowlist denial (`403`).
#[must_use]
pub fn is_peer_denied_error(err: &RescueError) -> bool {
    match err {
        RescueError::Transport { detail } => {
            let lower = detail.to_ascii_lowercase();
            lower.contains("peer not allowlisted")
                || lower.contains("application closed")
                || lower.contains("code 403")
                || lower.contains("(403)")
                || lower.contains("close(403")
        }
        _ => false,
    }
}

/// Build a structured fail-closed [`RescueProbeErrorReport`] for `--json` callers.
#[must_use]
pub fn build_probe_error_report(
    target_endpoint_id: EndpointId,
    direct_addr: SocketAddr,
    err: &RescueError,
) -> RescueProbeErrorReport {
    let status = if is_peer_denied_error(err) {
        "denied"
    } else {
        "error"
    };
    let non_claims = RESCUE_PROBE_NON_CLAIMS
        .iter()
        .map(|entry| (*entry).to_owned())
        .collect();
    RescueProbeErrorReport {
        schema: RESCUE_PROBE_REPORT_SCHEMA.to_owned(),
        status: status.to_owned(),
        error_code: err.code().to_owned(),
        error: err.to_string(),
        target_endpoint_id: target_endpoint_id.to_string(),
        direct_addr: direct_addr.to_string(),
        non_claims,
    }
}

fn ephemeral_client_bind_addr(target: SocketAddr) -> SocketAddr {
    match target {
        SocketAddr::V4(v4) if v4.ip().is_loopback() => {
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)
        }
        SocketAddr::V4(_) => SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
        SocketAddr::V6(v6) if v6.ip().is_loopback() => {
            SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 0)
        }
        SocketAddr::V6(_) => SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0),
    }
}

/// Execute a live direct-LAN `/onix/rescue/1` Ed25519-authenticated `Status` probe over Iroh QUIC.
///
/// Zero relay dependency: binds an ephemeral local Iroh endpoint with `RelayMode::Disabled`,
/// dials `config.target_endpoint_id` directly at `config.direct_addr` using the Ed25519 secret key
/// loaded symlink-safely from `config.key_file`, verifies the `Status` response, and always closes
/// the local endpoint before returning.
///
/// # Errors
/// Returns [`RescueError`] on invalid config, key-file errors, peer denial, response validation
/// failure, transport error, or timeout.
pub async fn execute_rescue_probe(
    config: &RescueProbeConfig,
) -> Result<RescueProbeReport, RescueError> {
    config.validate()?;
    let secret_key = load_secret_key_from_file(&config.key_file)?;
    let caller_endpoint_id = secret_key.public();

    let bind_addr = ephemeral_client_bind_addr(config.direct_addr);
    let endpoint = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .secret_key(secret_key)
        .bind_addr(bind_addr)
        .map_err(|err| RescueError::Transport {
            detail: format!("failed to configure probe client bind_addr {bind_addr}: {err}"),
        })?
        .bind()
        .await
        .map_err(|err| RescueError::Transport {
            detail: format!("failed to bind probe client Iroh endpoint: {err}"),
        })?;

    let peer_addr = EndpointAddr::new(config.target_endpoint_id).with_ip_addr(config.direct_addr);
    let client =
        RescueClient::new(endpoint.clone()).with_bounds(MAX_RESCUE_FRAME_BYTES, config.timeout)?;

    let started = Instant::now();
    let rpc_result = client.send_request(peer_addr, &RescueRequest::Status).await;
    let rtt_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

    endpoint.close().await;

    let response = rpc_result?;
    let payload = verify_status_response(response)?;
    Ok(build_probe_report(
        caller_endpoint_id,
        config.target_endpoint_id,
        config.direct_addr,
        rtt_ms,
        payload,
    ))
}

#[cfg(test)]
mod tests {
    use iroh::SecretKey;
    use onix_fleet_wire_core::{DEFAULT_MIN_FREE_BYTES, evaluate_disk_health};

    use super::*;

    const GOOD_SYS: &str = "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-nixos-system-aspen1-25.05";
    const GOOD_BLESSED: &str =
        "/nix/store/zyxwvsqrpnmlkjihgfdcba9876543210-nixos-system-aspen1-25.05";

    #[test]
    fn target_endpoint_id_and_direct_addr_validate_fail_closed() -> Result<(), RescueError> {
        let sk = SecretKey::from_bytes(&[42u8; 32]);
        let hex = sk.public().to_string();
        assert_eq!(parse_target_endpoint_id(&hex)?, sk.public());
        assert!(parse_target_endpoint_id(&hex.to_ascii_uppercase()).is_err());
        assert!(parse_target_endpoint_id("deadbeef").is_err());

        let valid_v4: SocketAddr =
            "192.168.1.52:9429"
                .parse()
                .map_err(|err| RescueError::InvalidRequest {
                    reason: format!("{err}"),
                })?;
        assert_eq!(validate_direct_addr(valid_v4)?, valid_v4);

        for bad in [
            "0.0.0.0:9429",
            "[::]:9429",
            "192.168.1.52:0",
            "192.168.1.52:7782",
        ] {
            let parsed: SocketAddr = bad.parse().map_err(|err| RescueError::InvalidRequest {
                reason: format!("{err}"),
            })?;
            assert!(
                validate_direct_addr(parsed).is_err(),
                "expected reject for {bad}"
            );
        }
        Ok(())
    }

    #[test]
    fn verify_status_response_rejects_corrupt_store_paths_and_error_frames()
    -> Result<(), RescueError> {
        let healthy = evaluate_disk_health(
            20 * DEFAULT_MIN_FREE_BYTES,
            100 * DEFAULT_MIN_FREE_BYTES,
            DEFAULT_MIN_FREE_BYTES,
        );
        let guard = RollbackAttemptsState {
            attempts: 0,
            max_attempts: 1,
            last_target_generation: None,
            exhausted: false,
        };

        let valid_payload = RescueStatusPayload {
            disk_health: healthy.clone(),
            current_system: GOOD_SYS.to_owned(),
            blessed_generation: Some(BlessedGenerationState {
                generation: GOOD_BLESSED.to_owned(),
                generation_blake3: Some("a".repeat(64)),
                blessed_at: Some("2026-12-20T00:00:00Z".to_owned()),
                host: Some("aspen1".to_owned()),
            }),
            rollback_attempts: guard.clone(),
        };
        let verified = verify_status_response(RescueResponse::Status(valid_payload.clone()))?;
        assert_eq!(verified, valid_payload);

        let report = build_probe_report(
            SecretKey::from_bytes(&[1u8; 32]).public(),
            SecretKey::from_bytes(&[2u8; 32]).public(),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 52)), 9429),
            7,
            verified,
        );
        assert_eq!(report.status, "ok");
        assert_eq!(
            report.verification_class,
            PROBE_VERIFICATION_CLASS_CROSS_HOST_LIVE
        );
        assert_eq!(
            report.observation.verification_class,
            PROBE_VERIFICATION_CLASS_CROSS_HOST_LIVE
        );
        assert_eq!(report.rtt_ms, 7);
        assert!(!report.non_claims.is_empty());
        assert_eq!(report.non_claims, report.observation.non_claims);

        let bad_sys = RescueStatusPayload {
            disk_health: healthy,
            current_system: "/etc/passwd".to_owned(),
            blessed_generation: None,
            rollback_attempts: guard,
        };
        assert!(matches!(
            verify_status_response(RescueResponse::Status(bad_sys)),
            Err(RescueError::StateCorrupt { .. })
        ));

        assert!(matches!(
            verify_status_response(RescueResponse::Error {
                code: "io_error".to_owned(),
                message: "disk unreadable".to_owned(),
            }),
            Err(RescueError::Transport { .. })
        ));
        Ok(())
    }
}
