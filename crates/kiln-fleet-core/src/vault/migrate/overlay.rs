//! Aspen-native host-agnostic overlay guest identity, route-attachment
//! allocation, and private-fabric reconnect transport validation.
//!
//! Decouples guest networking from static per-host `/24` bridges by binding a
//! stable Aspen-native RFC 4193 ULA IPv6 address (`fd6b:696c:6e00::/48`) and
//! optional Aspen-native overlay IPv4 (`10.240.0.0/16`) directly to the guest
//! identity, while keeping the host route attachment fenced by monotonic
//! `(epoch, placement_fence)` tuples across moves. Tailscale CGNAT
//! (`100.64.0.0/10`), Tailscale ULA (`fd7a:115c:a1e0::/48`), `*.ts.net`
//! hostnames, and public WAN addresses are rejected fail-closed.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

pub const GUEST_OVERLAY_SCHEMA: &str = "kiln.guest-overlay-endpoint.v1";
pub const MAX_OVERLAY_ADDR_BYTES: usize = 64;
pub const MAX_OVERLAY_ATTACHMENT_BYTES: usize = 64;
pub const MIN_OVERLAY_MTU: u16 = 1280;
pub const MAX_OVERLAY_MTU: u16 = 9000;
pub const DEFAULT_OVERLAY_MTU: u16 = 1420;

const OVERLAY_IPV6_DOMAIN: &str = "kiln.guest-overlay-ipv6.v1";
const OVERLAY_IPV4_DOMAIN: &str = "kiln.guest-overlay-ipv4.v1";
const OVERLAY_BINDING_DOMAIN: &str = "kiln.guest-overlay-binding.v1";

/// Host-local route attachment for a guest's stable overlay identity.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OverlayRouteAttachment {
    pub host: String,
    pub epoch: u64,
    pub placement_fence: u64,
    pub attachment_ref: String,
    pub mtu: u16,
}

/// Host-agnostic overlay guest endpoint preserved across cross-host moves.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestOverlayEndpoint {
    pub schema: String,
    pub guest_id: crate::types::ContentId,
    /// Stable Aspen-native RFC 4193 ULA overlay IPv6 (`fd6b:696c:6e00:...`), host-agnostic.
    pub overlay_ipv6: String,
    /// Optional stable Aspen-native overlay IPv4 (`10.240.0.0/16`), host-agnostic.
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub overlay_ipv4: Option<String>,
    pub route_attachment: OverlayRouteAttachment,
    pub binding_digest: crate::types::ContentId,
}

fn is_tailscale_cgnat_v4(v4: Ipv4Addr) -> bool {
    let [first, second, ..] = v4.octets();
    first == 100 && (64..=127).contains(&second)
}

fn is_tailscale_ula_v6(v6: Ipv6Addr) -> bool {
    let [first, second, third, ..] = v6.segments();
    first == 0xfd7a && second == 0x115c && third == 0xa1e0
}

fn is_aspen_native_fabric_v4(v4: Ipv4Addr) -> bool {
    v4.is_loopback() || v4.is_private()
}

/// Returns `true` when `ip` lies in Tailscale's CGNAT (`100.64.0.0/10`) or
/// Tailscale's IPv6 ULA (`fd7a:115c:a1e0::/48`) address space (including
/// IPv4-mapped IPv6 forms).
#[must_use]
pub fn is_tailscale_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_tailscale_cgnat_v4(v4),
        IpAddr::V6(v6) => {
            v6.to_ipv4_mapped().is_some_and(is_tailscale_cgnat_v4) || is_tailscale_ula_v6(v6)
        }
    }
}

