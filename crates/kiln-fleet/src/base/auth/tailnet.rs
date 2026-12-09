//! Peer identity for the fleet API.
//!
//! Loopback is the coordinator. A tailnet address is named by
//! `tailscale whois --json <ip>` (one bounded child, cached per address for
//! [`WHOIS_CACHE_TTL_MS`]) and its `.Node.Name` is mapped through the
//! configured `peers`. Everything else is refused.

pub const WHOIS_TIMEOUT_MS: u64 = 5_000;
pub const WHOIS_CACHE_TTL_MS: u64 = 60_000;
pub const MAX_WHOIS_CACHE_ENTRIES: usize = 256;
pub const MAX_WHOIS_OUTPUT_BYTES: usize = 64 * 1_024;
/// Maximum UTF-8 byte length accepted for a Tailscale `UserProfile.LoginName`.
pub const MAX_USER_LOGIN_BYTES: usize = 256;
/// Working directory of the `tailscale` child; it reads nothing there.
const WHOIS_DIRECTORY: &str = "/";

#[derive(serde::Deserialize)]
struct Whois {
    #[serde(rename = "Node")]
    node: WhoisNode,
    #[serde(rename = "UserProfile", default = "crate::runtime::default_none")]
    user_profile: Option<WhoisUserProfile>,
}

#[derive(serde::Deserialize)]
struct WhoisNode {
    #[serde(rename = "Name")]
    name: String,
}

#[derive(serde::Deserialize)]
struct WhoisUserProfile {
    #[serde(rename = "LoginName", default = "crate::runtime::default_none")]
    login_name: Option<String>,
}

/// Authenticated peer machine and optional Tailscale user login identity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PeerPrincipal {
    pub machine: String,
    pub user_login: Option<String>,
}

/// Verified transport-layer peer context supplied out-of-band by the listener
/// acceptor (NEVER populated from untrusted inbound HTTP headers).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransportPeerContext {
    pub peer_ip: std::net::IpAddr,
    /// Cryptographically verified Iroh QUIC `EndpointId`, populated only by an
    /// authenticated Iroh acceptor (always `None` for plain TCP listeners).
    pub verified_iroh_peer: Option<kiln_fleet_core::iroh_peer::IrohEndpointId>,
    /// Negotiated Iroh ALPN protocol when `verified_iroh_peer` is `Some`.
    pub verified_alpn: Option<kiln_fleet_core::iroh_peer::FleetAlpn>,
}

impl TransportPeerContext {
    /// Plain TCP peer context with no verified Iroh identity.
    #[must_use]
    pub const fn tcp(peer_ip: std::net::IpAddr) -> Self {
        Self {
            peer_ip,
            verified_iroh_peer: None,
            verified_alpn: None,
        }
    }

    /// Verified Iroh QUIC peer context with cryptographically authenticated `EndpointId`.
    #[must_use]
    pub const fn iroh(
        peer_ip: std::net::IpAddr,
        endpoint_id: kiln_fleet_core::iroh_peer::IrohEndpointId,
        alpn: Option<kiln_fleet_core::iroh_peer::FleetAlpn>,
    ) -> Self {
        Self {
            peer_ip,
            verified_iroh_peer: Some(endpoint_id),
            verified_alpn: alpn,
        }
    }
}

/// Cached outcome of one address lookup.
type Cached = (u64, Result<PeerPrincipal, String>);

/// Maps peer addresses and verified Iroh `EndpointId`s to configured machines.
#[derive(Debug)]
pub struct PeerIdentity {
    coordinator: String,
    peers: std::collections::BTreeMap<String, String>,
    iroh_peers: Vec<kiln_fleet_core::iroh_peer::IrohPeerBinding>,
    transport_policy: kiln_fleet_core::iroh_peer::TransportPolicy,
    tailscale: std::path::PathBuf,
    cache: std::sync::Mutex<std::collections::BTreeMap<std::net::IpAddr, Cached>>,
}

impl PeerIdentity {
    #[must_use]
    pub fn new(config: &crate::config::FleetConfig) -> Self {
        let iroh_peers = config
            .iroh_peers
            .iter()
            .filter_map(|(endpoint_hex, machine)| {
                kiln_fleet_core::iroh_peer::IrohEndpointId::parse_hex(endpoint_hex)
                    .ok()
                    .map(|endpoint_id| kiln_fleet_core::iroh_peer::IrohPeerBinding {
                        endpoint_id,
                        machine: machine.clone(),
                    })
            })
            .collect();
        Self {
            coordinator: config.machine.clone(),
            peers: config
                .peers
                .iter()
                .map(|(node, machine)| (normalize(node), machine.clone()))
                .collect(),
            iroh_peers,
            transport_policy: config.transport_policy,
            tailscale: config.tailscale.clone(),
            cache: std::sync::Mutex::new(std::collections::BTreeMap::new()),
        }
    }

