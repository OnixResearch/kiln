use std::collections::BTreeSet;
use std::net::Ipv4Addr;

use onix_fleet_wire_core::IrohFleetConfig;
use onix_fleet_wire_core::hex::is_canonical_blake3_hex;
use serde::{Deserialize, Serialize};

use super::error::AspenBridgeError;
use super::preflight::is_valid_host_identifier;
use super::promotion_proof::parse_strict_ed25519_public_key_hex;
use super::systemd_dag::domain_blake3_canonical_json;
use super::{
    CANONICAL_FLEET_NAMESPACES, DEFAULT_VAULT_IROH_PORT, FLEET_WORLD_DELTA_REQUEST_DOMAIN,
    FLEET_WORLD_DELTA_REQUEST_SCHEMA, GENESIS_WORLD_HEAD_BLAKE3, LOCAL_VAULT_HTTP_ENDPOINT,
    VAULT_ALPN, VAULT_FAILOVER_PLAN_DOMAIN, VAULT_FAILOVER_PLAN_SCHEMA,
};

// ---------------------------------------------------------------------------
// 3. Aspen World Sync & 5-Node Direct-LAN Iroh Vault Failover Planner
// ---------------------------------------------------------------------------

/// Transport class for one ordered Vault endpoint in [`VaultFailoverPlan`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VaultEndpointKind {
    /// Local host loopback replica (`http://127.0.0.1:8443`).
    LocalHttpLoopback,
    /// Direct RFC1918 LAN Iroh QUIC peer endpoint (`iroh://<eid>@<lan_ipv4>:8444`).
    DirectLanIrohVault,
}

/// One ordered failover endpoint in [`VaultFailoverPlan`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct VaultFailoverEndpoint {
    pub priority: u32,
    pub host: String,
    pub kind: VaultEndpointKind,
    pub uri: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan_ipv4: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alpn: Option<String>,
    pub raft_voter: bool,
}

/// Verified quorum topology for a fleet Vault failover plan.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum VaultQuorumMode {
    /// Odd Raft voter cohort (`voters >= 3 && voters % 2 == 1`) with strict majority threshold.
    OddRaftVoterQuorum {
        voters: u64,
        quorum_threshold: u64,
        total_replicas: u64,
    },
    /// Non-Raft local-primary + direct-LAN peer replica failover (`>= 1` local + `>= 1` peer).
    LocalPlusPeerReplicas {
        total_replicas: u64,
        remote_peers: u64,
    },
}

/// Canonical Aspen fleet `WorldHead` epoch cursor used to request O(log N) Merkle deltas.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FleetWorldEpoch {
    pub epoch: u64,
    pub world_head_blake3: String,
}

impl FleetWorldEpoch {
    /// Construct the epoch-0 genesis cursor with the all-zero BLAKE3 root.
    #[must_use]
    pub fn genesis() -> Self {
        Self {
            epoch: 0,
            world_head_blake3: GENESIS_WORLD_HEAD_BLAKE3.to_owned(),
        }
    }

    /// Validate that `world_head_blake3` is canonical lowercase 64-hex.
    ///
    /// # Errors
    /// Returns [`AspenBridgeError::InvalidDigest`] if malformed.
    pub fn validate(&self) -> Result<(), AspenBridgeError> {
        if !is_canonical_blake3_hex(&self.world_head_blake3) {
            return Err(AspenBridgeError::InvalidDigest {
                field: "world_head_blake3".to_owned(),
            });
        }
        Ok(())
    }
}

/// Canonical Aspen World Plane delta sync request addressed to a direct-LAN peer.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FleetWorldDeltaRequest {
    pub schema: String,
    pub requester_host: String,
    pub requester_endpoint_id: String,
    pub target_peer_host: String,
    pub target_peer_endpoint: String,
    pub from_epoch: FleetWorldEpoch,
    pub target_namespaces: Vec<String>,
    pub request_blake3: String,
}

/// Deterministic direct-LAN Iroh Vault failover plan constructed from `iroh-fleet.json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct VaultFailoverPlan {
    pub schema: String,
    pub local_host: String,
    pub local_endpoint_id: String,
    pub local_lan_ipv4: String,
    pub vault_alpn: String,
    pub vault_iroh_port: u16,
    pub quorum: VaultQuorumMode,
    pub endpoints: Vec<VaultFailoverEndpoint>,
    pub plan_blake3: String,
}