/// Returns `true` when `ip` is on the Aspen-native private fabric:
/// - Loopback (`127.0.0.0/8`, `::1`)
/// - Direct-LAN / Thunderbolt RFC 1918 (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`)
/// - Aspen RFC 4193 ULA IPv6 (`fd00::/8`, excluding Tailscale `fd7a:115c:a1e0::/48`)
///
/// Explicitly rejects Tailscale CGNAT (`100.64.0.0/10`), Tailscale ULA IPv6,
/// public WAN, link-local, unspecified, multicast, and broadcast addresses.
#[must_use]
pub fn is_aspen_native_fabric_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_aspen_native_fabric_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_aspen_native_fabric_v4(v4);
            }
            if v6.is_loopback() {
                return true;
            }
            if is_tailscale_ula_v6(v6) {
                return false;
            }
            let [first, ..] = v6.segments();
            (first & 0xff00) == 0xfd00
        }
    }
}

/// Validate that a TCP guest-reconnect socket address has a non-zero port and
/// targets the Aspen-native private fabric (never Tailscale or public WAN).
pub fn validate_aspen_native_reconnect_socket_addr(addr: SocketAddr) -> Result<(), String> {
    if addr.port() == 0 {
        return Err("lattice_reconnect_endpoint port must be non-zero".to_string());
    }
    let ip = addr.ip();
    if is_tailscale_ip(ip) {
        return Err(format!(
            "lattice_reconnect_endpoint '{addr}' uses disallowed Tailscale address; guest reconnect requires Aspen-native private fabric (loopback, RFC 1918 LAN/Thunderbolt, Aspen ULA IPv6 fd00::/8, or Unix socket)"
        ));
    }
    if !is_aspen_native_fabric_ip(ip) {
        return Err(format!(
            "lattice_reconnect_endpoint '{addr}' must target Aspen-native private fabric (loopback, RFC 1918 LAN/Thunderbolt, Aspen ULA IPv6 fd00::/8, or Unix socket)"
        ));
    }
    Ok(())
}

/// Parse an `http://<ip>:<port>` guest-reconnect host:port slice and enforce
/// Aspen-native private fabric admission (rejecting `*.ts.net`, Tailscale IPs,
/// DNS hostnames, zero ports, and public WAN IPs fail-closed).
pub fn parse_aspen_native_http_reconnect_addr(
    raw_endpoint: &str,
    host_port: &str,
) -> Result<SocketAddr, String> {
    let lower = host_port.to_ascii_lowercase();
    if lower.contains(".ts.net") || lower.starts_with("ts.net:") || lower == "ts.net" {
        return Err(format!(
            "guest_move_config: lattice_reconnect_endpoint '{raw_endpoint}' uses disallowed Tailscale DNS hostname; guest reconnect requires Aspen-native private fabric literal IP or Unix socket"
        ));
    }
    let addr: SocketAddr = host_port.parse().map_err(|_| {
        format!(
            "guest_move_config: lattice_reconnect_endpoint '{raw_endpoint}' must be http://<ip>:<port> on Aspen-native private fabric"
        )
    })?;
    validate_aspen_native_reconnect_socket_addr(addr)
        .map_err(|cause| format!("guest_move_config: {cause}"))?;
    Ok(addr)
}

fn hex_byte(hex: &str, byte_index: usize) -> Option<u8> {
    let start = byte_index.checked_mul(2)?;
    let end = start.checked_add(2)?;
    let slice = hex.get(start..end)?;
    u8::from_str_radix(slice, 16).ok()
}

fn derive_overlay_ipv6(guest_id: &crate::types::ContentId) -> crate::types::CoreResult<String> {
    let mut bytes = Vec::new();
    crate::support::push_field(&mut bytes, OVERLAY_IPV6_DOMAIN, "guest_overlay.ipv6")?;
    crate::support::push_field(&mut bytes, guest_id.as_str(), "guest_overlay.ipv6")?;
    let digest = crate::support::content_identity(&bytes)?;
    let hex = digest.as_str();
    let g1 = hex.get(0..4).unwrap_or("0000");
    let g2 = hex.get(4..8).unwrap_or("0000");
    let g3 = hex.get(8..12).unwrap_or("0000");
    let g4 = hex.get(12..16).unwrap_or("0000");
    let g5 = hex.get(16..20).unwrap_or("0001");
    Ok(format!("fd6b:696c:6e00:{g1}:{g2}:{g3}:{g4}:{g5}"))
}

