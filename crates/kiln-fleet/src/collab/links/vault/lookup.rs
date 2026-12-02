//! Connection resolution and scoped execution builder for [`super::HcConnectionStore`].

struct ScopedExecParams<'a> {
    executable: std::path::PathBuf,
    backend: kiln_adapter_herdr::inventory::HerdrBackend,
    socket_path: Option<&'a str>,
    herdr_machine_override: Option<&'a str>,
    pinned_machine: Option<&'a str>,
    extra_env: &'a std::collections::BTreeMap<String, String>,
    default_herdr: Option<&'a kiln_adapter_herdr::HerdrClient>,
    coordinator_machine: &'a str,
}

impl super::HcConnectionStore {
    /// Resolve a target `hc` connection for `principal`.
    ///
    /// - `None` or `Some("all")` resolves the shared `"all"` connection.
    /// - `Some(id)` verifies existence (`404`), enforces `principal.is_admin() || owner == principal`
    ///   (`403 fleet_hc_connection_forbidden`), and builds a scoped client carrying `HERDR_SOCKET`
    ///   and any configured `environment` / `herdr_machine` overrides.
    ///
    /// # Errors
    /// Returns `Invalid` (`400`), `Forbidden` (`403`), `NotFound` (`404`), or `Internal` (`500`).
    pub fn resolve_for(
        &self,
        connection_id_opt: Option<&str>,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        default_herdr: Option<kiln_adapter_herdr::HerdrClient>,
    ) -> Result<super::super::proxy::ResolvedHcConnection, super::super::fault::HcConnectionError>
    {
        let parsed_id = match connection_id_opt {
            None => kiln_fleet_core::wire_types::HcConnectionId::all(),
            Some(raw) => {
                kiln_fleet_core::wire_types::HcConnectionId::parse(raw).map_err(|msg| {
                    super::super::fault::HcConnectionError::invalid("fleet_query", msg)
                })?
            }
        };
        if parsed_id.is_all() {
            return Ok(super::super::proxy::ResolvedHcConnection {
                connection_id: kiln_fleet_core::wire_types::HC_CONNECTION_ALL_ID.to_owned(),
                owner: kiln_fleet_core::wire_types::HC_CONNECTION_ALL_ID.to_owned(),
                scope: kiln_fleet_core::wire_types::HcConnectionScope::All,
                pinned_machine: None,
                client: default_herdr
                    .map(|c| super::super::proxy::ScopedHcClient::Shared(Box::new(c))),
            });
        }
        if let Some(static_conn) = self.static_profiles.get(parsed_id.as_str()) {
            return self.resolve_static(static_conn, principal, default_herdr.as_ref());
        }
        self.resolve_dynamic(parsed_id.as_str(), principal, default_herdr.as_ref())
    }

    fn resolve_static(
        &self,
        static_conn: &super::super::defs::StaticHcConnection,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        default_herdr: Option<&kiln_adapter_herdr::HerdrClient>,
    ) -> Result<super::super::proxy::ResolvedHcConnection, super::super::fault::HcConnectionError>
    {
        if !super::super::checks::principal_owns_or_admin(principal, &static_conn.owner) {
            return Err(super::super::fault::HcConnectionError::forbidden(
                "fleet_hc_connection_forbidden",
                format!(
                    "principal `{}` is not permitted to access hc connection `{}`",
                    principal.display_name(),
                    static_conn.id
                ),
            ));
        }
        let backend = static_conn.effective_backend(default_herdr);
        let exec = build_scoped_exec(ScopedExecParams {
            executable: static_conn.executable.clone(),
            backend,
            socket_path: static_conn.socket_path.as_deref(),
            herdr_machine_override: static_conn.herdr_machine.as_deref(),
            pinned_machine: static_conn.machine.as_deref(),
            extra_env: &static_conn.environment,
            default_herdr,
            coordinator_machine: &self.coordinator_machine,
        });
        Ok(super::super::proxy::ResolvedHcConnection {
            connection_id: static_conn.id.clone(),
            owner: static_conn.owner.clone(),
            scope: kiln_fleet_core::wire_types::HcConnectionScope::User,
            pinned_machine: static_conn.machine.clone(),
            client: Some(super::super::proxy::ScopedHcClient::Scoped(Box::new(exec))),
        })
    }

