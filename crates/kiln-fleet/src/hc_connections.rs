//! Per-user `hc` terminal connection profiles alongside the shared `"all"` fleet connection.
//!
//! Pure validation, ID derivation, ownership filtering, and scoped `hc` command
//! construction paired with a thin atomic temp-file + rename JSON store
//! (`<state_dir>/hc-connections.json`, mode `0o600`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use kiln_adapter_herdr::client::{MAX_PANE_CELLS, MAX_READ_LINES, codes, pane_handle};
use kiln_adapter_herdr::hc::{
    HC_LIVE_STATE, decode_hc_pane_list, decode_hc_read, hc_address, hc_get_args, hc_interrupt_args,
    hc_keys_args, hc_ls_args, hc_read_args, hc_send_args, validate_window_keys,
    validate_window_text,
};
use kiln_adapter_herdr::inventory::{
    DEFAULT_MAX_OUTPUT_BYTES, DEFAULT_TIMEOUT_MS, HerdrBackend, HerdrInventory, HerdrMachine,
    detect_backend_from_executable,
};
use kiln_adapter_herdr::{FailureClass, HerdrClient, HerdrFailure, HerdrPane, PaneSize};
use kiln_fleet_core::multi_user::PrincipalIdentity;
use kiln_fleet_core::wire_types::{
    HC_CONNECTION_ALL_ID, HcConnectionId, HcConnectionProfileDto, HcConnectionRegisterRequest,
    HcConnectionRemoveRequest, HcConnectionScope, HcConnectionsListResponse, TenantId,
};
use serde::{Deserialize, Serialize};

use crate::config::{
    FleetConfig, MAX_HC_CONNECTION_LABEL_BYTES, MAX_PATH_BYTES, MAX_USER_HC_CONNECTIONS,
    UserHcConnectionConfig, machine_label, read_bounded, valid_herdr_machine_alias,
};
use crate::exec::Child;
use crate::pane_hub::{PANE_STREAM_MAX_HISTORY, PaneAttachSpec, build_hc_attach_spec};

pub const HC_CONNECTIONS_SCHEMA: &str = "kiln.fleet-hc-connections.v1";
pub const HC_CONNECTIONS_FILENAME: &str = "hc-connections.json";
pub const MAX_HC_CONNECTIONS_FILE_BYTES: u64 = 256 * 1_024;
pub const HERDR_SOCKET_ENV: &str = "HERDR_SOCKET";
const CONNECTIONS_FILE_MODE: u32 = 0o600;
const FALLBACK_HOME: &str = "/";
const FALLBACK_PATH: &str = "/usr/bin:/bin";
const BUILTIN_ALL_LABEL: &str = "All Fleet Hosts";
const SOURCE_BUILTIN: &str = "builtin";
const SOURCE_STATIC: &str = "static";
const SOURCE_DYNAMIC: &str = "dynamic";

const fn default_rv() -> u64 {
    1
}

/// Persisted dynamic per-user `hc` connection entry in `hc-connections.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DynamicHcConnectionEntry {
    pub id: String,
    pub owner: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub herdr_machine: Option<String>,
    pub created_at_ms: u64,
}

/// On-disk dynamic `hc` connections registry (`kiln.fleet-hc-connections.v1`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HcConnectionsFile {
    pub schema: String,
    #[serde(default = "default_rv")]
    pub rv: u64,
    #[serde(default)]
    pub entries: BTreeMap<String, DynamicHcConnectionEntry>,
}

impl Default for HcConnectionsFile {
    fn default() -> Self {
        Self {
            schema: HC_CONNECTIONS_SCHEMA.to_owned(),
            rv: default_rv(),
            entries: BTreeMap::new(),
        }
    }
}

/// Typed failure returned by [`HcConnectionStore`] and connection routing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HcConnectionError {
    Invalid {
        code: &'static str,
        message: String,
    },
    Forbidden {
        code: &'static str,
        message: String,
    },
    NotFound {
        code: &'static str,
        message: String,
    },
    Conflict {
        code: &'static str,
        message: String,
        expected_rv: Option<u64>,
        current_rv: Option<u64>,
    },
    Unavailable {
        code: &'static str,
        message: String,
    },
    Internal {
        code: &'static str,
        message: String,
    },
}

impl HcConnectionError {
    fn invalid(code: &'static str, message: impl Into<String>) -> Self {
        Self::Invalid {
            code,
            message: message.into(),
        }
    }

    fn forbidden(code: &'static str, message: impl Into<String>) -> Self {
        Self::Forbidden {
            code,
            message: message.into(),
        }
    }

    fn not_found(code: &'static str, message: impl Into<String>) -> Self {
        Self::NotFound {
            code,
            message: message.into(),
        }
    }

    fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self::Conflict {
            code,
            message: message.into(),
            expected_rv: None,
            current_rv: None,
        }
    }

    fn cas_conflict(expected_rv: u64, current_rv: u64) -> Self {
        Self::Conflict {
            code: "fleet_cas_conflict",
            message: format!(
                "hc connections resource version conflict: expected rv {expected_rv}, current rv {current_rv}"
            ),
            expected_rv: Some(expected_rv),
            current_rv: Some(current_rv),
        }
    }

    fn unavailable(code: &'static str, message: impl Into<String>) -> Self {
        Self::Unavailable {
            code,
            message: message.into(),
        }
    }

    fn internal(code: &'static str, message: impl Into<String>) -> Self {
        Self::Internal {
            code,
            message: message.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct StaticHcConnection {
    id: String,
    owner: String,
    label: String,
    executable: PathBuf,
    socket_path: Option<String>,
    herdr_machine: Option<String>,
    machine: Option<String>,
    environment: BTreeMap<String, String>,
}

impl StaticHcConnection {
    fn from_config(raw_id: &str, cfg: &UserHcConnectionConfig) -> Result<Self, String> {
        let id = HcConnectionId::parse(raw_id)?;
        if id.is_all() {
            return Err("user_hc_connections cannot use reserved id `all`".to_owned());
        }
        let owner = TenantId::parse(&cfg.owner)?;
        let label = validate_connection_label(&cfg.label)?;
        let socket_path = cfg
            .socket_path
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned());
        Ok(Self {
            id: id.into_inner(),
            owner: owner.into_inner(),
            label,
            executable: cfg.executable.clone(),
            socket_path,
            herdr_machine: cfg.herdr_machine.clone(),
            machine: cfg.machine.clone(),
            environment: cfg.environment.clone(),
        })
    }

    fn effective_backend(&self, default_herdr: Option<&HerdrClient>) -> HerdrBackend {
        if self.socket_path.is_some()
            || detect_backend_from_executable(&self.executable) == HerdrBackend::Hc
            || default_herdr
                .is_some_and(|client| client.inventory().effective_backend() == HerdrBackend::Hc)
        {
            HerdrBackend::Hc
        } else {
            HerdrBackend::Herdr
        }
    }

    fn to_dto(&self, default_herdr: Option<&HerdrClient>) -> HcConnectionProfileDto {
        HcConnectionProfileDto {
            id: self.id.clone(),
            owner: self.owner.clone(),
            label: self.label.clone(),
            scope: HcConnectionScope::User,
            backend: backend_label(self.effective_backend(default_herdr)).to_owned(),
            machine: self.machine.clone(),
            socket_path: self.socket_path.clone(),
            herdr_machine: self.herdr_machine.clone(),
            active: true,
            source: SOURCE_STATIC.to_owned(),
            created_at_ms: 0,
        }
    }
}

impl DynamicHcConnectionEntry {
    fn to_dto(&self, default_herdr: Option<&HerdrClient>) -> HcConnectionProfileDto {
        let backend = default_herdr.map_or(HerdrBackend::Hc, |client| {
            client.inventory().effective_backend()
        });
        HcConnectionProfileDto {
            id: self.id.clone(),
            owner: self.owner.clone(),
            label: self.label.clone(),
            scope: HcConnectionScope::User,
            backend: backend_label(backend).to_owned(),
            machine: self.machine.clone(),
            socket_path: self.socket_path.clone(),
            herdr_machine: self.herdr_machine.clone(),
            active: default_herdr.is_some(),
            source: SOURCE_DYNAMIC.to_owned(),
            created_at_ms: self.created_at_ms,
        }
    }
}

const fn backend_label(backend: HerdrBackend) -> &'static str {
    match backend {
        HerdrBackend::Hc => "hc",
        HerdrBackend::Herdr => "herdr",
    }
}

