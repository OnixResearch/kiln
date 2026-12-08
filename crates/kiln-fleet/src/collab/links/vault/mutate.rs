//! Registration and removal mutations on [`super::HcConnectionStore`].

struct ValidatedRegisterFields {
    id: kiln_fleet_core::wire_types::HcConnectionId,
    owner: String,
    label: String,
    socket_path: Option<String>,
    herdr_machine: Option<String>,
    machine: Option<String>,
}

fn validate_register_fields(
    req: &kiln_fleet_core::wire_types::HcConnectionRegisterRequest,
    principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
) -> Result<ValidatedRegisterFields, super::super::fault::HcConnectionError> {
    let label = super::super::checks::validate_connection_label(&req.label).map_err(|msg| {
        super::super::fault::HcConnectionError::invalid("fleet_hc_connection_invalid", msg)
    })?;
    let owner = match &req.owner {
        Some(requested) => {
            if !super::super::checks::principal_owns_or_admin(principal, requested.as_str()) {
                return Err(super::super::fault::HcConnectionError::forbidden(
                    "fleet_hc_connection_forbidden",
                    format!(
                        "principal `{}` cannot register an hc connection for owner `{}`",
                        principal.display_name(),
                        requested.as_str()
                    ),
                ));
            }
            requested.as_str().to_owned()
        }
        None => principal.display_name().to_ascii_lowercase(),
    };
    let id = match &req.id {
        Some(explicit) => {
            if explicit.is_all() {
                return Err(super::super::fault::HcConnectionError::invalid(
                    "fleet_hc_connection_reserved",
                    "connection id `all` is reserved for the shared fleet connection",
                ));
            }
            explicit.clone()
        }
        None => super::super::checks::derive_connection_id(&owner, &label).map_err(|msg| {
            super::super::fault::HcConnectionError::invalid("fleet_hc_connection_invalid", msg)
        })?,
    };
    if id.is_all() {
        return Err(super::super::fault::HcConnectionError::invalid(
            "fleet_hc_connection_reserved",
            "connection id `all` is reserved for the shared fleet connection",
        ));
    }
    let socket_path = super::super::checks::validate_socket_path(req.socket_path.as_deref())
        .map_err(|msg| {
            super::super::fault::HcConnectionError::invalid("fleet_hc_connection_invalid", msg)
        })?;
    let herdr_machine = super::super::checks::validate_herdr_machine(req.herdr_machine.as_deref())
        .map_err(|msg| {
            super::super::fault::HcConnectionError::invalid("fleet_hc_connection_invalid", msg)
        })?;
    let machine = req.machine.as_ref().map(|m| m.as_str().to_owned());
    Ok(ValidatedRegisterFields {
        id,
        owner,
        label,
        socket_path,
        herdr_machine,
        machine,
    })
}

impl super::HcConnectionStore {
    /// Validate that `id` does not collide with any node-local static profile
    /// (called on the cluster leader before proposing to Raft).
    ///
    /// # Errors
    /// Returns a `409 Conflict` error if `id` is statically configured.
    pub fn check_static_conflict(
        &self,
        id: &str,
    ) -> Result<(), super::super::fault::HcConnectionError> {
        if self.static_profiles.contains_key(id) {
            return Err(super::super::fault::HcConnectionError::conflict(
                "fleet_hc_connection_static",
                format!("hc connection `{id}` is statically configured"),
            ));
        }
        Ok(())
    }

    /// Register or replace a dynamic per-user `hc` connection without checking
    /// node-local `static_profiles` (used during deterministic Raft apply after
    /// leader admission has already checked static conflicts).
    ///
    /// # Errors
    /// Same validation, CAS, ownership, and persistence errors as [`Self::register`].
    pub fn register_replicated(
        &self,
        req: &kiln_fleet_core::wire_types::HcConnectionRegisterRequest,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        default_herdr: Option<&kiln_adapter_herdr::HerdrClient>,
        now_ms: u64,
    ) -> Result<
        (kiln_fleet_core::wire_types::HcConnectionProfileDto, u64),
        super::super::fault::HcConnectionError,
    > {
        self.register_inner(req, principal, default_herdr, now_ms, false)
    }

