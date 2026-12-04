//! Per-host and bulk Herdr terminal window inventory endpoints.

struct BulkWindowQuery {
    machine: Option<String>,
    connection: Option<String>,
    owner: Option<String>,
}

fn parse_bulk_query(
    query: Option<&str>,
) -> Result<BulkWindowQuery, crate::gateway::core::ReplyErr> {
    let mut machine: Option<String> = None;
    let mut connection: Option<String> = None;
    let mut owner: Option<String> = None;
    let Some(raw) = query else {
        return Ok(BulkWindowQuery {
            machine,
            connection,
            owner,
        });
    };
    for pair in raw.split('&').filter(|part| !part.is_empty()) {
        let Some((key, value)) = pair.split_once('=') else {
            return Err(crate::gateway::core::err_reply(
                400,
                "fleet_query",
                "malformed query parameter",
            ));
        };
        match key {
            "machine" if machine.is_none() => {
                let parsed = kiln_fleet_core::wire_types::MachineLabel::parse(value)
                    .map_err(|msg| crate::gateway::core::err_reply(400, "fleet_query", msg))?;
                machine = Some(parsed.into_inner());
            }
            "connection" if connection.is_none() => {
                let parsed = kiln_fleet_core::wire_types::HcConnectionId::parse(value)
                    .map_err(|msg| crate::gateway::core::err_reply(400, "fleet_query", msg))?;
                connection = Some(parsed.into_inner());
            }
            "owner" if owner.is_none() => {
                let parsed = kiln_fleet_core::wire_types::TenantId::parse(value)
                    .map_err(|msg| crate::gateway::core::err_reply(400, "fleet_query", msg))?;
                owner = Some(parsed.into_inner());
            }
            _ => {
                return Err(crate::gateway::core::err_reply(
                    400,
                    "fleet_query",
                    format!("duplicate or unknown query parameter `{key}`"),
                ));
            }
        }
    }
    Ok(BulkWindowQuery {
        machine,
        connection,
        owner,
    })
}

fn bulk_etag_response(
    request: &crate::http::Request,
    bulk: &kiln_fleet_core::wire_types::BulkWindowsResponse,
) -> crate::http::Response {
    let etag_payload = serde_json::json!({
        "rv": bulk.rv,
        "connection": bulk.connection,
        "owner": bulk.owner,
        "hosts": bulk.hosts,
    });
    let etag = crate::gateway::core::diag::compute_json_etag("win", bulk.rv, &etag_payload);
    if request.matches_etag(&etag) {
        return crate::http::Response::not_modified(etag);
    }
    crate::http::Response::new(200, serde_json::json!(bulk)).with_etag(etag)
}

impl crate::gateway::core::Service {
    fn rex_wire_panes(&self, host: &str) -> Vec<kiln_fleet_core::wire_types::WireHerdrPane> {
        let Some(rex) = self.rex_client() else {
            return Vec::new();
        };
        if !rex.has_host(host) {
            return Vec::new();
        }
        match rex.list_panes(host) {
            Ok(panes) => panes.iter().map(crate::pane_hub::rex_pane_to_wire).collect(),
            Err(_) => Vec::new(),
        }
    }

