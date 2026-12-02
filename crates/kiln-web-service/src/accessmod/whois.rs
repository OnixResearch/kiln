use std::io::Read as _;

/// Only facts returned by the private tailscaled LocalAPI may select a binding.
#[derive(serde::Deserialize)]
struct WhoIs {
    #[serde(rename = "UserProfile")]
    user: WhoIsUser,
    #[serde(rename = "Node")]
    node: WhoIsNode,
}

#[derive(serde::Deserialize)]
struct WhoIsUser {
    #[serde(rename = "ID")]
    id: u64,
    #[serde(rename = "LoginName")]
    login: String,
}

#[derive(serde::Deserialize)]
struct WhoIsNode {
    #[serde(rename = "Tags", default = "Vec::new")]
    tags: Vec<String>,
    #[serde(rename = "User")]
    user: u64,
}

pub(super) fn admit_peer(
    profile: &super::ProxyProfile,
    bytes: &[u8],
) -> Result<super::Principal, String> {
    let who: WhoIs =
        serde_json::from_slice(bytes).map_err(|_| "peer identity response malformed")?;
    if who.user.id == 0 || who.node.user != who.user.id || !who.node.tags.is_empty() {
        return Err("tagged or mismatched peer identity denied".into());
    }
    let user_id = who.user.id.to_string();
    let binding = profile
        .principals
        .iter()
        .find(|binding| binding.user_id == user_id && binding.login_name == who.user.login)
        .ok_or("peer identity not registered")?;
    Ok(super::Principal {
        id: format!("tailscale:{}", binding.user_id),
        label: binding.label.clone(),
        role: binding.role.into(),
        agent: binding.agent.clone(),
    })
}

impl super::IdentityResolver {
    pub(crate) fn new(profile: &super::ProxyProfile) -> Result<Self, String> {
        let client = reqwest::blocking::Client::builder()
            .unix_socket(profile.tailscaled_socket_path.clone())
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(3))
            .build()
            .map_err(|_| "peer resolver unavailable")?;
        Ok(Self { client })
    }

    pub(crate) fn resolve(
        &self,
        profile: &super::ProxyProfile,
        peer: &str,
    ) -> Result<super::Principal, String> {
        let address: std::net::SocketAddr = peer.parse().map_err(|_| "peer address malformed")?;
        let is_tailnet = match address.ip() {
            std::net::IpAddr::V4(ip) => (u32::from(ip) & 0xffc0_0000) == 0x6440_0000,
            std::net::IpAddr::V6(ip) => (u128::from(ip) >> 80) == 0xfd7a115ca1e0,
        };
        if !is_tailnet || address.port() == 0 {
            return Err("non-tailnet peer denied".into());
        }
        let response = self
            .client
            .get("http://local-tailscaled.sock/localapi/v0/whois")
            .query(&[("addr", address.to_string())])
            .send()
            .map_err(|_| "peer identity lookup failed")?;
        if !response.status().is_success() {
            return Err("peer identity unavailable".into());
        }
        let mut bytes = Vec::new();
        response
            .take(65_537)
            .read_to_end(&mut bytes)
            .map_err(|_| "peer identity read failed")?;
        if bytes.len() > 65_536 {
            return Err("peer identity response exceeds bound".into());
        }
        admit_peer(profile, &bytes)
    }
}