    /// Register or update a dynamic per-user `hc` connection and persist atomically.
    ///
    /// # Errors
    /// Returns `Invalid` (`400`) for reserved `"all"`, invalid fields, or capacity limits;
    /// `Forbidden` (`403`) when a non-admin targets another user's owner or existing connection;
    /// `Conflict` (`409`) on CAS `expected_rv` mismatch or static-profile collision;
    /// or `Internal` (`500`) on lock/persistence failure.
    pub fn register(
        &self,
        req: &kiln_fleet_core::wire_types::HcConnectionRegisterRequest,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        default_herdr: Option<&kiln_adapter_herdr::HerdrClient>,
        now_ms: u64,
    ) -> Result<
        (kiln_fleet_core::wire_types::HcConnectionProfileDto, u64),
        super::super::fault::HcConnectionError,
    > {
        self.register_inner(req, principal, default_herdr, now_ms, true)
    }

    fn register_inner(
        &self,
        req: &kiln_fleet_core::wire_types::HcConnectionRegisterRequest,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        default_herdr: Option<&kiln_adapter_herdr::HerdrClient>,
        now_ms: u64,
        check_static: bool,
    ) -> Result<
        (kiln_fleet_core::wire_types::HcConnectionProfileDto, u64),
        super::super::fault::HcConnectionError,
    > {
        let fields = validate_register_fields(req, principal)?;
        let mut guard = self.state.lock().map_err(|_| {
            super::super::fault::HcConnectionError::internal(
                "fleet_hc_connections_lock",
                "hc connections lock poisoned",
            )
        })?;
        let current_rv = guard.file.rv.max(1);
        if let Some(expected_rv) = req.expected_rv
            && expected_rv != current_rv
        {
            return Err(super::super::fault::HcConnectionError::cas_conflict(
                expected_rv,
                current_rv,
            ));
        }
        if check_static && self.static_profiles.contains_key(fields.id.as_str()) {
            return Err(super::super::fault::HcConnectionError::conflict(
                "fleet_hc_connection_static",
                format!(
                    "hc connection `{}` is statically configured",
                    fields.id.as_str()
                ),
            ));
        }
        if let Some(existing) = guard.file.entries.get(fields.id.as_str())
            && !super::super::checks::principal_owns_or_admin(principal, &existing.owner)
        {
            return Err(super::super::fault::HcConnectionError::forbidden(
                "fleet_hc_connection_forbidden",
                format!(
                    "principal `{}` cannot modify hc connection `{}` owned by `{}`",
                    principal.display_name(),
                    fields.id.as_str(),
                    existing.owner
                ),
            ));
        }
        self.commit_register(&mut guard, fields, default_herdr, now_ms, check_static)
    }

    fn commit_register(
        &self,
        guard: &mut super::HcStoreState,
        fields: ValidatedRegisterFields,
        default_herdr: Option<&kiln_adapter_herdr::HerdrClient>,
        now_ms: u64,
        include_static_in_limit: bool,
    ) -> Result<
        (kiln_fleet_core::wire_types::HcConnectionProfileDto, u64),
        super::super::fault::HcConnectionError,
    > {
        let current_rv = guard.file.rv.max(1);
        let mut next_file = guard.file.clone();
        let entry = super::super::defs::DynamicHcConnectionEntry {
            id: fields.id.as_str().to_owned(),
            owner: fields.owner,
            label: fields.label,
            machine: fields.machine,
            socket_path: fields.socket_path,
            herdr_machine: fields.herdr_machine,
            created_at_ms: now_ms,
        };
        let dto = entry.to_dto(default_herdr);
        next_file.entries.insert(fields.id.into_inner(), entry);
        let static_count = if include_static_in_limit {
            self.static_profiles.len()
        } else {
            0
        };
        let total = static_count.saturating_add(next_file.entries.len());
        if total > crate::config::MAX_USER_HC_CONNECTIONS {
            return Err(super::super::fault::HcConnectionError::invalid(
                "fleet_hc_connection_limit",
                format!(
                    "configured user hc connections cannot exceed {}",
                    crate::config::MAX_USER_HC_CONNECTIONS
                ),
            ));
        }
        let next_rv = current_rv.saturating_add(1);
        next_file.rv = next_rv;

        let seq = guard.stage_seq.saturating_add(1);
        guard.stage_seq = seq;
        super::super::disk::persist_file_atomic(&self.file_path, &next_file, seq).map_err(
            |msg| {
                super::super::fault::HcConnectionError::internal(
                    "fleet_hc_connections_persist",
                    msg,
                )
            },
        )?;
        guard.file = next_file;
        Ok((dto, next_rv))
    }