#[derive(Debug)]
struct HcStoreState {
    file: HcConnectionsFile,
    stage_seq: u64,
}

/// Thread-safe registry of built-in `"all"`, static config, and dynamic per-user
/// `hc` connections persisted atomically to `hc-connections.json`.
#[derive(Debug)]
pub struct HcConnectionStore {
    file_path: PathBuf,
    coordinator_machine: String,
    static_profiles: BTreeMap<String, StaticHcConnection>,
    state: Mutex<HcStoreState>,
}

/// Scoped child execution specification for a per-user `hc` connection.
#[derive(Clone, Debug)]
pub struct ScopedHcExec {
    executable: PathBuf,
    backend: HerdrBackend,
    current_dir: PathBuf,
    environment: BTreeMap<String, String>,
    timeout_ms: u64,
    max_output_bytes: usize,
    base_inventory: Option<HerdrInventory>,
    herdr_machine_override: Option<String>,
    pinned_machine: Option<String>,
    coordinator_machine: String,
}

/// Terminal client routed to either the shared `"all"` [`HerdrClient`] or a
/// per-user scoped `hc` invocation carrying isolated `HERDR_SOCKET` / environment.
#[derive(Clone, Debug)]
pub enum ScopedHcClient {
    Shared(Box<HerdrClient>),
    Scoped(Box<ScopedHcExec>),
}

/// Resolved connection target produced by [`HcConnectionStore::resolve_for`].
#[derive(Clone, Debug)]
pub struct ResolvedHcConnection {
    pub connection_id: String,
    pub owner: String,
    pub scope: HcConnectionScope,
    pub pinned_machine: Option<String>,
    pub client: Option<ScopedHcClient>,
}

#[derive(Debug, Deserialize)]
struct ScopedHcGetDetail {
    #[serde(default)]
    cols: Option<u32>,
    #[serde(default)]
    rows: Option<u32>,
    #[serde(default)]
    state: Option<String>,
}

/// Pure validation of a connection display label.
///
/// # Errors
/// Returns a diagnostic if empty, oversized, or containing control characters.
pub fn validate_connection_label(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_HC_CONNECTION_LABEL_BYTES
        || raw.chars().any(char::is_control)
    {
        return Err(format!(
            "connection label must be non-empty single-line text within {MAX_HC_CONNECTION_LABEL_BYTES} bytes"
        ));
    }
    Ok(trimmed.to_owned())
}

/// Pure validation of an optional clean absolute `HERDR_SOCKET` path.
///
/// # Errors
/// Returns a diagnostic if relative, oversized, or containing `..` or control chars.
pub fn validate_socket_path(raw: Option<&str>) -> Result<Option<String>, String> {
    let Some(value) = raw else {
        return Ok(None);
    };
    let trimmed = value.trim();
    let path = Path::new(trimmed);
    if trimmed.is_empty()
        || trimmed.len() > MAX_PATH_BYTES
        || !path.is_absolute()
        || value.chars().any(char::is_control)
        || path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(
            "socket_path must be a clean absolute path without `..` or control characters"
                .to_owned(),
        );
    }
    Ok(Some(trimmed.to_owned()))
}

/// Pure validation of an optional `hc` machine alias.
///
/// # Errors
/// Returns a diagnostic if the alias is empty, oversized, or contains unsafe characters.
pub fn validate_herdr_machine(raw: Option<&str>) -> Result<Option<String>, String> {
    let Some(value) = raw else {
        return Ok(None);
    };
    let trimmed = value.trim();
    if !valid_herdr_machine_alias(trimmed) {
        return Err(
            "herdr_machine must be an alphanumeric alias matching `[A-Za-z0-9][A-Za-z0-9._-]*` without `..`"
                .to_owned(),
        );
    }
    Ok(Some(trimmed.to_owned()))
}

/// Derive a canonical [`HcConnectionId`] slug from `(owner, label)` when `id` is omitted.
///
/// # Errors
/// Returns a diagnostic if neither `owner` nor `label` yields an ASCII alphanumeric slug.
pub fn derive_connection_id(owner: &str, label: &str) -> Result<HcConnectionId, String> {
    let owner_part = owner.split('@').next().unwrap_or(owner);
    let owner_slug = slugify_segment(owner_part);
    let label_slug = slugify_segment(label);
    let mut combined = match (owner_slug.is_empty(), label_slug.is_empty()) {
        (false, false) => format!("{owner_slug}-{label_slug}"),
        (false, true) => owner_slug,
        (true, false) => label_slug,
        (true, true) => {
            return Err("cannot derive connection id from owner and label".to_owned());
        }
    };
    if combined.len() > HcConnectionId::MAX_BYTES {
        combined.truncate(HcConnectionId::MAX_BYTES);
        while combined.ends_with('-') {
            combined.pop();
        }
    }
    if combined.eq_ignore_ascii_case(HC_CONNECTION_ALL_ID) {
        combined.push_str("-user");
    }
    HcConnectionId::parse(&combined)
}

fn slugify_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_dash = true;
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() {
            out.push(char::from(byte.to_ascii_lowercase()));
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

/// Derive the store file path beside `implementer_database` (`<parent>/hc-connections.json`).
#[must_use]
pub fn connections_path_for(implementer_database: &Path) -> PathBuf {
    match implementer_database.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(HC_CONNECTIONS_FILENAME),
        _ => PathBuf::from(HC_CONNECTIONS_FILENAME),
    }
}

/// Check whether `principal` is authorized to view, route, or mutate a connection
/// owned by `owner`.
#[must_use]
pub fn principal_owns_or_admin(principal: &PrincipalIdentity, owner: &str) -> bool {
    principal.is_admin() || owner.eq_ignore_ascii_case(&principal.display_name())
}