/// Strictly validate that `raw_ip` is an RFC1918 direct-LAN IPv4 address, explicitly
/// rejecting unspecified `0.0.0.0`, Tailscale CGNAT `100.64.0.0/10`, loopback, link-local,
/// and public addresses.
///
/// # Errors
/// Returns [`AspenBridgeError`] naming the rejected address class.
pub fn validate_direct_lan_ipv4(host: &str, raw_ip: &str) -> Result<Ipv4Addr, AspenBridgeError> {
    let trimmed = raw_ip.trim();
    let ip: Ipv4Addr = trimmed
        .parse()
        .map_err(|err| AspenBridgeError::InvalidPeerIp {
            host: host.to_owned(),
            ip: trimmed.to_owned(),
            reason: format!("not a valid IPv4 address: {err}"),
        })?;
    if ip.is_unspecified() {
        return Err(AspenBridgeError::UnspecifiedIpDisallowed {
            host: host.to_owned(),
            ip: ip.to_string(),
        });
    }
    let octets = ip.octets();
    if octets[0] == 100 && (64..=127).contains(&octets[1]) {
        return Err(AspenBridgeError::TailscaleCgnatDisallowed {
            host: host.to_owned(),
            ip: ip.to_string(),
        });
    }
    let is_rfc1918 = octets[0] == 10
        || (octets[0] == 172 && (16..=31).contains(&octets[1]))
        || (octets[0] == 192 && octets[1] == 168);
    if !is_rfc1918 {
        return Err(AspenBridgeError::InvalidPeerIp {
            host: host.to_owned(),
            ip: ip.to_string(),
            reason: "must be an RFC1918 private LAN IPv4 address (10/8, 172.16/12, or 192.168/16)"
                .to_owned(),
        });
    }
    Ok(ip)
}

/// Enforce that a peer endpoint URI contains NO Tailscale CGNAT (`100.64.0.0/10`),
/// NO unspecified `0.0.0.0`, and NO DNS hostnames (such as `*.ts.net`).
///
/// Accepts either:
/// - Bare `iroh://<64-hex-ed25519>` (valid non-weak EndpointId with no IP/hostname), OR
/// - Direct IPv4 address literal (`iroh://<eid>@<rfc1918>:<port>`, `http(s)://<rfc1918>:<port>`,
///   `<rfc1918>:<port>`), allowing `127.0.0.1` only when `allow_loopback` is true.
fn validate_peer_endpoint_uri(
    host: &str,
    endpoint_key: &str,
    uri: &str,
    allow_loopback: bool,
) -> Result<(), AspenBridgeError> {
    let trimmed = uri.trim();
    if let Some(after_iroh) = trimmed.strip_prefix("iroh://") {
        let authority = after_iroh.split_once('/').map_or(after_iroh, |(a, _)| a);
        if let Some((eid_part, host_port)) = authority.split_once('@') {
            let _vk = parse_strict_ed25519_public_key_hex(eid_part, endpoint_key)?;
            let host_part = host_port.rsplit_once(':').map_or(host_port, |(h, _)| h);
            let Ok(ip) = host_part.parse::<Ipv4Addr>() else {
                return Err(AspenBridgeError::DisallowedEndpointHostname {
                    host: host.to_owned(),
                    endpoint_key: endpoint_key.to_owned(),
                    uri: trimmed.to_owned(),
                });
            };
            if allow_loopback && ip.is_loopback() {
                return Ok(());
            }
            let _ = validate_direct_lan_ipv4(host, &ip.to_string())?;
            return Ok(());
        }
        // Bare `iroh://<64-hex>` without IP literal: must be a valid non-weak Ed25519 EndpointId.
        if parse_strict_ed25519_public_key_hex(authority, endpoint_key).is_ok() {
            return Ok(());
        }
        return Err(AspenBridgeError::DisallowedEndpointHostname {
            host: host.to_owned(),
            endpoint_key: endpoint_key.to_owned(),
            uri: trimmed.to_owned(),
        });
    }

    let after_scheme = trimmed.split_once("://").map_or(trimmed, |(_, rest)| rest);
    let authority = after_scheme
        .split_once('/')
        .map_or(after_scheme, |(auth, _)| auth);
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    let host_part = host_port.rsplit_once(':').map_or(host_port, |(h, _)| h);
    let Ok(ip) = host_part.parse::<Ipv4Addr>() else {
        return Err(AspenBridgeError::DisallowedEndpointHostname {
            host: host.to_owned(),
            endpoint_key: endpoint_key.to_owned(),
            uri: trimmed.to_owned(),
        });
    };
    if allow_loopback && ip.is_loopback() {
        return Ok(());
    }
    let _ = validate_direct_lan_ipv4(host, &ip.to_string())?;
    Ok(())
}

