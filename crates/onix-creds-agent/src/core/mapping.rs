//! Declarative credential mapping configuration for `onix-creds-agent`.
//!
//! Maps `(systemd_unit, credential_name)` pairs to Kiln Secret Authority coordinates
//! `(scope, artifact, file)`. Strictly fail-closed: undeclared pairs are always denied.
//!
//! Pure functional core: zero I/O, zero `std::os::unix`.

use std::collections::BTreeSet;
use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::core::protocol::{ProtocolError, validate_credential_name, validate_unit_name};

/// Maximum length of a machine name or secret coordinate component.
pub const MAX_COORD_COMPONENT_LEN: usize = 128;

/// Canonical secret identifier string (`"{scope}/{artifact}/{file}"`).
pub fn canonical_secret_id(scope: &str, artifact: &str, file: &str) -> String {
    format!("{scope}/{artifact}/{file}")
}

/// A single declarative mapping from a systemd unit's `LoadCredential=` name
/// to a Kiln secret coordinate `(scope, artifact, file)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialMapping {
    pub unit: String,
    pub credential_name: String,
    pub scope: String,
    pub artifact: String,
    pub file: String,
}

impl CredentialMapping {
    /// Returns the canonical secret identifier (`"{scope}/{artifact}/{file}"`).
    pub fn secret_id(&self) -> String {
        canonical_secret_id(&self.scope, &self.artifact, &self.file)
    }
}

/// Top-level declarative configuration for `onix-creds-agent`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentConfig {
    pub machine_name: String,
    pub kiln_endpoints: Vec<String>,
    pub cache_path: PathBuf,
    pub mappings: Vec<CredentialMapping>,
}

/// Validation and parsing errors for `AgentConfig`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    ParseJson(String),
    InvalidMachineName(String),
    NoEndpoints,
    InvalidEndpoint(String),
    EmptyCachePath,
    InvalidUnit {
        index: usize,
        source: ProtocolError,
    },
    InvalidCredentialName {
        index: usize,
        source: ProtocolError,
    },
    InvalidSecretCoordinate {
        index: usize,
        field: &'static str,
        value: String,
    },
    DuplicateMapping {
        unit: String,
        credential_name: String,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ParseJson(msg) => write!(f, "failed to parse agent config JSON: {msg}"),
            Self::InvalidMachineName(name) => write!(f, "invalid machine_name '{name}'"),
            Self::NoEndpoints => write!(f, "kiln_endpoints must contain at least one endpoint"),
            Self::InvalidEndpoint(ep) => write!(f, "invalid kiln endpoint '{ep}'"),
            Self::EmptyCachePath => write!(f, "cache_path must not be empty"),
            Self::InvalidUnit { index, source } => {
                write!(f, "mapping[{index}].unit is invalid: {source}")
            }
            Self::InvalidCredentialName { index, source } => {
                write!(f, "mapping[{index}].credential_name is invalid: {source}")
            }
            Self::InvalidSecretCoordinate {
                index,
                field,
                value,
            } => write!(f, "mapping[{index}].{field} is invalid: '{value}'"),
            Self::DuplicateMapping {
                unit,
                credential_name,
            } => write!(
                f,
                "duplicate credential mapping for ({unit}, {credential_name})"
            ),
        }
    }
}

impl std::error::Error for ConfigError {}

fn is_valid_machine_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_COORD_COMPONENT_LEN
        && !name.starts_with('-')
        && !name.starts_with('.')
        && !name.contains("..")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn is_valid_coord_component(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_COORD_COMPONENT_LEN
        && value != "."
        && value != ".."
        && !value.contains("..")
        && !value.contains('\\')
        && !value.starts_with('/')
        && !value.ends_with('/')
        && !value.contains("//")
        && value.bytes().all(|b| b > 0x20 && b < 0x7f)
}

fn is_valid_endpoint(ep: &str) -> bool {
    let valid_scheme =
        ep.starts_with("http://") || ep.starts_with("https://") || ep.starts_with("iroh://");
    valid_scheme && ep.len() > 8 && !ep.chars().any(char::is_whitespace)
}