fn derive_overlay_ipv4(guest_id: &crate::types::ContentId) -> crate::types::CoreResult<String> {
    let mut bytes = Vec::new();
    crate::support::push_field(&mut bytes, OVERLAY_IPV4_DOMAIN, "guest_overlay.ipv4")?;
    crate::support::push_field(&mut bytes, guest_id.as_str(), "guest_overlay.ipv4")?;
    let digest = crate::support::content_identity(&bytes)?;
    let hex = digest.as_str();
    let b0 = hex_byte(hex, 0).unwrap_or(1);
    let raw_b1 = hex_byte(hex, 1).unwrap_or(1);
    // Keep last octet in 1..=254 to avoid network/broadcast addresses.
    let b1 = match raw_b1 {
        0 => 1,
        255 => 254,
        other => other,
    };
    // Aspen-native overlay IPv4 subnet 10.240.0.0/16, decoupled from static per-host /24 bridges
    // and strictly disjoint from Tailscale CGNAT (100.64.0.0/10).
    Ok(format!("10.240.{b0}.{b1}"))
}

fn is_valid_overlay_ipv6(addr: &str) -> bool {
    if addr.is_empty()
        || addr.len() > MAX_OVERLAY_ADDR_BYTES
        || addr.contains('/')
        || addr.bytes().any(|b| !(b.is_ascii_hexdigit() || b == b':'))
    {
        return false;
    }
    let groups: Vec<&str> = addr.split(':').collect();
    if groups.len() != 8 {
        return false;
    }
    let Some(first) = groups.first().copied() else {
        return false;
    };
    if first.len() != 4 || !first.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let Ok(prefix) = u16::from_str_radix(first, 16) else {
        return false;
    };
    if !(0xfd00..=0xfdff).contains(&prefix) {
        return false;
    }
    if !groups
        .iter()
        .skip(1)
        .all(|g| !g.is_empty() && g.len() <= 4 && g.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return false;
    }
    // Reject Tailscale's ULA prefix fd7a:115c:a1e0::/48 fail-closed.
    if let (Some(second), Some(third)) = (groups.get(1).copied(), groups.get(2).copied())
        && let (Ok(s1), Ok(s2)) = (
            u16::from_str_radix(second, 16),
            u16::from_str_radix(third, 16),
        )
        && prefix == 0xfd7a
        && s1 == 0x115c
        && s2 == 0xa1e0
    {
        return false;
    }
    true
}

fn is_valid_overlay_ipv4(addr: &str) -> bool {
    if addr.is_empty() || addr.len() > 15 {
        return false;
    }
    let mut octets = [0u8; 4];
    let mut count: usize = 0;
    for part in addr.split('.') {
        if count >= 4
            || part.is_empty()
            || part.len() > 3
            || !part.bytes().all(|b| b.is_ascii_digit())
            || (part.len() > 1 && part.starts_with('0'))
        {
            return false;
        }
        let Ok(parsed) = part.parse::<u8>() else {
            return false;
        };
        if let Some(slot) = octets.get_mut(count) {
            *slot = parsed;
        }
        count = count.saturating_add(1);
    }
    if count != 4 {
        return false;
    }
    // Require Aspen-native overlay range 10.240.0.0/16 (reject Tailscale CGNAT 100.64.0.0/10
    // and static host /24 bridge subnets like 192.168.x.x or 172.16.x.x).
    octets[0] == 10 && octets[1] == 240 && (1..=254).contains(&octets[3])
}