    /// Remove a dynamic per-user `hc` connection without checking node-local
    /// `static_profiles` (used during deterministic Raft apply).
    ///
    /// # Errors
    /// Same validation, CAS, ownership, not-found, and persistence errors as [`Self::remove`].
    pub fn remove_replicated(
        &self,
        req: &kiln_fleet_core::wire_types::HcConnectionRemoveRequest,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
    ) -> Result<(String, u64), super::super::fault::HcConnectionError> {
        self.remove_inner(req, principal, false)
    }

    /// Remove a dynamic per-user `hc` connection and persist atomically.
    ///
    /// # Errors
    /// Refuses removing `"all"` (`400`) or static entries (`409`), enforces ownership or admin
    /// (`403`), enforces optional CAS `expected_rv` (`409`), and returns `404` when absent.
    pub fn remove(
        &self,
        req: &kiln_fleet_core::wire_types::HcConnectionRemoveRequest,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
    ) -> Result<(String, u64), super::super::fault::HcConnectionError> {
        self.remove_inner(req, principal, true)
    }

    fn remove_inner(
        &self,
        req: &kiln_fleet_core::wire_types::HcConnectionRemoveRequest,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        check_static: bool,
    ) -> Result<(String, u64), super::super::fault::HcConnectionError> {
        if req.id.is_all() {
            return Err(super::super::fault::HcConnectionError::invalid(
                "fleet_hc_connection_reserved",
                "cannot remove built-in `all` hc connection",
            ));
        }
        let mut guard = self.state.lock().map_err(|_| {
            super::super::fault::HcConnectionError::internal(
                "fleet_hc_connections_lock",
                "hc connections lock poisoned",
            )
        })?;
        let current_rv = guard.file.rv.max(1);
        if let Some(expected_rv) = req.expected_rv
            && expected_rv != current_rv
        {
            return Err(super::super::fault::HcConnectionError::cas_conflict(
                expected_rv,
                current_rv,
            ));
        }
        if check_static && self.static_profiles.contains_key(req.id.as_str()) {
            return Err(super::super::fault::HcConnectionError::conflict(
                "fleet_hc_connection_static",
                format!("cannot remove static hc connection `{}`", req.id.as_str()),
            ));
        }
        let Some(existing) = guard.file.entries.get(req.id.as_str()) else {
            return Err(super::super::fault::HcConnectionError::not_found(
                "fleet_hc_connection_unknown",
                format!("hc connection `{}` does not exist", req.id.as_str()),
            ));
        };
        if !super::super::checks::principal_owns_or_admin(principal, &existing.owner) {
            return Err(super::super::fault::HcConnectionError::forbidden(
                "fleet_hc_connection_forbidden",
                format!(
                    "principal `{}` cannot remove hc connection `{}` owned by `{}`",
                    principal.display_name(),
                    req.id.as_str(),
                    existing.owner
                ),
            ));
        }
        self.commit_remove(&mut guard, req.id.as_str(), current_rv)
    }

    fn commit_remove(
        &self,
        guard: &mut super::HcStoreState,
        id: &str,
        current_rv: u64,
    ) -> Result<(String, u64), super::super::fault::HcConnectionError> {
        let mut next_file = guard.file.clone();
        next_file.entries.remove(id);
        let next_rv = current_rv.saturating_add(1);
        next_file.rv = next_rv;

        let seq = guard.stage_seq.saturating_add(1);
        guard.stage_seq = seq;
        super::super::disk::persist_file_atomic(&self.file_path, &next_file, seq).map_err(
            |msg| {
                super::super::fault::HcConnectionError::internal(
                    "fleet_hc_connections_persist",
                    msg,
                )
            },
        )?;
        guard.file = next_file;
        Ok((id.to_owned(), next_rv))
    }
}
