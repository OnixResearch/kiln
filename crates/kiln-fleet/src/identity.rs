//! Peer identity for the fleet API.
//!
//! Loopback is the coordinator. A tailnet address is named by
//! `tailscale whois --json <ip>` (one bounded child, cached per address for
//! [`WHOIS_CACHE_TTL_MS`]) and its `.Node.Name` is mapped through the
//! configured `peers`. Everything else is refused.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Mutex;

use serde::Deserialize;

use crate::config::{FleetConfig, tailnet};
use crate::exec::Child;

pub const WHOIS_TIMEOUT_MS: u64 = 5_000;
pub const WHOIS_CACHE_TTL_MS: u64 = 60_000;
pub const MAX_WHOIS_CACHE_ENTRIES: usize = 256;
pub const MAX_WHOIS_OUTPUT_BYTES: usize = 64 * 1_024;
/// Maximum UTF-8 byte length accepted for a Tailscale `UserProfile.LoginName`.
pub const MAX_USER_LOGIN_BYTES: usize = 256;
/// Working directory of the `tailscale` child; it reads nothing there.
const WHOIS_DIRECTORY: &str = "/";

#[derive(Deserialize)]
struct Whois {
    #[serde(rename = "Node")]
    node: WhoisNode,
    #[serde(rename = "UserProfile", default)]
    user_profile: Option<WhoisUserProfile>,
}

#[derive(Deserialize)]
struct WhoisNode {
    #[serde(rename = "Name")]
    name: String,
}

#[derive(Deserialize)]
struct WhoisUserProfile {
    #[serde(rename = "LoginName", default)]
    login_name: Option<String>,
}

/// Authenticated peer machine and optional Tailscale user login identity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PeerPrincipal {
    pub machine: String,
    pub user_login: Option<String>,
}

/// Cached outcome of one address lookup.
type Cached = (u64, Result<PeerPrincipal, String>);

/// Maps peer addresses to configured machines.
#[derive(Debug)]
pub struct PeerIdentity {
    coordinator: String,
    peers: BTreeMap<String, String>,
    tailscale: PathBuf,
    cache: Mutex<BTreeMap<IpAddr, Cached>>,
}

impl PeerIdentity {
    #[must_use]
    pub fn new(config: &FleetConfig) -> Self {
        Self {
            coordinator: config.machine.clone(),
            peers: config
                .peers
                .iter()
                .map(|(node, machine)| (normalize(node), machine.clone()))
                .collect(),
            tailscale: config.tailscale.clone(),
            cache: Mutex::new(BTreeMap::new()),
        }
    }

    // r[impl kiln.fleet.api]
    /// The machine at `address`.
    ///
    /// # Errors
    /// Refuses addresses outside loopback and the tailnet, nodes that are not
    /// configured peers, and failed lookups.
    pub fn identify(&self, address: IpAddr, now_ms: u64) -> Result<String, String> {
        self.identify_principal(address, now_ms)
            .map(|principal| principal.machine)
    }

    /// The machine and optional Tailscale user login at `address`.
    ///
    /// # Errors
    /// Refuses addresses outside loopback and the tailnet, nodes that are not
    /// configured peers, and failed lookups.
    pub fn identify_principal(
        &self,
        address: IpAddr,
        now_ms: u64,
    ) -> Result<PeerPrincipal, String> {
        let address = address.to_canonical();
        if address.is_loopback() {
            return Ok(PeerPrincipal {
                machine: self.coordinator.clone(),
                user_login: None,
            });
        }
        if !tailnet(address) {
            return Err(format!(
                "{address} is neither loopback nor a tailnet address"
            ));
        }
        if let Ok(cache) = self.cache.lock()
            && let Some((expires, outcome)) = cache.get(&address)
            && *expires > now_ms
        {
            return outcome.clone();
        }
        // A failed lookup is not cached: the next request asks again.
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

    fn whois(&self, address: IpAddr) -> Result<(String, Option<String>), String> {
        let finished = Child::new(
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
    use super::*;

    #[test]
    fn parse_whois_extracts_optional_user_profile_login() {
        let with_user = br#"{"Node":{"Name":"aspen3.tail.ts.net."},"UserProfile":{"LoginName":"alice@example.com"}}"#;
        let parsed = parse_whois_json(with_user).unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(parsed.0, "aspen3.tail.ts.net.");
        assert_eq!(parsed.1.as_deref(), Some("alice@example.com"));

        let without_user = br#"{"Node":{"Name":"aspen3.tail.ts.net."}}"#;
        let parsed = parse_whois_json(without_user).unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(parsed.0, "aspen3.tail.ts.net.");
        assert_eq!(parsed.1, None);

        let control_user = br#"{"Node":{"Name":"aspen3"},"UserProfile":{"LoginName":"bad\nuser"}}"#;
        let parsed = parse_whois_json(control_user).unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(parsed.1, None);

        let blank_user = br#"{"Node":{"Name":"aspen3"},"UserProfile":{"LoginName":"   "}}"#;
        let parsed = parse_whois_json(blank_user).unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(parsed.1, None);
    }
}
