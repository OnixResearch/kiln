//! Thread-safe registry of built-in `"all"`, static config, and dynamic per-user
//! `hc` connections persisted atomically to `hc-connections.json`.

mod lookup;
mod mutate;

#[derive(Debug)]
struct HcStoreState {
    file: super::defs::HcConnectionsFile,
    stage_seq: u64,
}

/// Thread-safe registry of built-in `"all"`, static config, and dynamic per-user
/// `hc` connections persisted atomically to `hc-connections.json`.
#[derive(Debug)]
pub struct HcConnectionStore {
    file_path: std::path::PathBuf,
    coordinator_machine: String,
    static_profiles: std::collections::BTreeMap<String, super::defs::StaticHcConnection>,
    state: std::sync::Mutex<HcStoreState>,
}

impl HcConnectionStore {
    /// Load static `user_hc_connections` from [`crate::config::FleetConfig`] and optional
    /// dynamic registrations from `<db parent>/hc-connections.json`.
    ///
    /// # Errors
    /// Returns a diagnostic if static entries are invalid or an existing
    /// `hc-connections.json` is unreadable, a symlink, malformed, or invalid.
    pub fn load(config: &crate::config::FleetConfig) -> Result<Self, String> {
        let file_path = super::checks::connections_path_for(&config.implementer.database);
        let file = super::disk::load_file_if_present(&file_path)?;
        let mut static_profiles = std::collections::BTreeMap::new();
        for (raw_id, entry) in &config.user_hc_connections {
            if static_profiles.len() >= crate::config::MAX_USER_HC_CONNECTIONS {
                return Err(format!(
                    "configured static user hc connections cannot exceed {}",
                    crate::config::MAX_USER_HC_CONNECTIONS
                ));
            }
            let static_conn = super::defs::StaticHcConnection::from_config(raw_id, entry)?;
            static_profiles.insert(static_conn.id.clone(), static_conn);
        }
        Ok(Self {
            file_path,
            coordinator_machine: config.machine.clone(),
            static_profiles,
            state: std::sync::Mutex::new(HcStoreState { file, stage_seq: 0 }),
        })
    }

    /// Current monotonic resource version of the `hc` connections registry.
    #[must_use]
    pub fn rv(&self) -> u64 {
        match self.state.lock() {
            Ok(guard) => guard.file.rv.max(1),
            Err(poisoned) => poisoned.into_inner().file.rv.max(1),
        }
    }

    /// List built-in `"all"` plus every static/dynamic per-user `hc` connection
    /// visible to `principal`.
    ///
    /// Admins see all configured connections; non-admins see `"all"` plus only
    /// connections where `conn.owner.eq_ignore_ascii_case(&principal.display_name())`.
    ///
    /// # Errors
    /// Returns `Internal` if the store lock is poisoned.
    pub fn list_for(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        default_herdr: Option<&kiln_adapter_herdr::HerdrClient>,
    ) -> Result<
        kiln_fleet_core::wire_types::HcConnectionsListResponse,
        super::fault::HcConnectionError,
    > {
        let guard = self.state.lock().map_err(|_| {
            super::fault::HcConnectionError::internal(
                "fleet_hc_connections_lock",
                "hc connections lock poisoned",
            )
        })?;
        let mut by_id: std::collections::BTreeMap<
            String,
            kiln_fleet_core::wire_types::HcConnectionProfileDto,
        > = std::collections::BTreeMap::new();
        for (id, entry) in &self.static_profiles {
            if by_id.len() >= super::defs::MAX_VISIBLE_PROFILES {
                break;
            }
            if super::checks::principal_owns_or_admin(principal, &entry.owner) {
                by_id.insert(id.clone(), entry.to_dto(default_herdr));
            }
        }
        for (id, entry) in &guard.file.entries {
            if by_id.len() >= super::defs::MAX_VISIBLE_PROFILES {
                break;
            }
            if !by_id.contains_key(id)
                && super::checks::principal_owns_or_admin(principal, &entry.owner)
            {
                by_id.insert(id.clone(), entry.to_dto(default_herdr));
            }
        }
        let mut connections = Vec::with_capacity(by_id.len().saturating_add(1));
        connections.push(super::defs::builtin_all_dto(default_herdr));
        connections.extend(by_id.into_values());
        Ok(kiln_fleet_core::wire_types::HcConnectionsListResponse {
            rv: guard.file.rv.max(1),
            active_principal: principal.display_name(),
            connections,
        })
    }

    /// Find the first connection ID owned by `owner` that `principal` is authorized to access.
    ///
    /// # Errors
    /// Returns `Forbidden` (`403`) if a non-admin queries another owner's connections.
    pub fn first_connection_id_for_owner(
        &self,
        owner: &str,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
    ) -> Result<Option<String>, super::fault::HcConnectionError> {
        if owner.eq_ignore_ascii_case(kiln_fleet_core::wire_types::HC_CONNECTION_ALL_ID) {
            return Ok(Some(
                kiln_fleet_core::wire_types::HC_CONNECTION_ALL_ID.to_owned(),
            ));
        }
        if !super::checks::principal_owns_or_admin(principal, owner) {
            return Err(super::fault::HcConnectionError::forbidden(
                "fleet_hc_connection_forbidden",
                format!(
                    "principal `{}` cannot query hc connections owned by `{owner}`",
                    principal.display_name()
                ),
            ));
        }
        let guard = self.state.lock().map_err(|_| {
            super::fault::HcConnectionError::internal(
                "fleet_hc_connections_lock",
                "hc connections lock poisoned",
            )
        })?;
        let mut best: Option<&str> = None;
        for (id, entry) in &self.static_profiles {
            if entry.owner.eq_ignore_ascii_case(owner)
                && best.is_none_or(|current| id.as_str() < current)
            {
                best = Some(id.as_str());
            }
        }
        for (id, entry) in &guard.file.entries {
            if entry.owner.eq_ignore_ascii_case(owner)
                && best.is_none_or(|current| id.as_str() < current)
            {
                best = Some(id.as_str());
            }
        }
        Ok(best.map(ToOwned::to_owned))
    }

    /// Serialize the current dynamic `hc` connections file for Raft snapshots.
    ///
    /// # Errors
    /// Returns a diagnostic if locking or encoding fails.
    pub fn snapshot_bytes(&self) -> Result<Vec<u8>, String> {
        let guard = self
            .state
            .lock()
            .map_err(|_| "hc connections lock is poisoned".to_owned())?;
        serde_json::to_vec(&guard.file)
            .map_err(|err| format!("cannot encode hc connections snapshot: {err}"))
    }

    /// Atomically replace the dynamic `hc` connections file from a verified Raft snapshot.
    ///
    /// # Errors
    /// Returns a diagnostic if decoding, validation, or persistence fails.
    pub fn restore_snapshot_bytes(&self, bytes: &[u8]) -> Result<(), String> {
        let file: super::defs::HcConnectionsFile = serde_json::from_slice(bytes)
            .map_err(|err| format!("hc connections snapshot is malformed: {err}"))?;
        if file.schema != super::defs::HC_CONNECTIONS_SCHEMA {
            return Err(format!(
                "hc connections snapshot schema must be {}",
                super::defs::HC_CONNECTIONS_SCHEMA
            ));
        }
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "hc connections lock is poisoned".to_owned())?;
        let seq = guard.stage_seq.saturating_add(1);
        guard.stage_seq = seq;
        super::disk::persist_file_atomic(&self.file_path, &file, seq)?;
        guard.file = file;
        Ok(())
    }
}