impl VaultFailoverPlan {
    /// Construct a validated direct-LAN Iroh Vault failover plan for `local_host` from an
    /// `onix.iroh-fleet.v1` manifest.
    ///
    /// - Places local loopback replica `http://127.0.0.1:8443` at priority `0`.
    /// - Appends direct-LAN Iroh `/onix/vault/1` peers (`iroh://<eid>@<lan_ipv4>:<port>`),
    ///   ordering Raft voters first and tie-breaking lexicographically by hostname.
    /// - Rejects Tailscale CGNAT (`100.64.0.0/10`), `0.0.0.0`, non-RFC1918 IPs, DNS
    ///   hostnames (e.g. `*.ts.net`) in any `peer.endpoints` entry, duplicate LAN IPs,
    ///   missing local host, and broken quorum topologies fail-closed.
    ///
    /// # Errors
    /// Returns [`AspenBridgeError`] on any manifest, IP, hostname, ALPN, or quorum violation.
    pub fn from_fleet_manifest(
        manifest: &IrohFleetConfig,
        local_host: &str,
    ) -> Result<Self, AspenBridgeError> {
        manifest
            .validate()
            .map_err(|err| AspenBridgeError::InvalidFleetManifest {
                detail: err.to_string(),
            })?;
        if !is_valid_host_identifier(local_host) {
            return Err(AspenBridgeError::InvalidHostName {
                host: local_host.to_owned(),
            });
        }

        let vault_iroh_port = manifest
            .alpns
            .iter()
            .find(|entry| entry.alpn == VAULT_ALPN)
            .map_or(DEFAULT_VAULT_IROH_PORT, |entry| entry.udp_port);
        if vault_iroh_port == 0 {
            return Err(AspenBridgeError::InvalidVaultPort {
                port: vault_iroh_port,
            });
        }

        let mut seen_ips: BTreeSet<Ipv4Addr> = BTreeSet::new();
        let mut local_peer: Option<(String, String, bool)> = None;
        let mut remote_peers: Vec<(bool, String, String, String)> = Vec::new();
        let mut raft_voter_count: u64 = 0;

        for peer in &manifest.peers {
            let eid = peer
                .effective_endpoint_id()
                .map_err(|err| AspenBridgeError::InvalidFleetManifest {
                    detail: err.to_string(),
                })?
                .to_owned();
            let _strict_vk = parse_strict_ed25519_public_key_hex(&eid, "peer.endpoint_id")?;
            let Some(raw_ip) = peer.lan_ipv4.as_deref() else {
                return Err(AspenBridgeError::MissingPeerLanIp {
                    host: peer.host.clone(),
                });
            };
            let ip = validate_direct_lan_ipv4(&peer.host, raw_ip)?;
            if !seen_ips.insert(ip) {
                return Err(AspenBridgeError::DuplicatePeerLanIp { ip: ip.to_string() });
            }
            if let Some(alpn) = peer.vault_alpn.as_deref()
                && alpn != VAULT_ALPN
            {
                return Err(AspenBridgeError::InvalidVaultAlpn {
                    host: peer.host.clone(),
                    alpn: alpn.to_owned(),
                });
            }
            if let Some(endpoints_map) = &peer.endpoints {
                for (endpoint_key, uri) in endpoints_map {
                    let allow_loopback = peer.host == local_host && endpoint_key == "vault";
                    validate_peer_endpoint_uri(&peer.host, endpoint_key, uri, allow_loopback)?;
                }
            }
            if peer.raft_voter {
                raft_voter_count = raft_voter_count.saturating_add(1);
            }
            if peer.host == local_host {
                local_peer = Some((eid, ip.to_string(), peer.raft_voter));
            } else {
                remote_peers.push((peer.raft_voter, peer.host.clone(), eid, ip.to_string()));
            }
        }

        let Some((local_endpoint_id, local_lan_ipv4, local_is_voter)) = local_peer else {
            return Err(AspenBridgeError::UnknownLocalHost {
                host: local_host.to_owned(),
            });
        };

        let total_replicas = u64::try_from(manifest.peers.len()).unwrap_or(u64::MAX);
        let remote_count = u64::try_from(remote_peers.len()).unwrap_or(u64::MAX);
        let quorum = if raft_voter_count > 0 {
            if raft_voter_count < 3 || raft_voter_count.is_multiple_of(2) {
                return Err(AspenBridgeError::InvalidVoterQuorum {
                    voters: raft_voter_count,
                });
            }
            VaultQuorumMode::OddRaftVoterQuorum {
                voters: raft_voter_count,
                quorum_threshold: raft_voter_count / 2 + 1,
                total_replicas,
            }
        } else if remote_count >= 1 {
            VaultQuorumMode::LocalPlusPeerReplicas {
                total_replicas,
                remote_peers: remote_count,
            }
        } else {
            return Err(AspenBridgeError::InsufficientQuorum {
                total_replicas,
                voters: raft_voter_count,
                reason: "requires >= 3 odd Raft voters or >= 1 local + >= 1 remote peer replica"
                    .to_owned(),
            });
        };

        // Sort remote peers deterministically: Raft voters first, then hostname ascending.
        remote_peers.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

        let mut endpoints = Vec::with_capacity(remote_peers.len().saturating_add(1));
        endpoints.push(VaultFailoverEndpoint {
            priority: 0,
            host: local_host.to_owned(),
            kind: VaultEndpointKind::LocalHttpLoopback,
            uri: LOCAL_VAULT_HTTP_ENDPOINT.to_owned(),
            endpoint_id: Some(local_endpoint_id.clone()),
            lan_ipv4: Some(local_lan_ipv4.clone()),
            alpn: None,
            raft_voter: local_is_voter,
        });

        for (idx, (is_voter, peer_host, eid, lan_ip)) in remote_peers.into_iter().enumerate() {
            let priority = u32::try_from(idx.saturating_add(1)).unwrap_or(u32::MAX);
            endpoints.push(VaultFailoverEndpoint {
                priority,
                host: peer_host,
                kind: VaultEndpointKind::DirectLanIrohVault,
                uri: format!("iroh://{eid}@{lan_ip}:{vault_iroh_port}"),
                endpoint_id: Some(eid),
                lan_ipv4: Some(lan_ip),
                alpn: Some(VAULT_ALPN.to_owned()),
                raft_voter: is_voter,
            });
        }

        let plan_payload = serde_json::json!({
            "schema": VAULT_FAILOVER_PLAN_SCHEMA,
            "local_host": local_host,
            "local_endpoint_id": local_endpoint_id,
            "local_lan_ipv4": local_lan_ipv4,
            "vault_alpn": VAULT_ALPN,
            "vault_iroh_port": vault_iroh_port,
            "quorum": quorum,
            "endpoints": endpoints,
        });
        let plan_blake3 = domain_blake3_canonical_json(VAULT_FAILOVER_PLAN_DOMAIN, &plan_payload)?;

        Ok(Self {
            schema: VAULT_FAILOVER_PLAN_SCHEMA.to_owned(),
            local_host: local_host.to_owned(),
            local_endpoint_id,
            local_lan_ipv4,
            vault_alpn: VAULT_ALPN.to_owned(),
            vault_iroh_port,
            quorum,
            endpoints,
            plan_blake3,
        })
    }