fn compute_binding_digest(
    guest_id: &crate::types::ContentId,
    overlay_ipv6: &str,
    overlay_ipv4: Option<&str>,
    attachment: &OverlayRouteAttachment,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let mut bytes = Vec::new();
    crate::support::push_field(&mut bytes, OVERLAY_BINDING_DOMAIN, "guest_overlay.binding")?;
    crate::support::push_field(&mut bytes, GUEST_OVERLAY_SCHEMA, "guest_overlay.binding")?;
    crate::support::push_field(&mut bytes, guest_id.as_str(), "guest_overlay.binding")?;
    crate::support::push_field(&mut bytes, overlay_ipv6, "guest_overlay.binding")?;
    crate::support::push_field(
        &mut bytes,
        overlay_ipv4.unwrap_or(""),
        "guest_overlay.binding",
    )?;
    crate::support::push_field(&mut bytes, &attachment.host, "guest_overlay.binding")?;
    bytes.extend_from_slice(&attachment.epoch.to_be_bytes());
    bytes.extend_from_slice(&attachment.placement_fence.to_be_bytes());
    crate::support::push_field(
        &mut bytes,
        &attachment.attachment_ref,
        "guest_overlay.binding",
    )?;
    bytes.extend_from_slice(&attachment.mtu.to_be_bytes());
    crate::support::content_identity(&bytes)
}

fn validate_attachment(attachment: &OverlayRouteAttachment) -> crate::types::CoreResult<()> {
    if !crate::support::bounded_token(&attachment.host, super::MAX_GUEST_MOVE_HOST_BYTES) {
        return Err(crate::support::refusal(
            "guest_overlay_host",
            "guest_overlay.host",
            "overlay route attachment host must be a bounded token",
        ));
    }
    if attachment.epoch == 0 || attachment.placement_fence == 0 {
        return Err(crate::support::refusal(
            "guest_overlay_fence",
            "guest_overlay.fence",
            "overlay route attachment requires non-zero epoch and placement_fence",
        ));
    }
    if !crate::support::bounded_token(&attachment.attachment_ref, MAX_OVERLAY_ATTACHMENT_BYTES) {
        return Err(crate::support::refusal(
            "guest_overlay_attachment",
            "guest_overlay.attachment_ref",
            "overlay route attachment_ref must be a bounded token",
        ));
    }
    if !(MIN_OVERLAY_MTU..=MAX_OVERLAY_MTU).contains(&attachment.mtu) {
        return Err(crate::support::refusal(
            "guest_overlay_mtu",
            "guest_overlay.mtu",
            "overlay MTU must be within 1280..=9000",
        ));
    }
    Ok(())
}

impl GuestOverlayEndpoint {
    /// Allocate a stable, host-agnostic overlay identity for `guest_id` attached
    /// to `host` at `(epoch, placement_fence)`.
    pub fn allocate(
        guest_id: crate::types::ContentId,
        host: &str,
        epoch: u64,
        placement_fence: u64,
        attachment_ref: &str,
        include_ipv4: bool,
    ) -> crate::types::CoreResult<Self> {
        guest_id.validate()?;
        let overlay_ipv6 = derive_overlay_ipv6(&guest_id)?;
        let overlay_ipv4 = if include_ipv4 {
            Some(derive_overlay_ipv4(&guest_id)?)
        } else {
            None
        };
        let route_attachment = OverlayRouteAttachment {
            host: host.to_string(),
            epoch,
            placement_fence,
            attachment_ref: attachment_ref.to_string(),
            mtu: DEFAULT_OVERLAY_MTU,
        };
        validate_attachment(&route_attachment)?;
        let binding_digest = compute_binding_digest(
            &guest_id,
            &overlay_ipv6,
            overlay_ipv4.as_deref(),
            &route_attachment,
        )?;
        Ok(Self {
            schema: GUEST_OVERLAY_SCHEMA.to_string(),
            guest_id,
            overlay_ipv6,
            overlay_ipv4,
            route_attachment,
            binding_digest,
        })
    }