impl AgentConfig {
    /// Parses JSON text into an `AgentConfig` and validates every field fail-closed.
    pub fn from_json_str(raw: &str) -> Result<Self, ConfigError> {
        let cfg: Self =
            serde_json::from_str(raw).map_err(|err| ConfigError::ParseJson(err.to_string()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Validates all configuration invariants fail-closed.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if !is_valid_machine_name(&self.machine_name) {
            return Err(ConfigError::InvalidMachineName(self.machine_name.clone()));
        }
        if self.kiln_endpoints.is_empty() {
            return Err(ConfigError::NoEndpoints);
        }
        for ep in &self.kiln_endpoints {
            if !is_valid_endpoint(ep) {
                return Err(ConfigError::InvalidEndpoint(ep.clone()));
            }
        }
        if self.cache_path.as_os_str().is_empty() {
            return Err(ConfigError::EmptyCachePath);
        }

        let mut seen: BTreeSet<(&str, &str)> = BTreeSet::new();
        for (index, mapping) in self.mappings.iter().enumerate() {
            validate_unit_name(&mapping.unit)
                .map_err(|source| ConfigError::InvalidUnit { index, source })?;
            validate_credential_name(&mapping.credential_name)
                .map_err(|source| ConfigError::InvalidCredentialName { index, source })?;

            if !is_valid_coord_component(&mapping.scope) {
                return Err(ConfigError::InvalidSecretCoordinate {
                    index,
                    field: "scope",
                    value: mapping.scope.clone(),
                });
            }
            if !is_valid_coord_component(&mapping.artifact) {
                return Err(ConfigError::InvalidSecretCoordinate {
                    index,
                    field: "artifact",
                    value: mapping.artifact.clone(),
                });
            }
            if !is_valid_coord_component(&mapping.file) {
                return Err(ConfigError::InvalidSecretCoordinate {
                    index,
                    field: "file",
                    value: mapping.file.clone(),
                });
            }

            let key = (mapping.unit.as_str(), mapping.credential_name.as_str());
            if !seen.insert(key) {
                return Err(ConfigError::DuplicateMapping {
                    unit: mapping.unit.clone(),
                    credential_name: mapping.credential_name.clone(),
                });
            }
        }

        Ok(())
    }

    /// Resolves `(unit, credential_name)` to its declared mapping.
    ///
    /// Fail-closed: returns `None` if the pair is not explicitly listed in `mappings`.
    pub fn resolve(&self, unit: &str, credential_name: &str) -> Option<&CredentialMapping> {
        self.mappings
            .iter()
            .find(|m| m.unit == unit && m.credential_name == credential_name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_config() -> AgentConfig {
        AgentConfig {
            machine_name: "britton-desktop".to_owned(),
            kiln_endpoints: vec!["http://127.0.0.1:8443".to_owned()],
            cache_path: PathBuf::from("/var/cache/onix-creds/cache.json"),
            mappings: vec![CredentialMapping {
                unit: "vaultwarden.service".to_owned(),
                credential_name: "admin_token".to_owned(),
                scope: "shared".to_owned(),
                artifact: "vaultwarden".to_owned(),
                file: "admin_token".to_owned(),
            }],
        }
    }

    #[test]
    fn valid_config_resolves_declared_and_denies_undeclared() {
        let cfg = sample_config();
        assert_eq!(cfg.validate(), Ok(()));

        let resolved = cfg.resolve("vaultwarden.service", "admin_token");
        assert!(resolved.is_some());
        assert_eq!(
            resolved.map(CredentialMapping::secret_id).as_deref(),
            Some("shared/vaultwarden/admin_token")
        );

        // Unauthorized unit -> fail closed
        assert_eq!(cfg.resolve("evil.service", "admin_token"), None);
        // Unmapped credential -> fail closed
        assert_eq!(cfg.resolve("vaultwarden.service", "other_secret"), None);
    }

    #[test]
    fn duplicate_mapping_is_rejected() {
        let mut cfg = sample_config();
        cfg.mappings.push(CredentialMapping {
            unit: "vaultwarden.service".to_owned(),
            credential_name: "admin_token".to_owned(),
            scope: "other".to_owned(),
            artifact: "vaultwarden".to_owned(),
            file: "admin_token".to_owned(),
        });
        assert_eq!(
            cfg.validate(),
            Err(ConfigError::DuplicateMapping {
                unit: "vaultwarden.service".to_owned(),
                credential_name: "admin_token".to_owned(),
            })
        );
    }

    #[test]
    fn invalid_endpoint_and_traversal_coords_rejected() {
        let mut cfg = sample_config();
        cfg.kiln_endpoints = vec!["ftp://bad".to_owned()];
        assert!(matches!(
            cfg.validate(),
            Err(ConfigError::InvalidEndpoint(_))
        ));

        let mut cfg2 = sample_config();
        cfg2.mappings = vec![CredentialMapping {
            unit: "vaultwarden.service".to_owned(),
            credential_name: "admin_token".to_owned(),
            scope: "../escape".to_owned(),
            artifact: "vaultwarden".to_owned(),
            file: "admin_token".to_owned(),
        }];
        assert!(matches!(
            cfg2.validate(),
            Err(ConfigError::InvalidSecretCoordinate { field: "scope", .. })
        ));
    }

    #[test]
    fn json_roundtrip_validation() {
        let json = r#"{
            "machine_name": "aspen2",
            "kiln_endpoints": ["https://kiln.internal:9443"],
            "cache_path": "/var/cache/onix-creds/offline.json",
            "mappings": [
                {
                    "unit": "forgejo.service",
                    "credential_name": "jwt_secret",
                    "scope": "host/aspen2",
                    "artifact": "forgejo",
                    "file": "jwt_secret"
                }
            ]
        }"#;
        let parsed = AgentConfig::from_json_str(json);
        assert!(parsed.is_ok());
    }
}