    /// Active transport peer-authentication policy (`DualStack` or `IrohOnly`).
    #[must_use]
    pub const fn transport_policy(&self) -> kiln_fleet_core::iroh_peer::TransportPolicy {
        self.transport_policy
    }

    /// Authenticate an inbound HTTP request peer using out-of-band verified
    /// [`TransportPeerContext`] (cryptographically verified Iroh QUIC peer,
    /// local loopback, or Tailscale when permitted by [`Self::transport_policy`]).
    ///
    /// Fail-closed: NEVER trusts client-supplied `x-iroh-endpoint-id` HTTP
    /// headers from plain TCP ingress. Any `x-iroh-endpoint-id` header without
    /// a matching `verified_iroh_peer` is rejected.
    ///
    /// # Errors
    /// Returns a diagnostic when peer authentication is refused.
    pub fn identify_transport_principal(
        &self,
        transport: TransportPeerContext,
        request: &crate::http::Request,
        now_ms: u64,
    ) -> Result<PeerPrincipal, String> {
        let mut iroh_headers =
            request.header_values(kiln_fleet_core::iroh_peer::HEADER_IROH_ENDPOINT_ID);
        let first_header = iroh_headers.next();
        if iroh_headers.next().is_some() {
            return Err(format!(
                "duplicate {} headers are not allowed",
                kiln_fleet_core::iroh_peer::HEADER_IROH_ENDPOINT_ID
            ));
        }
        if let Some(verified_id) = transport.verified_iroh_peer {
            if let Some(raw_header) = first_header {
                let parsed = kiln_fleet_core::iroh_peer::IrohEndpointId::parse_hex(raw_header)
                    .map_err(|err| err.to_string())?;
                if !parsed.ct_eq(&verified_id) {
                    return Err(format!(
                        "{} header does not match verified Iroh peer identity",
                        kiln_fleet_core::iroh_peer::HEADER_IROH_ENDPOINT_ID
                    ));
                }
            }
            return self.identify_verified_iroh_peer(verified_id, transport.verified_alpn);
        }
        if first_header.is_some() {
            return Err(format!(
                "unverified {} header rejected on non-Iroh transport",
                kiln_fleet_core::iroh_peer::HEADER_IROH_ENDPOINT_ID
            ));
        }
        self.identify_principal(transport.peer_ip, now_ms)
    }

    /// Authenticate a cryptographically verified Iroh `EndpointId` against the
    /// configured allowlist through the pure `kiln-fleet-core` evaluator.
    ///
    /// # Errors
    /// Returns a diagnostic if the verified `EndpointId` is not in the allowlist.
    pub fn identify_verified_iroh_peer(
        &self,
        endpoint_id: kiln_fleet_core::iroh_peer::IrohEndpointId,
        alpn: Option<kiln_fleet_core::iroh_peer::FleetAlpn>,
    ) -> Result<PeerPrincipal, String> {
        let hex = endpoint_id.to_hex();
        match kiln_fleet_core::iroh_peer::evaluate_peer_auth(
            self.transport_policy,
            &self.iroh_peers,
            &kiln_fleet_core::iroh_peer::PeerAuthInput::Iroh {
                raw_endpoint_id: &hex,
                alpn,
            },
        ) {
            kiln_fleet_core::iroh_peer::PeerAuthDecision::Allow {
                machine,
                user_login,
                ..
            } => Ok(PeerPrincipal {
                machine,
                user_login,
            }),
            kiln_fleet_core::iroh_peer::PeerAuthDecision::Deny(reason) => Err(reason.to_string()),
        }
    }

    // r[impl kiln.fleet.api]
    /// The machine at `address`.
    ///
    /// # Errors
    /// Refuses addresses outside loopback and the tailnet, Tailscale addresses
    /// under `IrohOnly`, nodes that are not configured peers, and failed lookups.
    pub fn identify(&self, address: std::net::IpAddr, now_ms: u64) -> Result<String, String> {
        self.identify_principal(address, now_ms)
            .map(|principal| principal.machine)
    }