    /// Validate schema, Aspen-native RFC 4193 ULA IPv6, optional Aspen-native
    /// overlay IPv4 (`10.240.0.0/16`), attachment bounds, and cryptographic binding digest.
    pub fn validate(&self) -> crate::types::CoreResult<()> {
        if self.schema != GUEST_OVERLAY_SCHEMA {
            return Err(crate::support::refusal(
                "guest_overlay_schema",
                "guest_overlay.schema",
                "guest overlay endpoint schema mismatch",
            ));
        }
        self.guest_id.validate()?;
        self.binding_digest.validate()?;
        if !is_valid_overlay_ipv6(&self.overlay_ipv6) {
            return Err(crate::support::refusal(
                "guest_overlay_ipv6",
                "guest_overlay.overlay_ipv6",
                "overlay_ipv6 must be a valid Aspen-native RFC 4193 ULA address",
            ));
        }
        if let Some(ipv4) = &self.overlay_ipv4
            && !is_valid_overlay_ipv4(ipv4)
        {
            return Err(crate::support::refusal(
                "guest_overlay_ipv4",
                "guest_overlay.overlay_ipv4",
                "overlay_ipv4 must lie within Aspen-native 10.240.0.0/16 overlay space, never Tailscale 100.64.0.0/10 or a static host /24 bridge",
            ));
        }
        validate_attachment(&self.route_attachment)?;
        let expected = compute_binding_digest(
            &self.guest_id,
            &self.overlay_ipv6,
            self.overlay_ipv4.as_deref(),
            &self.route_attachment,
        )?;
        if expected != self.binding_digest {
            return Err(crate::support::refusal(
                "guest_overlay_tampered",
                "guest_overlay.binding_digest",
                "guest overlay endpoint binding digest mismatch",
            ));
        }
        Ok(())
    }

    /// Re-bind this overlay guest endpoint cleanly onto `destination_host`
    /// while preserving `guest_id`, `overlay_ipv6`, and `overlay_ipv4`
    /// byte-identically and enforcing monotonic `(target_epoch, placement_fence)`.
    pub fn rebind_for_destination(
        &self,
        destination_host: &str,
        target_epoch: u64,
        placement_fence: u64,
        destination_attachment_ref: &str,
    ) -> crate::types::CoreResult<Self> {
        self.validate()?;
        if destination_host == self.route_attachment.host {
            return Err(crate::support::refusal(
                "guest_overlay_same_host",
                "guest_overlay.host",
                "overlay destination host must differ from current attached host",
            ));
        }
        if target_epoch <= self.route_attachment.epoch {
            return Err(crate::support::refusal(
                "guest_overlay_stale_epoch",
                "guest_overlay.epoch",
                "overlay rebind target epoch must strictly advance past current epoch",
            ));
        }
        if placement_fence < self.route_attachment.placement_fence {
            return Err(crate::support::refusal(
                "guest_overlay_stale_fence",
                "guest_overlay.placement_fence",
                "overlay rebind placement fence must not regress",
            ));
        }
        let next_attachment = OverlayRouteAttachment {
            host: destination_host.to_string(),
            epoch: target_epoch,
            placement_fence,
            attachment_ref: destination_attachment_ref.to_string(),
            mtu: self.route_attachment.mtu,
        };
        validate_attachment(&next_attachment)?;
        let binding_digest = compute_binding_digest(
            &self.guest_id,
            &self.overlay_ipv6,
            self.overlay_ipv4.as_deref(),
            &next_attachment,
        )?;
        Ok(Self {
            schema: GUEST_OVERLAY_SCHEMA.to_string(),
            guest_id: self.guest_id.clone(),
            overlay_ipv6: self.overlay_ipv6.clone(),
            overlay_ipv4: self.overlay_ipv4.clone(),
            route_attachment: next_attachment,
            binding_digest,
        })
    }
}