fn builtin_all_dto(default_herdr: Option<&HerdrClient>) -> HcConnectionProfileDto {
    let backend = default_herdr.map_or(HerdrBackend::Hc, |client| {
        client.inventory().effective_backend()
    });
    HcConnectionProfileDto {
        id: HC_CONNECTION_ALL_ID.to_owned(),
        owner: HC_CONNECTION_ALL_ID.to_owned(),
        label: BUILTIN_ALL_LABEL.to_owned(),
        scope: HcConnectionScope::All,
        backend: backend_label(backend).to_owned(),
        machine: None,
        socket_path: None,
        herdr_machine: None,
        active: default_herdr.is_some(),
        source: SOURCE_BUILTIN.to_owned(),
        created_at_ms: 0,
    }
}

impl HcConnectionStore {
    /// Load static `user_hc_connections` from [`FleetConfig`] and optional dynamic
    /// registrations from `<db parent>/hc-connections.json`.
    ///
    /// # Errors
    /// Returns a diagnostic if static entries are invalid or an existing
    /// `hc-connections.json` is unreadable, a symlink, malformed, or invalid.
    pub fn load(config: &FleetConfig) -> Result<Self, String> {
        let file_path = connections_path_for(&config.implementer.database);
        let file = load_file_if_present(&file_path)?;
        let mut static_profiles = BTreeMap::new();
        for (raw_id, entry) in &config.user_hc_connections {
            let static_conn = StaticHcConnection::from_config(raw_id, entry)?;
            static_profiles.insert(static_conn.id.clone(), static_conn);
        }
        Ok(Self {
            file_path,
            coordinator_machine: config.machine.clone(),
            static_profiles,
            state: Mutex::new(HcStoreState { file, stage_seq: 0 }),
        })
    }