    fn resolve_dynamic(
        &self,
        id: &str,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        default_herdr: Option<&kiln_adapter_herdr::HerdrClient>,
    ) -> Result<super::super::proxy::ResolvedHcConnection, super::super::fault::HcConnectionError>
    {
        let dynamic = {
            let guard = self.state.lock().map_err(|_| {
                super::super::fault::HcConnectionError::internal(
                    "fleet_hc_connections_lock",
                    "hc connections lock poisoned",
                )
            })?;
            guard.file.entries.get(id).cloned()
        };
        let Some(entry) = dynamic else {
            return Err(super::super::fault::HcConnectionError::not_found(
                "fleet_hc_connection_unknown",
                format!("hc connection `{id}` does not exist"),
            ));
        };
        if !super::super::checks::principal_owns_or_admin(principal, &entry.owner) {
            return Err(super::super::fault::HcConnectionError::forbidden(
                "fleet_hc_connection_forbidden",
                format!(
                    "principal `{}` is not permitted to access hc connection `{}`",
                    principal.display_name(),
                    entry.id
                ),
            ));
        }
        let empty_env = std::collections::BTreeMap::new();
        let client = default_herdr.map(|herdr| {
            let exec = build_scoped_exec(ScopedExecParams {
                executable: herdr.inventory().executable.clone(),
                backend: herdr.inventory().effective_backend(),
                socket_path: entry.socket_path.as_deref(),
                herdr_machine_override: entry.herdr_machine.as_deref(),
                pinned_machine: entry.machine.as_deref(),
                extra_env: &empty_env,
                default_herdr: Some(herdr),
                coordinator_machine: &self.coordinator_machine,
            });
            super::super::proxy::ScopedHcClient::Scoped(Box::new(exec))
        });
        Ok(super::super::proxy::ResolvedHcConnection {
            connection_id: entry.id,
            owner: entry.owner,
            scope: kiln_fleet_core::wire_types::HcConnectionScope::User,
            pinned_machine: entry.machine,
            client,
        })
    }
}

fn build_scoped_exec(params: ScopedExecParams<'_>) -> super::super::proxy::ScopedHcExec {
    let mut environment = std::collections::BTreeMap::new();
    let (current_dir, timeout_ms, max_output_bytes, base_inventory) = match params.default_herdr {
        Some(client) => {
            let inv = client.inventory();
            for (k, v) in inv.environment.entries() {
                if environment.len() >= super::super::defs::MAX_SCOPED_ENV_VARS {
                    break;
                }
                environment.insert(k.to_owned(), v.to_owned());
            }
            (
                std::path::PathBuf::from(&inv.environment.home),
                inv.timeout_ms,
                inv.max_output_bytes,
                Some(inv.clone()),
            )
        }
        None => {
            environment.insert(
                "HOME".to_owned(),
                super::super::defs::FALLBACK_HOME.to_owned(),
            );
            environment.insert(
                "PATH".to_owned(),
                super::super::defs::FALLBACK_PATH.to_owned(),
            );
            (
                std::path::PathBuf::from(super::super::defs::FALLBACK_HOME),
                kiln_adapter_herdr::inventory::DEFAULT_TIMEOUT_MS,
                kiln_adapter_herdr::inventory::DEFAULT_MAX_OUTPUT_BYTES,
                None,
            )
        }
    };
    for (k, v) in params.extra_env {
        if environment.len() >= super::super::defs::MAX_SCOPED_ENV_VARS
            && !environment.contains_key(k)
        {
            break;
        }
        environment.insert(k.clone(), v.clone());
    }
    if let Some(socket) = params.socket_path {
        environment.insert(
            super::super::defs::HERDR_SOCKET_ENV.to_owned(),
            socket.to_owned(),
        );
    }
    super::super::proxy::ScopedHcExec {
        executable: params.executable,
        backend: params.backend,
        current_dir,
        environment,
        timeout_ms,
        max_output_bytes,
        base_inventory,
        herdr_machine_override: params.herdr_machine_override.map(ToOwned::to_owned),
        pinned_machine: params.pinned_machine.map(ToOwned::to_owned),
        coordinator_machine: params.coordinator_machine.to_owned(),
    }
}
