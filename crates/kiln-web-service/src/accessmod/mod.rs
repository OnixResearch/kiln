//! Separately admitted access policy and attested tailnet identities.

pub use kiln_review_service::support::MAX_AGENT_TEXT_BYTES;

#[cfg(test)]
mod tests;
mod whois;

pub(crate) struct IdentityResolver {
    client: reqwest::blocking::Client,
}

const MAX_VIEWERS: usize = 128;
const MAX_AGENT_BINDINGS: usize = 256;

fn default_none<T>() -> Option<T> {
    None
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct Principal {
    pub id: String,
    pub label: String,
    pub role: crate::engine::Role,
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentDeclaration>,
}

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserRole {
    Viewer,
    Operator,
}

impl From<BrowserRole> for crate::engine::Role {
    fn from(value: BrowserRole) -> Self {
        match value {
            BrowserRole::Viewer => Self::Viewer,
            BrowserRole::Operator => Self::Operator,
        }
    }
}

/// Bounded agent declaration attached to a viewer identity. This is operator
/// configuration, not verified model execution.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentDeclaration {
    pub harness: String,
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewerBinding {
    pub id: String,
    pub label: String,
    pub token_file: std::path::PathBuf,
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentDeclaration>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TailnetBinding {
    /// Tailscale UserProfile.ID, represented as its exact decimal string.
    pub user_id: String,
    pub login_name: String,
    pub label: String,
    pub role: BrowserRole,
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentDeclaration>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProxyProfile {
    pub listen_address: std::net::SocketAddr,
    pub credential_file: std::path::PathBuf,
    pub tailscaled_socket_path: std::path::PathBuf,
    pub principals: Vec<TailnetBinding>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessProfile {
    pub schema: String,
    #[serde(default = "Vec::new")]
    pub viewers: Vec<ViewerBinding>,
    #[serde(default = "default_none")]
    pub proxy: Option<ProxyProfile>,
}

impl Default for AccessProfile {
    fn default() -> Self {
        Self {
            schema: "kiln.web-access.v1".into(),
            viewers: Vec::new(),
            proxy: None,
        }
    }
}

impl AccessProfile {
    pub fn identity(&self) -> Result<String, String> {
        self.admit()?;
        crate::engine::identity(self).map(|id| id.as_str().to_owned())
    }

    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        crate::load_named_json(path, 262_144, "access policy", Self::admit)
    }

    pub fn admit(&self) -> Result<(), String> {
        if self.schema != "kiln.web-access.v1" || self.viewers.len() > MAX_VIEWERS {
            return Err("access policy schema or bound rejected".into());
        }
        let mut ids = std::collections::BTreeSet::new();
        for viewer in &self.viewers {
            if !crate::profile::identifier(&viewer.id)
                || !display_label(&viewer.label)
                || !crate::cfgmodel::absolute(&viewer.token_file)
                || !ids.insert(&viewer.id)
                || viewer.agent.as_ref().is_some_and(|agent| {
                    !agent_text(&agent.harness)
                        || agent.model.as_ref().is_some_and(|model| !agent_text(model))
                })
            {
                return Err("viewer binding rejected".into());
            }
        }
        if let Some(proxy) = &self.proxy {
            admit_proxy(proxy)?;
        }
        Ok(())
    }

    /// Exact review principal ids and declarations for agent viewer bindings.
    #[must_use]
    pub fn agent_bindings(&self) -> std::collections::BTreeMap<String, AgentDeclaration> {
        let mut agents = std::collections::BTreeMap::new();
        for viewer in &self.viewers {
            if agents.len() >= MAX_AGENT_BINDINGS {
                break;
            }
            if let Some(agent) = &viewer.agent {
                agents.insert(format!("viewer:{}", viewer.id), agent.clone());
            }
        }
        if let Some(proxy) = &self.proxy {
            for binding in &proxy.principals {
                if agents.len() >= MAX_AGENT_BINDINGS {
                    break;
                }
                if let Some(agent) = &binding.agent {
                    agents.insert(format!("tailscale:{}", binding.user_id), agent.clone());
                }
            }
        }
        agents
    }

    /// Exact review principal ids declared as agents by viewer bindings.
    #[must_use]
    pub fn agent_principals(&self) -> std::collections::BTreeSet<String> {
        self.agent_bindings().into_keys().collect()
    }

    pub(crate) fn forwarded(&self, id: &str) -> Option<Principal> {
        let user_id = id.strip_prefix("tailscale:")?;
        let binding = self
            .proxy
            .as_ref()?
            .principals
            .iter()
            .find(|binding| user_id == binding.user_id)?;
        Some(Principal {
            id: id.to_owned(),
            label: binding.label.clone(),
            role: binding.role.into(),
            agent: binding.agent.clone(),
        })
    }
}

fn admit_proxy(proxy: &ProxyProfile) -> Result<(), String> {
    if !proxy.listen_address.ip().is_loopback()
        || proxy.listen_address.port() == 0
        || !crate::cfgmodel::absolute(&proxy.credential_file)
        || !crate::cfgmodel::absolute(&proxy.tailscaled_socket_path)
        || proxy.principals.is_empty()
        || proxy.principals.len() > MAX_VIEWERS
    {
        return Err("private proxy policy rejected".into());
    }
    let mut users = std::collections::BTreeSet::new();
    let mut logins = std::collections::BTreeSet::new();
    for binding in &proxy.principals {
        if binding.user_id.is_empty()
            || binding.user_id.len() > 20
            || binding.user_id.parse::<u64>().is_err()
            || !binding.user_id.bytes().all(|b| b.is_ascii_digit())
            || binding.user_id.starts_with('0')
            || !display_label(&binding.label)
            || !display_label(&binding.login_name)
            || binding.login_name.contains('*')
            || binding.agent.as_ref().is_some_and(|agent| {
                !agent_text(&agent.harness)
                    || agent.model.as_ref().is_some_and(|model| !agent_text(model))
            })
            || !users.insert(&binding.user_id)
            || !logins.insert(&binding.login_name)
        {
            return Err("tailnet principal binding rejected".into());
        }
    }
    Ok(())
}

/// Bounded printable-ASCII display label for human-readable viewer labels (e.g. `"Agent viewer"`)
/// and Tailscale login names (e.g. `"operator@example.com"`). Intentionally distinct from
/// filesystem/slug identifiers.
fn display_label(value: &str) -> bool {
    !value.is_empty() && value.len() <= 128 && value.bytes().all(|b| (b' '..=b'~').contains(&b))
}

fn agent_text(value: &str) -> bool {
    !value.is_empty()
        && value.trim() == value
        && value.len() <= MAX_AGENT_TEXT_BYTES
        && !value.chars().any(char::is_control)
}