    /// Return the ordered list of failover endpoint URIs (local HTTP loopback first,
    /// followed by direct-LAN Iroh `/onix/vault/1` peers).
    #[must_use]
    pub fn ordered_uris(&self) -> Vec<String> {
        self.endpoints.iter().map(|ep| ep.uri.clone()).collect()
    }

    /// Build canonical, BLAKE3-addressed [`FleetWorldDeltaRequest`] messages for every
    /// direct-LAN peer in failover order starting from `from_epoch`.
    ///
    /// # Errors
    /// Returns [`AspenBridgeError`] if `from_epoch` is invalid or canonical JSON fails.
    pub fn build_world_delta_requests(
        &self,
        from_epoch: &FleetWorldEpoch,
    ) -> Result<Vec<FleetWorldDeltaRequest>, AspenBridgeError> {
        from_epoch.validate()?;
        let namespaces: Vec<String> = CANONICAL_FLEET_NAMESPACES
            .iter()
            .map(|ns| (*ns).to_owned())
            .collect();
        let mut requests = Vec::new();
        for endpoint in &self.endpoints {
            if endpoint.kind != VaultEndpointKind::DirectLanIrohVault {
                continue;
            }
            let payload = serde_json::json!({
                "schema": FLEET_WORLD_DELTA_REQUEST_SCHEMA,
                "requester_host": self.local_host,
                "requester_endpoint_id": self.local_endpoint_id,
                "target_peer_host": endpoint.host,
                "target_peer_endpoint": endpoint.uri,
                "from_epoch": from_epoch,
                "target_namespaces": namespaces,
            });
            let request_blake3 =
                domain_blake3_canonical_json(FLEET_WORLD_DELTA_REQUEST_DOMAIN, &payload)?;
            requests.push(FleetWorldDeltaRequest {
                schema: FLEET_WORLD_DELTA_REQUEST_SCHEMA.to_owned(),
                requester_host: self.local_host.clone(),
                requester_endpoint_id: self.local_endpoint_id.clone(),
                target_peer_host: endpoint.host.clone(),
                target_peer_endpoint: endpoint.uri.clone(),
                from_epoch: from_epoch.clone(),
                target_namespaces: namespaces.clone(),
                request_blake3,
            });
        }
        Ok(requests)
    }
}