    /// The machine and optional Tailscale user login at `address`.
    ///
    /// # Errors
    /// Refuses addresses outside loopback and the tailnet, Tailscale addresses
    /// under `IrohOnly`, nodes that are not configured peers, and failed lookups.
    pub fn identify_principal(
        &self,
        address: std::net::IpAddr,
        now_ms: u64,
    ) -> Result<PeerPrincipal, String> {
        let address = address.to_canonical();
        if address.is_loopback() {
            return match kiln_fleet_core::iroh_peer::evaluate_peer_auth(
                self.transport_policy,
                &self.iroh_peers,
                &kiln_fleet_core::iroh_peer::PeerAuthInput::Loopback {
                    coordinator_machine: &self.coordinator,
                },
            ) {
                kiln_fleet_core::iroh_peer::PeerAuthDecision::Allow {
                    machine,
                    user_login,
                    ..
                } => Ok(PeerPrincipal {
                    machine,
                    user_login,
                }),
                kiln_fleet_core::iroh_peer::PeerAuthDecision::Deny(reason) => {
                    Err(reason.to_string())
                }
            };
        }
        if !crate::config::tailnet(address) {
            return Err(format!(
                "{address} is neither loopback nor a tailnet address"
            ));
        }
        if !self.transport_policy.allows_tailscale() {
            return match kiln_fleet_core::iroh_peer::evaluate_peer_auth(
                self.transport_policy,
                &self.iroh_peers,
                &kiln_fleet_core::iroh_peer::PeerAuthInput::Tailscale {
                    machine: "",
                    user_login: None,
                },
            ) {
                kiln_fleet_core::iroh_peer::PeerAuthDecision::Allow {
                    machine,
                    user_login,
                    ..
                } => Ok(PeerPrincipal {
                    machine,
                    user_login,
                }),
                kiln_fleet_core::iroh_peer::PeerAuthDecision::Deny(reason) => {
                    Err(reason.to_string())
                }
            };
        }
        if let Ok(cache) = self.cache.lock()
            && let Some((expires, outcome)) = cache.get(&address)
            && *expires > now_ms
        {
            return outcome.clone();
        }
        let (node, user_login) = self.whois(address)?;
        let outcome = self
            .peers
            .get(&normalize(&node))
            .cloned()
            .map(|machine| PeerPrincipal {
                machine,
                user_login,
            })
            .ok_or_else(|| format!("tailnet node {node} is not a configured peer"));
        if let Ok(mut cache) = self.cache.lock() {
            if cache.len() >= MAX_WHOIS_CACHE_ENTRIES {
                cache.retain(|_, (expires, _)| *expires > now_ms);
            }
            if cache.len() < MAX_WHOIS_CACHE_ENTRIES {
                cache.insert(
                    address,
                    (now_ms.saturating_add(WHOIS_CACHE_TTL_MS), outcome.clone()),
                );
            }
        }
        outcome
    }

    fn whois(&self, address: std::net::IpAddr) -> Result<(String, Option<String>), String> {
        let finished = crate::exec::Child::new(
            &self.tailscale,
            std::path::Path::new(WHOIS_DIRECTORY),
            WHOIS_TIMEOUT_MS,
            MAX_WHOIS_OUTPUT_BYTES,
        )
        .args(["whois", "--json", &address.to_string()])
        .run()?
        .require_success()?;
        parse_whois_json(&finished.stdout)
    }
}

fn parse_whois_json(bytes: &[u8]) -> Result<(String, Option<String>), String> {
    let whois: Whois = serde_json::from_slice(bytes)
        .map_err(|_| "tailscale whois output is not the expected JSON".to_owned())?;
    let user_login = whois
        .user_profile
        .and_then(|profile| profile.login_name)
        .and_then(|raw| sanitize_user_login(&raw));
    Ok((whois.node.name, user_login))
}