    // r[impl kiln.sdlc.herdr_windows]
    pub(in crate::gateway) fn herdr_windows(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        host: &str,
        request: &crate::http::Request,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::PaneObserve,
            None,
        )?;
        if !request.body.is_empty() {
            return Err(crate::gateway::core::err_reply(
                400,
                "fleet_query",
                "window inventory does not accept a request body",
            ));
        }
        let connection_id = super::parse_optional_connection_query(request.query.as_deref())?;
        let is_shared_connection = connection_id
            .as_deref()
            .is_none_or(|id| id == kiln_fleet_core::wire_types::HC_CONNECTION_ALL_ID);
        let (resolved_connection_id, mut windows, rv) =
            match self.window_host_for(host, connection_id.as_deref(), principal) {
                Ok((resolved, client)) => {
                    if matches!(client, crate::hc_connections::ScopedHcClient::Shared(_))
                        && let Some((live_panes, observed_at_ms)) = self
                            .core_observations
                            .lock()
                            .ok()
                            .and_then(|obs| obs.live_panes(host, now_ms))
                    {
                        (
                            resolved.connection_id,
                            live_panes,
                            self.pane_cache.rv().max(observed_at_ms),
                        )
                    } else {
                        let cached = self
                            .pane_cache
                            .get_or_fetch_for(&resolved.connection_id, host, now_ms, || {
                                client.list_panes(host)
                            })
                            .map_err(crate::gateway::core::diag::html::window_read_error)?;
                        let wire = cached
                            .windows
                            .iter()
                            .map(crate::pane_hub::herdr_pane_to_wire)
                            .collect();
                        (resolved.connection_id, wire, self.pane_cache.rv())
                    }
                }
                Err(herdr_err) => {
                    if is_shared_connection
                        && crate::config::machine_label(host)
                        && self.config.machines().contains(host)
                        && self.rex_client().is_some_and(|rex| rex.has_host(host))
                    {
                        (
                            kiln_fleet_core::wire_types::HC_CONNECTION_ALL_ID.to_owned(),
                            Vec::new(),
                            self.pane_cache.rv(),
                        )
                    } else {
                        return Err(herdr_err);
                    }
                }
            };
        if is_shared_connection {
            windows.extend(self.rex_wire_panes(host));
        }
        let windows_json = serde_json::json!(windows);
        let payload = serde_json::json!({ "machine": host, "windows": windows_json });
        let etag_payload = serde_json::json!({
            "connection": resolved_connection_id,
            "machine": host,
            "windows": windows_json,
        });
        let etag = crate::gateway::core::diag::compute_json_etag("win", rv, &etag_payload);
        if request.matches_etag(&etag) {
            return Ok(crate::http::Response::not_modified(etag));
        }
        Ok(crate::http::Response::new(200, payload).with_etag(etag))
    }

    pub(in crate::gateway) fn bulk_windows(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        request: &crate::http::Request,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::PaneObserve,
            None,
        )?;
        let query = parse_bulk_query(request.query.as_deref())?;
        let Some(resolved) = self.resolve_bulk_connection(principal, &query)? else {
            let bulk = kiln_fleet_core::wire_types::BulkWindowsResponse {
                rv: self.pane_cache.rv(),
                cached_at_ms: now_ms,
                hosts: Vec::new(),
                connection: None,
                owner: query.owner,
            };
            return Ok(bulk_etag_response(request, &bulk));
        };
        let configured_machines = self.config.machines();
        let target_hosts = resolved
            .target_hosts(
                query.machine.as_deref(),
                &self.config.machine,
                &configured_machines,
            )
            .map_err(crate::gateway::core::diag::mappers::hc_connection_error_response)?;
        let hosts = self.collect_bulk_hosts(&resolved, &target_hosts, now_ms);
        let bulk = kiln_fleet_core::wire_types::BulkWindowsResponse {
            rv: self.pane_cache.rv(),
            cached_at_ms: now_ms,
            hosts,
            connection: Some(resolved.connection_id),
            owner: Some(resolved.owner),
        };
        Ok(bulk_etag_response(request, &bulk))
    }

    fn resolve_bulk_connection(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        query: &BulkWindowQuery,
    ) -> Result<Option<crate::hc_connections::ResolvedHcConnection>, crate::gateway::core::ReplyErr>
    {
        if let Some(ref requested_owner) = query.owner
            && !requested_owner.eq_ignore_ascii_case("all")
            && !crate::hc_connections::principal_owns_or_admin(principal, requested_owner)
        {
            return Err(crate::gateway::core::err_reply(
                403,
                "fleet_hc_connection_forbidden",
                format!(
                    "principal `{}` cannot query hc windows owned by `{requested_owner}`",
                    principal.display_name()
                ),
            ));
        }
        let effective_connection = match (query.connection.as_deref(), query.owner.as_deref()) {
            (Some(conn), _) => Some(conn.to_owned()),
            (None, Some(owner)) => {
                let found = self
                    .hc_connections
                    .first_connection_id_for_owner(owner, principal)
                    .map_err(crate::gateway::core::diag::mappers::hc_connection_error_response)?;
                let Some(found) = found else {
                    return Ok(None);
                };
                Some(found)
            }
            (None, None) => None,
        };
        let resolved = self
            .hc_connections
            .resolve_for(
                effective_connection.as_deref(),
                principal,
                self.herdr_client(),
            )
            .map_err(crate::gateway::core::diag::mappers::hc_connection_error_response)?;
        if let Some(ref requested_owner) = query.owner
            && !resolved.owner.eq_ignore_ascii_case(requested_owner)
        {
            return Err(crate::gateway::core::err_reply(
                404,
                "fleet_hc_connection_unknown",
                format!(
                    "hc connection `{}` is not owned by `{requested_owner}`",
                    resolved.connection_id
                ),
            ));
        }
        Ok(Some(resolved))
    }

    fn collect_bulk_hosts(
        &self,
        resolved: &crate::hc_connections::ResolvedHcConnection,
        target_hosts: &[String],
        now_ms: u64,
    ) -> Vec<kiln_fleet_core::wire_types::BulkWindowsHostDto> {
        let mut hosts = Vec::with_capacity(target_hosts.len());
        for host in target_hosts {
            let entry = self.fetch_bulk_host_entry(resolved, host, now_ms);
            hosts.push(entry);
        }
        hosts
    }

    fn fetch_bulk_host_entry(
        &self,
        resolved: &crate::hc_connections::ResolvedHcConnection,
        host: &str,
        now_ms: u64,
    ) -> kiln_fleet_core::wire_types::BulkWindowsHostDto {
        let is_shared_connection =
            resolved.connection_id == kiln_fleet_core::wire_types::HC_CONNECTION_ALL_ID;
        let rex_panes = if is_shared_connection {
            self.rex_wire_panes(host)
        } else {
            Vec::new()
        };
        let Some(client) = resolved.client.as_ref() else {
            if !rex_panes.is_empty() {
                return kiln_fleet_core::wire_types::BulkWindowsHostDto {
                    machine: host.to_owned(),
                    windows: rex_panes,
                    cached_at_ms: now_ms,
                    stale: false,
                    error: None,
                };
            }
            return kiln_fleet_core::wire_types::BulkWindowsHostDto {
                machine: host.to_owned(),
                windows: Vec::new(),
                cached_at_ms: 0,
                stale: true,
                error: Some("no Herdr inventory is attached".to_owned()),
            };
        };
        if !resolved.has_route_for_host(host, &self.config.machine) {
            if !rex_panes.is_empty() {
                return kiln_fleet_core::wire_types::BulkWindowsHostDto {
                    machine: host.to_owned(),
                    windows: rex_panes,
                    cached_at_ms: now_ms,
                    stale: false,
                    error: None,
                };
            }
            return kiln_fleet_core::wire_types::BulkWindowsHostDto {
                machine: host.to_owned(),
                windows: Vec::new(),
                cached_at_ms: 0,
                stale: true,
                error: Some("no Herdr route is configured for this host".to_owned()),
            };
        }
        if matches!(client, crate::hc_connections::ScopedHcClient::Shared(_))
            && let Some((mut windows, observed_at_ms)) = self
                .core_observations
                .lock()
                .ok()
                .and_then(|obs| obs.live_panes(host, now_ms))
        {
            windows.extend(rex_panes);
            return kiln_fleet_core::wire_types::BulkWindowsHostDto {
                machine: host.to_owned(),
                windows,
                cached_at_ms: observed_at_ms,
                stale: false,
                error: None,
            };
        }
        let mut entry =
            self.pane_cache
                .get_or_fetch_bulk_for(&resolved.connection_id, host, now_ms, || {
                    client.list_panes(host)
                });
        if !rex_panes.is_empty() {
            entry.windows.extend(rex_panes);
            if entry.stale {
                entry.stale = false;
                entry.error = None;
                entry.cached_at_ms = now_ms;
            }
        }
        entry
    }
}
