//! Resolved connection targets, scoped execution specifications, and host routing.

mod calls;
mod dispatch;
mod ops;

/// Scoped child execution specification for a per-user `hc` connection.
#[derive(Clone, Debug)]
pub struct ScopedHcExec {
    pub(in crate::collab::links) executable: std::path::PathBuf,
    pub(in crate::collab::links) backend: kiln_adapter_herdr::inventory::HerdrBackend,
    pub(in crate::collab::links) current_dir: std::path::PathBuf,
    pub(in crate::collab::links) environment: std::collections::BTreeMap<String, String>,
    pub(in crate::collab::links) timeout_ms: u64,
    pub(in crate::collab::links) max_output_bytes: usize,
    pub(in crate::collab::links) base_inventory:
        Option<kiln_adapter_herdr::inventory::HerdrInventory>,
    pub(in crate::collab::links) herdr_machine_override: Option<String>,
    pub(in crate::collab::links) pinned_machine: Option<String>,
    pub(in crate::collab::links) coordinator_machine: String,
}

/// Terminal client routed to either the shared `"all"` [`kiln_adapter_herdr::HerdrClient`]
/// or a per-user scoped `hc` invocation carrying isolated `HERDR_SOCKET` / environment.
#[derive(Clone, Debug)]
pub enum ScopedHcClient {
    Shared(Box<kiln_adapter_herdr::HerdrClient>),
    Scoped(Box<ScopedHcExec>),
}

/// Resolved connection target produced by [`super::HcConnectionStore::resolve_for`].
#[derive(Clone, Debug)]
pub struct ResolvedHcConnection {
    pub connection_id: String,
    pub owner: String,
    pub scope: kiln_fleet_core::wire_types::HcConnectionScope,
    pub pinned_machine: Option<String>,
    pub client: Option<ScopedHcClient>,
}

#[derive(Debug, serde::Deserialize)]
struct ScopedHcGetDetail {
    #[serde(default = "crate::runtime::default_none")]
    cols: Option<u32>,
    #[serde(default = "crate::runtime::default_none")]
    rows: Option<u32>,
    #[serde(default = "crate::runtime::default_none")]
    state: Option<String>,
}

impl ResolvedHcConnection {
    /// Validate `host` against enrolled machines + optional pinned machine and
    /// return the ready [`ScopedHcClient`].
    ///
    /// # Errors
    /// Returns `NotFound` (`404`) for unknown/mismatched hosts, or `Unavailable` (`503`)
    /// when no Herdr inventory or host route is available.
    pub fn client_for_host(
        &self,
        host: &str,
        coordinator: &str,
        configured_machines: &std::collections::BTreeSet<&str>,
    ) -> Result<ScopedHcClient, super::fault::HcConnectionError> {
        if !crate::config::machine_label(host) || !configured_machines.contains(host) {
            return Err(super::fault::HcConnectionError::not_found(
                "fleet_herdr_host_unknown",
                "host is not configured for Herdr windows",
            ));
        }
        if let Some(ref pinned) = self.pinned_machine
            && pinned != host
        {
            return Err(super::fault::HcConnectionError::not_found(
                "fleet_herdr_host_unknown",
                format!(
                    "hc connection `{}` is pinned to host `{pinned}`, not `{host}`",
                    self.connection_id
                ),
            ));
        }
        let Some(client) = &self.client else {
            return Err(super::fault::HcConnectionError::unavailable(
                "fleet_herdr_unavailable",
                "no Herdr inventory is attached",
            ));
        };
        match client {
            ScopedHcClient::Shared(herdr) => {
                let Some(machine) = herdr.inventory().machine(host) else {
                    return Err(super::fault::HcConnectionError::not_found(
                        "fleet_herdr_host_unknown",
                        "host is not configured for Herdr windows",
                    ));
                };
                if host != coordinator && machine.herdr_machine.is_none() {
                    return Err(super::fault::HcConnectionError::unavailable(
                        "fleet_herdr_unavailable",
                        "no Herdr route is configured for this host",
                    ));
                }
            }
            ScopedHcClient::Scoped(scoped) => {
                if !scoped.has_route_for(host) {
                    return Err(super::fault::HcConnectionError::unavailable(
                        "fleet_herdr_unavailable",
                        "no Herdr route is configured for this host",
                    ));
                }
            }
        }
        Ok(client.clone())
    }

    /// Determine target host list for `GET /v1/windows` under this connection.
    ///
    /// # Errors
    /// Returns `NotFound` (`404`) when an explicit `machine_filter` names an unknown host.
    pub fn target_hosts(
        &self,
        machine_filter: Option<&str>,
        coordinator: &str,
        configured_machines: &std::collections::BTreeSet<&str>,
    ) -> Result<Vec<String>, super::fault::HcConnectionError> {
        if let Some(single) = machine_filter {
            if !configured_machines.contains(single) {
                return Err(super::fault::HcConnectionError::not_found(
                    "fleet_herdr_host_unknown",
                    "host is not configured for Herdr windows",
                ));
            }
            if let Some(ref pinned) = self.pinned_machine
                && pinned != single
            {
                return Ok(Vec::new());
            }
            return Ok(vec![single.to_owned()]);
        }
        if let Some(ref pinned) = self.pinned_machine {
            return Ok(vec![pinned.clone()]);
        }
        match &self.client {
            Some(ScopedHcClient::Shared(herdr)) => Ok(herdr
                .inventory()
                .machines
                .iter()
                .filter(|m| m.label == coordinator || m.herdr_machine.is_some())
                .map(|m| m.label.clone())
                .collect()),
            Some(ScopedHcClient::Scoped(scoped)) => Ok(scoped.target_hosts(configured_machines)),
            None => Ok(configured_machines
                .iter()
                .map(|m| (*m).to_owned())
                .collect()),
        }
    }

    /// Return `true` when this resolved connection has an executable route for `host`.
    #[must_use]
    pub fn has_route_for_host(&self, host: &str, coordinator: &str) -> bool {
        if let Some(ref pinned) = self.pinned_machine
            && pinned != host
        {
            return false;
        }
        match &self.client {
            Some(ScopedHcClient::Shared(herdr)) => herdr
                .inventory()
                .machine(host)
                .is_some_and(|m| host == coordinator || m.herdr_machine.is_some()),
            Some(ScopedHcClient::Scoped(scoped)) => scoped.has_route_for(host),
            None => false,
        }
    }

    /// Build the [`crate::pane_hub::PaneAttachSpec`] for live `hc attach --observe` streaming.
    ///
    /// # Errors
    /// Returns a diagnostic suitable for an SSE `fallback` event.
    pub fn build_attach_spec(
        &self,
        host: &str,
        pane_id: &str,
        history: u32,
        coordinator: &str,
        configured_machines: &std::collections::BTreeSet<&str>,
    ) -> Result<crate::pane_hub::PaneAttachSpec, String> {
        let client = self
            .client_for_host(host, coordinator, configured_machines)
            .map_err(super::fault::HcConnectionError::into_message)?;
        match client {
            ScopedHcClient::Shared(herdr) => {
                crate::pane_hub::build_hc_attach_spec(herdr.inventory(), host, pane_id, history)
            }
            ScopedHcClient::Scoped(scoped) => scoped.build_attach_spec(host, pane_id, history),
        }
    }
}
