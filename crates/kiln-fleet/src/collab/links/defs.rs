//! Constants, persisted JSON records, and static profile representation for
//! per-user `hc` terminal connections.

pub const HC_CONNECTIONS_SCHEMA: &str = "kiln.fleet-hc-connections.v1";
pub const HC_CONNECTIONS_FILENAME: &str = "hc-connections.json";
pub const MAX_HC_CONNECTIONS_FILE_BYTES: u64 = 256 * 1_024;
pub const HERDR_SOCKET_ENV: &str = "HERDR_SOCKET";
pub(super) const CONNECTIONS_FILE_MODE: u32 = 0o600;
pub(super) const FALLBACK_HOME: &str = "/";
pub(super) const FALLBACK_PATH: &str = "/usr/bin:/bin";
pub(super) const BUILTIN_ALL_LABEL: &str = "All Fleet Hosts";
pub(super) const SOURCE_BUILTIN: &str = "builtin";
pub(super) const SOURCE_STATIC: &str = "static";
pub(super) const SOURCE_DYNAMIC: &str = "dynamic";
pub(super) const MAX_SCOPED_ENV_VARS: usize = 256;
pub(super) const MAX_VISIBLE_PROFILES: usize = crate::config::MAX_USER_HC_CONNECTIONS * 2;

const fn default_rv() -> u64 {
    1
}

/// Persisted dynamic per-user `hc` connection entry in `hc-connections.json`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DynamicHcConnectionEntry {
    pub id: String,
    pub owner: String,
    pub label: String,
    #[serde(
        default = "crate::runtime::default_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub machine: Option<String>,
    #[serde(
        default = "crate::runtime::default_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub socket_path: Option<String>,
    #[serde(
        default = "crate::runtime::default_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub herdr_machine: Option<String>,
    pub created_at_ms: u64,
}

/// On-disk dynamic `hc` connections registry (`kiln.fleet-hc-connections.v1`).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HcConnectionsFile {
    pub schema: String,
    #[serde(default = "default_rv")]
    pub rv: u64,
    #[serde(default = "crate::runtime::default_empty_map")]
    pub entries: std::collections::BTreeMap<String, DynamicHcConnectionEntry>,
}

impl HcConnectionsFile {
    /// Constructs an empty registry file at resource version 1.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            schema: HC_CONNECTIONS_SCHEMA.to_owned(),
            rv: default_rv(),
            entries: std::collections::BTreeMap::new(),
        }
    }
}

impl Default for HcConnectionsFile {
    fn default() -> Self {
        Self::empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StaticHcConnection {
    pub(super) id: String,
    pub(super) owner: String,
    pub(super) label: String,
    pub(super) executable: std::path::PathBuf,
    pub(super) socket_path: Option<String>,
    pub(super) herdr_machine: Option<String>,
    pub(super) machine: Option<String>,
    pub(super) environment: std::collections::BTreeMap<String, String>,
}

impl StaticHcConnection {
    pub(super) fn from_config(
        raw_id: &str,
        cfg: &crate::config::UserHcConnectionConfig,
    ) -> Result<Self, String> {
        let id = kiln_fleet_core::wire_types::HcConnectionId::parse(raw_id)?;
        if id.is_all() {
            return Err("user_hc_connections cannot use reserved id `all`".to_owned());
        }
        let owner = kiln_fleet_core::wire_types::TenantId::parse(&cfg.owner)?;
        let label = super::checks::validate_connection_label(&cfg.label)?;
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

    pub(super) fn effective_backend(
        &self,
        default_herdr: Option<&kiln_adapter_herdr::HerdrClient>,
    ) -> kiln_adapter_herdr::inventory::HerdrBackend {
        let detected =
            kiln_adapter_herdr::inventory::detect_backend_from_executable(&self.executable);
        if detected == kiln_adapter_herdr::inventory::HerdrBackend::Rex {
            return kiln_adapter_herdr::inventory::HerdrBackend::Rex;
        }
        if self.socket_path.is_some()
            || detected == kiln_adapter_herdr::inventory::HerdrBackend::Hc
            || default_herdr.is_some_and(|client| {
                client.inventory().effective_backend()
                    == kiln_adapter_herdr::inventory::HerdrBackend::Hc
            })
        {
            kiln_adapter_herdr::inventory::HerdrBackend::Hc
        } else if default_herdr.is_some_and(|client| {
            client.inventory().effective_backend()
                == kiln_adapter_herdr::inventory::HerdrBackend::Rex
        }) {
            kiln_adapter_herdr::inventory::HerdrBackend::Rex
        } else {
            kiln_adapter_herdr::inventory::HerdrBackend::Herdr
        }
    }

    pub(super) fn to_dto(
        &self,
        default_herdr: Option<&kiln_adapter_herdr::HerdrClient>,
    ) -> kiln_fleet_core::wire_types::HcConnectionProfileDto {
        kiln_fleet_core::wire_types::HcConnectionProfileDto {
            id: self.id.clone(),
            owner: self.owner.clone(),
            label: self.label.clone(),
            scope: kiln_fleet_core::wire_types::HcConnectionScope::User,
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
    pub(super) fn to_dto(
        &self,
        default_herdr: Option<&kiln_adapter_herdr::HerdrClient>,
    ) -> kiln_fleet_core::wire_types::HcConnectionProfileDto {
        let backend = default_herdr
            .map_or(kiln_adapter_herdr::inventory::HerdrBackend::Hc, |client| {
                client.inventory().effective_backend()
            });
        kiln_fleet_core::wire_types::HcConnectionProfileDto {
            id: self.id.clone(),
            owner: self.owner.clone(),
            label: self.label.clone(),
            scope: kiln_fleet_core::wire_types::HcConnectionScope::User,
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

pub(super) const fn backend_label(
    backend: kiln_adapter_herdr::inventory::HerdrBackend,
) -> &'static str {
    match backend {
        kiln_adapter_herdr::inventory::HerdrBackend::Hc => "hc",
        kiln_adapter_herdr::inventory::HerdrBackend::Herdr => "herdr",
        kiln_adapter_herdr::inventory::HerdrBackend::Rex => "rex",
    }
}

pub(super) fn builtin_all_dto(
    default_herdr: Option<&kiln_adapter_herdr::HerdrClient>,
) -> kiln_fleet_core::wire_types::HcConnectionProfileDto {
    let backend = default_herdr.map_or(kiln_adapter_herdr::inventory::HerdrBackend::Hc, |client| {
        client.inventory().effective_backend()
    });
    kiln_fleet_core::wire_types::HcConnectionProfileDto {
        id: kiln_fleet_core::wire_types::HC_CONNECTION_ALL_ID.to_owned(),
        owner: kiln_fleet_core::wire_types::HC_CONNECTION_ALL_ID.to_owned(),
        label: BUILTIN_ALL_LABEL.to_owned(),
        scope: kiln_fleet_core::wire_types::HcConnectionScope::All,
        backend: backend_label(backend).to_owned(),
        machine: None,
        socket_path: None,
        herdr_machine: None,
        active: default_herdr.is_some(),
        source: SOURCE_BUILTIN.to_owned(),
        created_at_ms: 0,
    }
}