    /// Current monotonic resource version of the `hc` connections registry.
    #[must_use]
    pub fn rv(&self) -> u64 {
        self.state.lock().map_or(1, |guard| guard.file.rv.max(1))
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
        principal: &PrincipalIdentity,
        default_herdr: Option<&HerdrClient>,
    ) -> Result<HcConnectionsListResponse, HcConnectionError> {
        let guard = self.state.lock().map_err(|_| {
            HcConnectionError::internal("fleet_hc_connections_lock", "hc connections lock poisoned")
        })?;
        let mut by_id: BTreeMap<String, HcConnectionProfileDto> = BTreeMap::new();
        for (id, entry) in &self.static_profiles {
            if principal_owns_or_admin(principal, &entry.owner) {
                by_id.insert(id.clone(), entry.to_dto(default_herdr));
            }
        }
        for (id, entry) in &guard.file.entries {
            if !by_id.contains_key(id) && principal_owns_or_admin(principal, &entry.owner) {
                by_id.insert(id.clone(), entry.to_dto(default_herdr));
            }
        }
        let mut connections = Vec::with_capacity(by_id.len().saturating_add(1));
        connections.push(builtin_all_dto(default_herdr));
        connections.extend(by_id.into_values());
        Ok(HcConnectionsListResponse {
            rv: guard.file.rv.max(1),
            active_principal: principal.display_name(),
            connections,
        })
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
        req: &HcConnectionRegisterRequest,
        principal: &PrincipalIdentity,
        default_herdr: Option<&HerdrClient>,
        now_ms: u64,
    ) -> Result<(HcConnectionProfileDto, u64), HcConnectionError> {
        let label = validate_connection_label(&req.label)
            .map_err(|msg| HcConnectionError::invalid("fleet_hc_connection_invalid", msg))?;
        let owner = match &req.owner {
            Some(requested) => {
                if !principal_owns_or_admin(principal, requested.as_str()) {
                    return Err(HcConnectionError::forbidden(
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
                    return Err(HcConnectionError::invalid(
                        "fleet_hc_connection_reserved",
                        "connection id `all` is reserved for the shared fleet connection",
                    ));
                }
                explicit.clone()
            }
            None => derive_connection_id(&owner, &label)
                .map_err(|msg| HcConnectionError::invalid("fleet_hc_connection_invalid", msg))?,
        };
        if id.is_all() {
            return Err(HcConnectionError::invalid(
                "fleet_hc_connection_reserved",
                "connection id `all` is reserved for the shared fleet connection",
            ));
        }
        let socket_path = validate_socket_path(req.socket_path.as_deref())
            .map_err(|msg| HcConnectionError::invalid("fleet_hc_connection_invalid", msg))?;
        let herdr_machine = validate_herdr_machine(req.herdr_machine.as_deref())
            .map_err(|msg| HcConnectionError::invalid("fleet_hc_connection_invalid", msg))?;
        let machine = req.machine.as_ref().map(|m| m.as_str().to_owned());

        let mut guard = self.state.lock().map_err(|_| {
            HcConnectionError::internal("fleet_hc_connections_lock", "hc connections lock poisoned")
        })?;
        let current_rv = guard.file.rv.max(1);
        if let Some(expected_rv) = req.expected_rv
            && expected_rv != current_rv
        {
            return Err(HcConnectionError::cas_conflict(expected_rv, current_rv));
        }
        if self.static_profiles.contains_key(id.as_str()) {
            return Err(HcConnectionError::conflict(
                "fleet_hc_connection_static",
                format!("hc connection `{}` is statically configured", id.as_str()),
            ));
        }
        if let Some(existing) = guard.file.entries.get(id.as_str())
            && !principal_owns_or_admin(principal, &existing.owner)
        {
            return Err(HcConnectionError::forbidden(
                "fleet_hc_connection_forbidden",
                format!(
                    "principal `{}` cannot modify hc connection `{}` owned by `{}`",
                    principal.display_name(),
                    id.as_str(),
                    existing.owner
                ),
            ));
        }

        let mut next_file = guard.file.clone();
        let entry = DynamicHcConnectionEntry {
            id: id.as_str().to_owned(),
            owner,
            label,
            machine,
            socket_path,
            herdr_machine,
            created_at_ms: now_ms,
        };
        let dto = entry.to_dto(default_herdr);
        next_file.entries.insert(id.into_inner(), entry);
        let total = self
            .static_profiles
            .len()
            .saturating_add(next_file.entries.len());
        if total > MAX_USER_HC_CONNECTIONS {
            return Err(HcConnectionError::invalid(
                "fleet_hc_connection_limit",
                format!("configured user hc connections cannot exceed {MAX_USER_HC_CONNECTIONS}"),
            ));
        }
        let next_rv = current_rv.saturating_add(1);
        next_file.rv = next_rv;

        let seq = guard.stage_seq.saturating_add(1);
        guard.stage_seq = seq;
        persist_file_atomic(&self.file_path, &next_file, seq)
            .map_err(|msg| HcConnectionError::internal("fleet_hc_connections_persist", msg))?;
        guard.file = next_file;

        Ok((dto, next_rv))
    }

    /// Remove a dynamic per-user `hc` connection and persist atomically.
    ///
    /// # Errors
    /// Refuses removing `"all"` (`400`) or static entries (`409`), enforces ownership or admin
    /// (`403`), enforces optional CAS `expected_rv` (`409`), and returns `404` when absent.
    pub fn remove(
        &self,
        req: &HcConnectionRemoveRequest,
        principal: &PrincipalIdentity,
    ) -> Result<(String, u64), HcConnectionError> {
        if req.id.is_all() {
            return Err(HcConnectionError::invalid(
                "fleet_hc_connection_reserved",
                "cannot remove built-in `all` hc connection",
            ));
        }
        let mut guard = self.state.lock().map_err(|_| {
            HcConnectionError::internal("fleet_hc_connections_lock", "hc connections lock poisoned")
        })?;
        let current_rv = guard.file.rv.max(1);
        if let Some(expected_rv) = req.expected_rv
            && expected_rv != current_rv
        {
            return Err(HcConnectionError::cas_conflict(expected_rv, current_rv));
        }
        if self.static_profiles.contains_key(req.id.as_str()) {
            return Err(HcConnectionError::conflict(
                "fleet_hc_connection_static",
                format!("cannot remove static hc connection `{}`", req.id.as_str()),
            ));
        }
        let Some(existing) = guard.file.entries.get(req.id.as_str()) else {
            return Err(HcConnectionError::not_found(
                "fleet_hc_connection_unknown",
                format!("hc connection `{}` does not exist", req.id.as_str()),
            ));
        };
        if !principal_owns_or_admin(principal, &existing.owner) {
            return Err(HcConnectionError::forbidden(
                "fleet_hc_connection_forbidden",
                format!(
                    "principal `{}` cannot remove hc connection `{}` owned by `{}`",
                    principal.display_name(),
                    req.id.as_str(),
                    existing.owner
                ),
            ));
        }

        let mut next_file = guard.file.clone();
        next_file.entries.remove(req.id.as_str());
        let next_rv = current_rv.saturating_add(1);
        next_file.rv = next_rv;

        let seq = guard.stage_seq.saturating_add(1);
        guard.stage_seq = seq;
        persist_file_atomic(&self.file_path, &next_file, seq)
            .map_err(|msg| HcConnectionError::internal("fleet_hc_connections_persist", msg))?;
        guard.file = next_file;

        Ok((req.id.as_str().to_owned(), next_rv))
    }

    /// Find the first connection ID owned by `owner` that `principal` is authorized to access.
    ///
    /// # Errors
    /// Returns `Forbidden` (`403`) if a non-admin queries another owner's connections.
    pub fn first_connection_id_for_owner(
        &self,
        owner: &str,
        principal: &PrincipalIdentity,
    ) -> Result<Option<String>, HcConnectionError> {
        if owner.eq_ignore_ascii_case(HC_CONNECTION_ALL_ID) {
            return Ok(Some(HC_CONNECTION_ALL_ID.to_owned()));
        }
        if !principal_owns_or_admin(principal, owner) {
            return Err(HcConnectionError::forbidden(
                "fleet_hc_connection_forbidden",
                format!(
                    "principal `{}` cannot query hc connections owned by `{owner}`",
                    principal.display_name()
                ),
            ));
        }
        let guard = self.state.lock().map_err(|_| {
            HcConnectionError::internal("fleet_hc_connections_lock", "hc connections lock poisoned")
        })?;
        let mut ids = BTreeSet::new();
        for (id, entry) in &self.static_profiles {
            if entry.owner.eq_ignore_ascii_case(owner) {
                ids.insert(id.clone());
            }
        }
        for (id, entry) in &guard.file.entries {
            if entry.owner.eq_ignore_ascii_case(owner) {
                ids.insert(id.clone());
            }
        }
        Ok(ids.into_iter().next())
    }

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
        principal: &PrincipalIdentity,
        default_herdr: Option<HerdrClient>,
    ) -> Result<ResolvedHcConnection, HcConnectionError> {
        let parsed_id = match connection_id_opt {
            None => HcConnectionId::all(),
            Some(raw) => HcConnectionId::parse(raw)
                .map_err(|msg| HcConnectionError::invalid("fleet_query", msg))?,
        };
        if parsed_id.is_all() {
            return Ok(ResolvedHcConnection {
                connection_id: HC_CONNECTION_ALL_ID.to_owned(),
                owner: HC_CONNECTION_ALL_ID.to_owned(),
                scope: HcConnectionScope::All,
                pinned_machine: None,
                client: default_herdr.map(|c| ScopedHcClient::Shared(Box::new(c))),
            });
        }

        if let Some(static_conn) = self.static_profiles.get(parsed_id.as_str()) {
            if !principal_owns_or_admin(principal, &static_conn.owner) {
                return Err(HcConnectionError::forbidden(
                    "fleet_hc_connection_forbidden",
                    format!(
                        "principal `{}` is not permitted to access hc connection `{}`",
                        principal.display_name(),
                        static_conn.id
                    ),
                ));
            }
            let backend = static_conn.effective_backend(default_herdr.as_ref());
            let exec = build_scoped_exec(
                static_conn.executable.clone(),
                backend,
                static_conn.socket_path.as_deref(),
                static_conn.herdr_machine.as_deref(),
                static_conn.machine.as_deref(),
                &static_conn.environment,
                default_herdr.as_ref(),
                &self.coordinator_machine,
            );
            return Ok(ResolvedHcConnection {
                connection_id: static_conn.id.clone(),
                owner: static_conn.owner.clone(),
                scope: HcConnectionScope::User,
                pinned_machine: static_conn.machine.clone(),
                client: Some(ScopedHcClient::Scoped(Box::new(exec))),
            });
        }

        let dynamic = {
            let guard = self.state.lock().map_err(|_| {
                HcConnectionError::internal(
                    "fleet_hc_connections_lock",
                    "hc connections lock poisoned",
                )
            })?;
            guard.file.entries.get(parsed_id.as_str()).cloned()
        };
        let Some(entry) = dynamic else {
            return Err(HcConnectionError::not_found(
                "fleet_hc_connection_unknown",
                format!("hc connection `{}` does not exist", parsed_id.as_str()),
            ));
        };
        if !principal_owns_or_admin(principal, &entry.owner) {
            return Err(HcConnectionError::forbidden(
                "fleet_hc_connection_forbidden",
                format!(
                    "principal `{}` is not permitted to access hc connection `{}`",
                    principal.display_name(),
                    entry.id
                ),
            ));
        }
        let client = default_herdr.as_ref().map(|herdr| {
            let exec = build_scoped_exec(
                herdr.inventory().executable.clone(),
                herdr.inventory().effective_backend(),
                entry.socket_path.as_deref(),
                entry.herdr_machine.as_deref(),
                entry.machine.as_deref(),
                &BTreeMap::new(),
                Some(herdr),
                &self.coordinator_machine,
            );
            ScopedHcClient::Scoped(Box::new(exec))
        });
        Ok(ResolvedHcConnection {
            connection_id: entry.id,
            owner: entry.owner,
            scope: HcConnectionScope::User,
            pinned_machine: entry.machine,
            client,
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn build_scoped_exec(
    executable: PathBuf,
    backend: HerdrBackend,
    socket_path: Option<&str>,
    herdr_machine_override: Option<&str>,
    pinned_machine: Option<&str>,
    extra_env: &BTreeMap<String, String>,
    default_herdr: Option<&HerdrClient>,
    coordinator_machine: &str,
) -> ScopedHcExec {
    let mut environment = BTreeMap::new();
    let (current_dir, timeout_ms, max_output_bytes, base_inventory) = match default_herdr {
        Some(client) => {
            let inv = client.inventory();
            for (k, v) in inv.environment.entries() {
                environment.insert(k.to_owned(), v.to_owned());
            }
            (
                PathBuf::from(&inv.environment.home),
                inv.timeout_ms,
                inv.max_output_bytes,
                Some(inv.clone()),
            )
        }
        None => {
            environment.insert("HOME".to_owned(), FALLBACK_HOME.to_owned());
            environment.insert("PATH".to_owned(), FALLBACK_PATH.to_owned());
            (
                PathBuf::from(FALLBACK_HOME),
                DEFAULT_TIMEOUT_MS,
                DEFAULT_MAX_OUTPUT_BYTES,
                None,
            )
        }
    };
    for (k, v) in extra_env {
        environment.insert(k.clone(), v.clone());
    }
    if let Some(socket) = socket_path {
        environment.insert(HERDR_SOCKET_ENV.to_owned(), socket.to_owned());
    }
    ScopedHcExec {
        executable,
        backend,
        current_dir,
        environment,
        timeout_ms,
        max_output_bytes,
        base_inventory,
        herdr_machine_override: herdr_machine_override.map(ToOwned::to_owned),
        pinned_machine: pinned_machine.map(ToOwned::to_owned),
        coordinator_machine: coordinator_machine.to_owned(),
    }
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
        configured_machines: &BTreeSet<&str>,
    ) -> Result<ScopedHcClient, HcConnectionError> {
        if !machine_label(host) || !configured_machines.contains(host) {
            return Err(HcConnectionError::not_found(
                "fleet_herdr_host_unknown",
                "host is not configured for Herdr windows",
            ));
        }
        if let Some(ref pinned) = self.pinned_machine
            && pinned != host
        {
            return Err(HcConnectionError::not_found(
                "fleet_herdr_host_unknown",
                format!(
                    "hc connection `{}` is pinned to host `{pinned}`, not `{host}`",
                    self.connection_id
                ),
            ));
        }
        let Some(client) = &self.client else {
            return Err(HcConnectionError::unavailable(
                "fleet_herdr_unavailable",
                "no Herdr inventory is attached",
            ));
        };
        match client {
            ScopedHcClient::Shared(herdr) => {
                let Some(machine) = herdr.inventory().machine(host) else {
                    return Err(HcConnectionError::not_found(
                        "fleet_herdr_host_unknown",
                        "host is not configured for Herdr windows",
                    ));
                };
                if host != coordinator && machine.herdr_machine.is_none() {
                    return Err(HcConnectionError::unavailable(
                        "fleet_herdr_unavailable",
                        "no Herdr route is configured for this host",
                    ));
                }
            }
            ScopedHcClient::Scoped(scoped) => {
                if !scoped.has_route_for(host) {
                    return Err(HcConnectionError::unavailable(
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
        configured_machines: &BTreeSet<&str>,
    ) -> Result<Vec<String>, HcConnectionError> {
        if let Some(single) = machine_filter {
            if !configured_machines.contains(single) {
                return Err(HcConnectionError::not_found(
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

    /// Build the [`PaneAttachSpec`] for live `hc attach --observe` streaming.
    ///
    /// # Errors
    /// Returns a diagnostic suitable for an SSE `fallback` event.
    pub fn build_attach_spec(
        &self,
        host: &str,
        pane_id: &str,
        history: u32,
        coordinator: &str,
        configured_machines: &BTreeSet<&str>,
    ) -> Result<PaneAttachSpec, String> {
        let client = self
            .client_for_host(host, coordinator, configured_machines)
            .map_err(|err| match err {
                HcConnectionError::Invalid { message, .. }
                | HcConnectionError::Forbidden { message, .. }
                | HcConnectionError::NotFound { message, .. }
                | HcConnectionError::Conflict { message, .. }
                | HcConnectionError::Unavailable { message, .. }
                | HcConnectionError::Internal { message, .. } => message,
            })?;
        match client {
            ScopedHcClient::Shared(herdr) => {
                build_hc_attach_spec(herdr.inventory(), host, pane_id, history)
            }
            ScopedHcClient::Scoped(scoped) => scoped.build_attach_spec(host, pane_id, history),
        }
    }
}

impl ScopedHcExec {
    fn has_route_for(&self, host: &str) -> bool {
        if let Some(ref pinned) = self.pinned_machine {
            return pinned == host;
        }
        if self.herdr_machine_override.is_some() {
            return true;
        }
        if let Some(ref inv) = self.base_inventory {
            inv.machine(host)
                .is_some_and(|m| host == self.coordinator_machine || m.herdr_machine.is_some())
        } else {
            host == self.coordinator_machine
        }
    }

    fn target_hosts(&self, configured_machines: &BTreeSet<&str>) -> Vec<String> {
        if let Some(ref pinned) = self.pinned_machine {
            return vec![pinned.clone()];
        }
        if let Some(ref inv) = self.base_inventory {
            return inv
                .machines
                .iter()
                .filter(|m| {
                    m.label == self.coordinator_machine
                        || m.herdr_machine.is_some()
                        || self.herdr_machine_override.is_some()
                })
                .map(|m| m.label.clone())
                .collect();
        }
        if configured_machines.contains(self.coordinator_machine.as_str()) {
            vec![self.coordinator_machine.clone()]
        } else {
            configured_machines
                .iter()
                .map(|m| (*m).to_owned())
                .collect()
        }
    }

    fn effective_machine(&self, host: &str) -> Result<HerdrMachine, HerdrFailure> {
        if let Some(ref pinned) = self.pinned_machine
            && pinned != host
        {
            return Err(HerdrFailure {
                class: FailureClass::Rejected,
                code: None,
                detail: format!("connection is pinned to machine `{pinned}`"),
            });
        }
        let mut machine = if let Some(ref inv) = self.base_inventory
            && let Some(found) = inv.machine(host)
        {
            found.clone()
        } else {
            HerdrMachine {
                label: host.to_owned(),
                herdr_machine: None,
                ssh_target: None,
                worktree_root: self.current_dir.to_string_lossy().into_owned(),
                repositories: BTreeMap::new(),
                agents: Vec::new(),
            }
        };
        if let Some(ref alias) = self.herdr_machine_override {
            machine.herdr_machine = Some(alias.clone());
        }
        Ok(machine)
    }

    fn run_hc(&self, args: &[String], mutation: bool) -> Result<Vec<u8>, HerdrFailure> {
        let mut child = Child::new(
            &self.executable,
            &self.current_dir,
            self.timeout_ms,
            self.max_output_bytes,
        )
        .args(args);
        for (k, v) in &self.environment {
            child = child.env(k, v);
        }
        let finished = child.run().map_err(|detail| HerdrFailure {
            class: if mutation {
                FailureClass::Unknown
            } else {
                FailureClass::Unavailable
            },
            code: None,
            detail,
        })?;
        if !finished.succeeded() {
            let detail = crate::exec::detail(&finished.stderr);
            let detail = if detail.is_empty() {
                format!(
                    "hc exited with {}",
                    finished
                        .exit_code
                        .map_or_else(|| "a signal".to_owned(), |c| c.to_string())
                )
            } else {
                detail
            };
            return Err(HerdrFailure {
                class: FailureClass::Rejected,
                code: None,
                detail,
            });
        }
        Ok(finished.stdout)
    }

    fn build_attach_spec(
        &self,
        host: &str,
        pane_id: &str,
        history: u32,
    ) -> Result<PaneAttachSpec, String> {
        if self.backend != HerdrBackend::Hc {
            return Err("live PTY streaming requires the Herdr Core (hc) backend".to_owned());
        }
        let machine = self
            .effective_machine(host)
            .map_err(|failure| failure.detail)?;
        let addr = hc_address(&machine, pane_id);
        let bounded_history = history.min(PANE_STREAM_MAX_HISTORY);
        Ok(PaneAttachSpec {
            executable: self.executable.clone(),
            args: vec![
                "attach".to_owned(),
                "--observe".to_owned(),
                "--history".to_owned(),
                bounded_history.to_string(),
                addr,
            ],
            env: self
                .environment
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        })
    }

    fn list_panes(&self, host: &str) -> Result<Vec<HerdrPane>, HerdrFailure> {
        if self.backend != HerdrBackend::Hc {
            return Err(HerdrFailure {
                class: FailureClass::Rejected,
                code: None,
                detail: "per-user hc connections require the hc backend".to_owned(),
            });
        }
        let machine = self.effective_machine(host)?;
        let stdout = self.run_hc(&hc_ls_args(), false)?;
        decode_hc_pane_list(&stdout, &machine)
    }

    fn observed_pane(
        &self,
        host: &str,
        pane_id: &str,
    ) -> Result<(HerdrMachine, HerdrPane), HerdrFailure> {
        if !pane_handle(pane_id) {
            return Err(HerdrFailure {
                class: FailureClass::Rejected,
                code: None,
                detail: "pane id is invalid".to_owned(),
            });
        }
        let machine = self.effective_machine(host)?;
        let pane = self
            .list_panes(host)?
            .into_iter()
            .find(|pane| pane.pane_id == pane_id)
            .ok_or_else(|| HerdrFailure {
                class: FailureClass::Rejected,
                code: Some(codes::PANE_NOT_FOUND.to_owned()),
                detail: "pane is not in this host's current inventory".to_owned(),
            })?;
        Ok((machine, pane))
    }

    fn read_observed_pane(
        &self,
        host: &str,
        pane_id: &str,
        lines: u32,
    ) -> Result<(HerdrPane, String), HerdrFailure> {
        if !(1..=MAX_READ_LINES).contains(&lines) {
            return Err(HerdrFailure {
                class: FailureClass::Rejected,
                code: None,
                detail: "pane line bound is invalid".to_owned(),
            });
        }
        let (machine, pane) = self.observed_pane(host, pane_id)?;
        let stdout = self.run_hc(&hc_read_args(&machine, &pane.pane_id, lines), false)?;
        let text = decode_hc_read(&stdout)?;
        Ok((pane, text))
    }

    fn read_observed_pane_ansi(
        &self,
        host: &str,
        pane_id: &str,
        lines: u32,
    ) -> Result<(HerdrPane, Option<PaneSize>, String), HerdrFailure> {
        if !(1..=MAX_READ_LINES).contains(&lines) {
            return Err(HerdrFailure {
                class: FailureClass::Rejected,
                code: None,
                detail: "pane line bound is invalid".to_owned(),
            });
        }
        let (machine, pane) = self.observed_pane(host, pane_id)?;
        let size = match self.run_hc(&hc_get_args(&machine, &pane.pane_id), false) {
            Ok(get_stdout) => {
                if let Ok(detail) = serde_json::from_slice::<ScopedHcGetDetail>(&get_stdout) {
                    if detail
                        .state
                        .as_deref()
                        .is_some_and(|state| state != HC_LIVE_STATE)
                    {
                        return Err(HerdrFailure {
                            class: FailureClass::Rejected,
                            code: Some(codes::PANE_NOT_FOUND.to_owned()),
                            detail: "hc terminal is no longer live".to_owned(),
                        });
                    }
                    match (detail.cols, detail.rows) {
                        (Some(cols), Some(rows))
                            if cols >= 1
                                && rows >= 1
                                && cols <= u32::from(MAX_PANE_CELLS)
                                && rows <= u32::from(MAX_PANE_CELLS) =>
                        {
                            Some(PaneSize {
                                columns: u16::try_from(cols).unwrap_or(MAX_PANE_CELLS),
                                rows: u16::try_from(rows).unwrap_or(MAX_PANE_CELLS),
                            })
                        }
                        _ => None,
                    }
                } else {
                    None
                }
            }
            Err(_) => None,
        };
        let stdout = self.run_hc(&hc_read_args(&machine, &pane.pane_id, lines), false)?;
        let text = decode_hc_read(&stdout)?;
        Ok((pane, size, text))
    }

    fn send_window_text(&self, host: &str, pane_id: &str, text: &str) -> Result<(), HerdrFailure> {
        validate_window_text(text)?;
        let (machine, pane) = self.observed_pane(host, pane_id)?;
        let _stdout = self.run_hc(&hc_send_args(&machine, &pane.pane_id, text), true)?;
        Ok(())
    }

    fn send_window_keys(
        &self,
        host: &str,
        pane_id: &str,
        keys: &[String],
    ) -> Result<(), HerdrFailure> {
        validate_window_keys(keys)?;
        let (machine, pane) = self.observed_pane(host, pane_id)?;
        let _stdout = self.run_hc(&hc_keys_args(&machine, &pane.pane_id, keys), true)?;
        Ok(())
    }

    fn interrupt_window(&self, host: &str, pane_id: &str) -> Result<(), HerdrFailure> {
        let (machine, pane) = self.observed_pane(host, pane_id)?;
        let _stdout = self.run_hc(&hc_interrupt_args(&machine, &pane.pane_id), true)?;
        Ok(())
    }
}

impl ScopedHcClient {
    /// List live panes on `host`.
    ///
    /// # Errors
    /// Propagates [`HerdrFailure`].
    pub fn list_panes(&self, host: &str) -> Result<Vec<HerdrPane>, HerdrFailure> {
        match self {
            Self::Shared(client) => client.list_panes(host),
            Self::Scoped(exec) => exec.list_panes(host),
        }
    }

    /// Re-observe `host` and read plain-text pane transcript for `pane_id`.
    ///
    /// # Errors
    /// Propagates [`HerdrFailure`].
    pub fn read_observed_pane(
        &self,
        host: &str,
        pane_id: &str,
        lines: u32,
    ) -> Result<(HerdrPane, String), HerdrFailure> {
        match self {
            Self::Shared(client) => client.read_observed_pane(host, pane_id, lines),
            Self::Scoped(exec) => exec.read_observed_pane(host, pane_id, lines),
        }
    }

    /// Re-observe `host` and read ANSI-rendered pane snapshot for `pane_id`.
    ///
    /// # Errors
    /// Propagates [`HerdrFailure`].
    pub fn read_observed_pane_ansi(
        &self,
        host: &str,
        pane_id: &str,
        lines: u32,
    ) -> Result<(HerdrPane, Option<PaneSize>, String), HerdrFailure> {
        match self {
            Self::Shared(client) => client.read_observed_pane_ansi(host, pane_id, lines),
            Self::Scoped(exec) => exec.read_observed_pane_ansi(host, pane_id, lines),
        }
    }

    /// Send text to an observed pane on `host`.
    ///
    /// # Errors
    /// Propagates [`HerdrFailure`].
    pub fn send_window_text(
        &self,
        host: &str,
        pane_id: &str,
        text: &str,
    ) -> Result<(), HerdrFailure> {
        match self {
            Self::Shared(client) => client.send_window_text(host, pane_id, text),
            Self::Scoped(exec) => exec.send_window_text(host, pane_id, text),
        }
    }

    /// Send key tokens to an observed pane on `host`.
    ///
    /// # Errors
    /// Propagates [`HerdrFailure`].
    pub fn send_window_keys(
        &self,
        host: &str,
        pane_id: &str,
        keys: &[String],
    ) -> Result<(), HerdrFailure> {
        match self {
            Self::Shared(client) => client.send_window_keys(host, pane_id, keys),
            Self::Scoped(exec) => exec.send_window_keys(host, pane_id, keys),
        }
    }

    /// Interrupt an observed pane on `host`.
    ///
    /// # Errors
    /// Propagates [`HerdrFailure`].
    pub fn interrupt_window(&self, host: &str, pane_id: &str) -> Result<(), HerdrFailure> {
        match self {
            Self::Shared(client) => client.interrupt_window(host, pane_id),
            Self::Scoped(exec) => exec.interrupt_window(host, pane_id),
        }
    }
}

fn load_file_if_present(path: &Path) -> Result<HcConnectionsFile, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "hc connections path {} must not be a symlink",
                    path.display()
                ));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(HcConnectionsFile::default());
        }
        Err(err) => {
            return Err(format!(
                "cannot inspect hc connections file {}: {err}",
                path.display()
            ));
        }
    }

    let bytes = read_bounded(path, MAX_HC_CONNECTIONS_FILE_BYTES)?;
    let file: HcConnectionsFile = serde_json::from_slice(&bytes)
        .map_err(|err| format!("hc connections file {} is malformed: {err}", path.display()))?;
    if file.schema != HC_CONNECTIONS_SCHEMA {
        return Err(format!(
            "hc connections file schema must be {HC_CONNECTIONS_SCHEMA}"
        ));
    }
    if file.entries.len() > MAX_USER_HC_CONNECTIONS {
        return Err(format!(
            "hc connections file exceeds {MAX_USER_HC_CONNECTIONS} entries"
        ));
    }
    for (key, entry) in &file.entries {
        let canonical = HcConnectionId::parse(key)?;
        if canonical.is_all() || canonical.as_str() != key || entry.id != *key {
            return Err(format!(
                "hc connections file entry `{key}` is invalid or reserved"
            ));
        }
        validate_connection_label(&entry.label)?;
        if entry.owner.is_empty() || entry.owner.chars().any(char::is_control) {
            return Err(format!(
                "hc connections file entry `{key}` has invalid owner"
            ));
        }
        validate_socket_path(entry.socket_path.as_deref())?;
        validate_herdr_machine(entry.herdr_machine.as_deref())?;
        if let Some(ref machine) = entry.machine
            && !machine_label(machine)
        {
            return Err(format!(
                "hc connections file entry `{key}` has invalid machine `{machine}`"
            ));
        }
    }
    Ok(file)
}

fn persist_file_atomic(path: &Path, file_data: &HcConnectionsFile, seq: u64) -> Result<(), String> {
    let encoded = serde_json::to_vec_pretty(file_data)
        .map_err(|err| format!("failed to serialize hc connections: {err}"))?;
    if u64::try_from(encoded.len()).unwrap_or(u64::MAX) > MAX_HC_CONNECTIONS_FILE_BYTES {
        return Err(format!(
            "hc connections file exceeds {MAX_HC_CONNECTIONS_FILE_BYTES} bytes"
        ));
    }

    let parent = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    fs::create_dir_all(parent).map_err(|err| {
        format!(
            "cannot create hc connections parent {}: {err}",
            parent.display()
        )
    })?;

    let leaf = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            format!(
                "hc connections path {} has invalid file name",
                path.display()
            )
        })?;
    let temp_path = parent.join(format!(".{leaf}.tmp.{}.{seq}", std::process::id()));

    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp_path)
        .map_err(|err| {
            format!(
                "cannot create hc connections temp file {}: {err}",
                temp_path.display()
            )
        })?;

    let write_res = (|| -> Result<(), String> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let perms = fs::Permissions::from_mode(CONNECTIONS_FILE_MODE);
            file.set_permissions(perms)
                .map_err(|err| format!("cannot chmod hc connections temp file: {err}"))?;
        }
        file.write_all(&encoded)
            .map_err(|err| format!("cannot write hc connections temp file: {err}"))?;
        file.sync_all()
            .map_err(|err| format!("cannot sync hc connections temp file: {err}"))?;
        Ok(())
    })();

    drop(file);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&temp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&temp_path, path) {
        let _ = fs::remove_file(&temp_path);
        return Err(format!("cannot rename hc connections temp file: {err}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use kiln_fleet_core::tokens::TokenRole;
    use kiln_fleet_core::wire_types::MachineLabel;
    use serde_json::json;

    use super::*;

    fn principal(name: &str, role: TokenRole) -> PrincipalIdentity {
        PrincipalIdentity {
            machine: "britton-desktop".to_owned(),
            user_login: Some(name.to_owned()),
            token_id: Some(format!("tok-{name}")),
            role,
            allowed_repos: vec!["*".to_owned()],
        }
    }

    fn sample_config(dir: &Path, user_conns: serde_json::Value) -> FleetConfig {
        let doc = json!({
            "schema": "kiln.fleet.v1",
            "machine": "britton-desktop",
            "listen": ["127.0.0.1:8095"],
            "peers": { "aspen3.tail.ts.net": "aspen3" },
            "operators": ["britton-desktop"],
            "tailscale": "/usr/bin/tailscale",
            "implementer": {
                "database": dir.join("impl.db"),
                "enrollment": dir.join("enrollment.json"),
            },
            "inventory": dir.join("inventory.json"),
            "dispatch": { "enabled": false, "kinds": [] },
            "user_hc_connections": user_conns,
        });
        let bytes = serde_json::to_vec(&doc).unwrap_or_else(|err| unreachable!("{err}"));
        FleetConfig::from_json(&bytes).unwrap_or_else(|err| unreachable!("{err}"))
    }

    #[test]
    fn derive_id_and_validators_enforce_hygiene() {
        assert_eq!(
            derive_connection_id("alice@onix.dev", "Alice Local HC")
                .map(HcConnectionId::into_inner),
            Ok("alice-alice-local-hc".to_owned())
        );
        assert_eq!(
            derive_connection_id("all", "").map(HcConnectionId::into_inner),
            Ok("all-user".to_owned())
        );
        assert!(derive_connection_id("!!!", "   ").is_err());

        assert_eq!(
            validate_socket_path(Some("/run/user/1001/herdr-core/daemon.sock")),
            Ok(Some("/run/user/1001/herdr-core/daemon.sock".to_owned()))
        );
        for bad in [
            "",
            "relative.sock",
            "/run/../etc/passwd",
            "/run/user/1001/\nbad.sock",
        ] {
            assert!(validate_socket_path(Some(bad)).is_err(), "{bad:?}");
        }

        assert_eq!(
            validate_herdr_machine(Some("alice-host_01.local")),
            Ok(Some("alice-host_01.local".to_owned()))
        );
        for bad in ["", "-bad", "bad..alias", "a/b", "bad alias"] {
            assert!(validate_herdr_machine(Some(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn store_enforces_visibility_ownership_cas_and_atomic_persistence() {
        let dir = tempfile::tempdir().unwrap_or_else(|err| unreachable!("{err}"));
        let cfg = sample_config(
            dir.path(),
            json!({
                "bob-static": {
                    "owner": "bob@onix.dev",
                    "label": "Bob Static",
                    "executable": "/usr/bin/hc",
                    "socket_path": "/run/user/1002/herdr-core/daemon.sock",
                    "machine": "aspen3"
                }
            }),
        );
        let store = HcConnectionStore::load(&cfg).unwrap_or_else(|err| unreachable!("{err}"));
        let alice = principal("alice@onix.dev", TokenRole::RepoWriter);
        let bob = principal("bob@onix.dev", TokenRole::RepoWriter);
        let admin = principal("admin@onix.dev", TokenRole::Admin);

        // Alice sees only "all" initially; Bob sees "all" + "bob-static"; Admin sees both.
        let alice_list = store
            .list_for(&alice, None)
            .unwrap_or_else(|err| unreachable!("{err:?}"));
        assert_eq!(alice_list.connections.len(), 1);
        assert_eq!(
            alice_list.connections.first().map(|c| c.id.as_str()),
            Some("all")
        );
        let bob_list = store
            .list_for(&bob, None)
            .unwrap_or_else(|err| unreachable!("{err:?}"));
        assert_eq!(bob_list.connections.len(), 2);

        // Alice cannot register a connection for Bob (403) or using reserved "all" (400).
        let hijack = HcConnectionRegisterRequest {
            id: Some(HcConnectionId::parse("bob-hijack").unwrap_or_else(|e| unreachable!("{e}"))),
            label: "Hijack".to_owned(),
            owner: Some(TenantId::parse("bob@onix.dev").unwrap_or_else(|e| unreachable!("{e}"))),
            machine: None,
            socket_path: None,
            herdr_machine: None,
            expected_rv: None,
        };
        assert!(matches!(
            store.register(&hijack, &alice, None, 100),
            Err(HcConnectionError::Forbidden {
                code: "fleet_hc_connection_forbidden",
                ..
            })
        ));
        let reserved = HcConnectionRegisterRequest {
            id: Some(HcConnectionId::all()),
            label: "All Override".to_owned(),
            owner: None,
            machine: None,
            socket_path: None,
            herdr_machine: None,
            expected_rv: None,
        };
        assert!(matches!(
            store.register(&reserved, &alice, None, 100),
            Err(HcConnectionError::Invalid {
                code: "fleet_hc_connection_reserved",
                ..
            })
        ));

        // Alice registers her own dynamic connection with CAS check.
        let bad_cas = HcConnectionRegisterRequest {
            id: Some(HcConnectionId::parse("alice-local").unwrap_or_else(|e| unreachable!("{e}"))),
            label: "Alice Local".to_owned(),
            owner: None,
            machine: Some(MachineLabel::parse("aspen3").unwrap_or_else(|e| unreachable!("{e}"))),
            socket_path: Some("/run/user/1001/herdr-core/daemon.sock".to_owned()),
            herdr_machine: Some("alice-box".to_owned()),
            expected_rv: Some(99),
        };
        assert!(matches!(
            store.register(&bad_cas, &alice, None, 100),
            Err(HcConnectionError::Conflict {
                code: "fleet_cas_conflict",
                ..
            })
        ));

        let mut ok_req = bad_cas;
        ok_req.expected_rv = Some(alice_list.rv);
        let (created, new_rv) = store
            .register(&ok_req, &alice, None, 200)
            .unwrap_or_else(|err| unreachable!("{err:?}"));
        assert_eq!(created.id, "alice-local");
        assert_eq!(created.owner, "alice@onix.dev");
        assert_eq!(created.source, "dynamic");
        assert_eq!(new_rv, alice_list.rv + 1);

        // Persistence file exists with 0600 permissions and reloads cleanly.
        let path = connections_path_for(&cfg.implementer.database);
        assert!(path.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path)
                .unwrap_or_else(|e| unreachable!("{e}"))
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
        let reloaded = HcConnectionStore::load(&cfg).unwrap_or_else(|err| unreachable!("{err}"));
        let admin_list = reloaded
            .list_for(&admin, None)
            .unwrap_or_else(|err| unreachable!("{err:?}"));
        assert_eq!(admin_list.connections.len(), 3);

        // Bob cannot resolve or remove Alice's private connection (403).
        assert!(matches!(
            reloaded.resolve_for(Some("alice-local"), &bob, None),
            Err(HcConnectionError::Forbidden {
                code: "fleet_hc_connection_forbidden",
                ..
            })
        ));
        let rm_alice = HcConnectionRemoveRequest {
            id: HcConnectionId::parse("alice-local").unwrap_or_else(|e| unreachable!("{e}")),
            expected_rv: None,
        };
        assert!(matches!(
            reloaded.remove(&rm_alice, &bob),
            Err(HcConnectionError::Forbidden {
                code: "fleet_hc_connection_forbidden",
                ..
            })
        ));

        // Cannot remove "all" (400) or static "bob-static" (409).
        assert!(matches!(
            reloaded.remove(
                &HcConnectionRemoveRequest {
                    id: HcConnectionId::all(),
                    expected_rv: None,
                },
                &admin,
            ),
            Err(HcConnectionError::Invalid {
                code: "fleet_hc_connection_reserved",
                ..
            })
        ));
        assert!(matches!(
            reloaded.remove(
                &HcConnectionRemoveRequest {
                    id: HcConnectionId::parse("bob-static").unwrap_or_else(|e| unreachable!("{e}")),
                    expected_rv: None,
                },
                &admin,
            ),
            Err(HcConnectionError::Conflict {
                code: "fleet_hc_connection_static",
                ..
            })
        ));

        // Alice removes her own connection with matching CAS rv.
        let (removed_id, after_rm_rv) = reloaded
            .remove(
                &HcConnectionRemoveRequest {
                    id: HcConnectionId::parse("alice-local")
                        .unwrap_or_else(|e| unreachable!("{e}")),
                    expected_rv: Some(new_rv),
                },
                &alice,
            )
            .unwrap_or_else(|err| unreachable!("{err:?}"));
        assert_eq!(removed_id, "alice-local");
        assert_eq!(after_rm_rv, new_rv + 1);
    }
}