fn sanitize_user_login(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_USER_LOGIN_BYTES
        || trimmed.chars().any(char::is_control)
    {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// Node names compare case-insensitively, with or without the trailing dot.
fn normalize(node: &str) -> String {
    node.trim_end_matches('.').to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    #[test]
    fn parse_whois_extracts_optional_user_profile_login() -> Result<(), String> {
        let with_user = br#"{"Node":{"Name":"aspen3.tail.ts.net."},"UserProfile":{"LoginName":"alice@example.com"}}"#;
        let parsed = super::parse_whois_json(with_user)?;
        assert_eq!(parsed.0, "aspen3.tail.ts.net.");
        assert_eq!(parsed.1.as_deref(), Some("alice@example.com"));

        let without_user = br#"{"Node":{"Name":"aspen3.tail.ts.net."}}"#;
        let parsed = super::parse_whois_json(without_user)?;
        assert_eq!(parsed.0, "aspen3.tail.ts.net.");
        assert_eq!(parsed.1, None);

        let control_user = br#"{"Node":{"Name":"aspen3"},"UserProfile":{"LoginName":"bad\nuser"}}"#;
        let parsed = super::parse_whois_json(control_user)?;
        assert_eq!(parsed.1, None);

        let blank_user = br#"{"Node":{"Name":"aspen3"},"UserProfile":{"LoginName":"   "}}"#;
        let parsed = super::parse_whois_json(blank_user)?;
        assert_eq!(parsed.1, None);
        Ok(())
    }

    #[test]
    fn iroh_peer_auth_enforces_verified_transport_and_rejects_header_spoofing() -> Result<(), String>
    {
        let endpoint_a =
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let endpoint_unknown =
            "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
        let id_a = kiln_fleet_core::iroh_peer::IrohEndpointId::parse_hex(endpoint_a)
            .map_err(|err| err.to_string())?;
        let id_unknown = kiln_fleet_core::iroh_peer::IrohEndpointId::parse_hex(endpoint_unknown)
            .map_err(|err| err.to_string())?;
        let mut doc = crate::config::tests_fixture_for_cli();
        let obj = doc.as_object_mut().ok_or("fixture must be a JSON object")?;
        obj.insert("transport_policy".to_owned(), serde_json::json!("iroh_only"));
        obj.insert(
            "iroh_peers".to_owned(),
            serde_json::json!({ endpoint_a: "aspen3" }),
        );
        let config = crate::config::FleetConfig::from_json(
            &serde_json::to_vec(&doc).map_err(|err| err.to_string())?,
        )?;
        let identity = super::PeerIdentity::new(&config);
        let tailscale_ip = std::net::IpAddr::V4(std::net::Ipv4Addr::new(100, 64, 0, 10));
        let public_ip = std::net::IpAddr::V4(std::net::Ipv4Addr::new(198, 51, 100, 7));
        let loopback_ip = std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
        let plain_req = crate::http::Request::new(
            "GET".to_owned(),
            "/metrics".to_owned(),
            None,
            Vec::new(),
        );

        // Verified out-of-band Iroh transport context in allowlist succeeds.
        let verified_ctx = super::TransportPeerContext::iroh(
            public_ip,
            id_a,
            Some(kiln_fleet_core::iroh_peer::FleetAlpn::KilnRpcV1),
        );
        let principal = identity.identify_transport_principal(verified_ctx, &plain_req, 1_000)?;
        assert_eq!(principal.machine, "aspen3");

        // Unknown verified Iroh EndpointId fails closed.
        let unknown_ctx = super::TransportPeerContext::iroh(
            public_ip,
            id_unknown,
            Some(kiln_fleet_core::iroh_peer::FleetAlpn::KilnRpcV1),
        );
        assert!(
            identity
                .identify_transport_principal(unknown_ctx, &plain_req, 1_000)
                .is_err()
        );

        // Spoofed x-iroh-endpoint-id header on plain TCP fails closed (even with allowlisted ID!).
        let mut spoofed_req = plain_req.clone();
        spoofed_req.headers.push((
            kiln_fleet_core::iroh_peer::HEADER_IROH_ENDPOINT_ID.to_owned(),
            endpoint_a.to_owned(),
        ));
        let spoof_err = identity
            .identify_transport_principal(
                super::TransportPeerContext::tcp(public_ip),
                &spoofed_req,
                1_000,
            )
            .err()
            .ok_or("spoofed x-iroh-endpoint-id header over plain TCP must be rejected")?;
        assert!(spoof_err.contains("unverified"), "unexpected error: {spoof_err}");

        // Mismatched header alongside a verified Iroh peer fails closed.
        let mut mismatch_req = plain_req.clone();
        mismatch_req.headers.push((
            kiln_fleet_core::iroh_peer::HEADER_IROH_ENDPOINT_ID.to_owned(),
            endpoint_unknown.to_owned(),
        ));
        assert!(
            identity
                .identify_transport_principal(verified_ctx, &mismatch_req, 1_000)
                .is_err()
        );

        // Duplicate headers fail closed.
        let mut dup_req = spoofed_req;
        dup_req.headers.push((
            kiln_fleet_core::iroh_peer::HEADER_IROH_ENDPOINT_ID.to_owned(),
            endpoint_a.to_owned(),
        ));
        assert!(
            identity
                .identify_transport_principal(verified_ctx, &dup_req, 1_000)
                .is_err()
        );

        // Tailscale IP without verified Iroh peer is rejected under IrohOnly.
        let ts_err = identity
            .identify_transport_principal(
                super::TransportPeerContext::tcp(tailscale_ip),
                &plain_req,
                1_000,
            )
            .err()
            .ok_or("expected tailscale peer to be rejected under iroh_only")?;
        assert!(ts_err.contains("iroh_only"), "unexpected error: {ts_err}");

        // Loopback without Iroh header still resolves to coordinator.
        let local = identity.identify_transport_principal(
            super::TransportPeerContext::tcp(loopback_ip),
            &plain_req,
            1_000,
        )?;
        assert_eq!(local.machine, config.machine);
        Ok(())
    }
}
