use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Component, Path};

use kiln_onixos_pilot::intent_recipe::FleetIntentRebasePlan;
use serde::{Deserialize, Serialize};

/// Canonical schema version for OnixOS per-host early-cutoff rollout plans.
pub const EARLY_CUTOFF_ROLLOUT_PLAN_SCHEMA: &str = "onixos.early-cutoff-rollout.v1";

/// Machine-readable reason code recorded when a host short-circuits via early cutoff.
pub const EARLY_CUTOFF_NOOP_REASON: &str = "early_cutoff_noop";

/// Machine-readable reason code recorded when a host closure changed and requires deployment.
pub const CLOSURE_CHANGED_REASON: &str = "closure_changed";

/// Domain separator for per-host canonical BLAKE3 closure digests.
const HOST_CLOSURE_DIGEST_DOMAIN: &[u8] = b"onixos.host-closure-digest.v1\0";

/// Domain separator for canonical rollout plan digests.
const EARLY_CUTOFF_PLAN_DOMAIN: &[u8] = b"onixos.early-cutoff-rollout.v1\0";

/// Expected lowercase hexadecimal length for canonical BLAKE3 digests.
const HEX_DIGEST_LEN: usize = 64;

/// Maximum permitted byte length for hostnames, arches, and attribute keys.
const MAX_IDENTIFIER_BYTES: usize = 128;

/// Maximum permitted byte length for store paths.
const MAX_STORE_PATH_BYTES: usize = 512;

/// Maximum permitted byte length for attribute values.
const MAX_ATTRIBUTE_VALUE_BYTES: usize = 4096;

/// Maximum permitted hosts in a single rollout plan.
const MAX_HOSTS_PER_ROLLOUT: usize = 4096;

/// Maximum permitted recipe digests in a single host closure descriptor.
const MAX_RECIPE_DIGESTS_PER_HOST: usize = 256;

/// Maximum permitted store paths in a single host closure descriptor.
const MAX_STORE_PATHS_PER_HOST: usize = 2048;

/// Maximum permitted attributes in a single host closure descriptor.
const MAX_ATTRIBUTES_PER_HOST: usize = 256;

/// Pure descriptor of a host's lowered OnixOS system closure used to compute its canonical
/// per-host BLAKE3 closure digest.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostClosureDescriptor {
    pub host: String,
    pub arch: String,
    pub system_drv_digest: String,
    #[serde(default)]
    pub recipe_digests: BTreeSet<String>,
    #[serde(default)]
    pub store_paths: BTreeSet<String>,
    #[serde(default)]
    pub attributes: BTreeMap<String, String>,
}

/// Comparison input pairing a host's active deployed closure digest with its newly derived target
/// closure digest.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostClosureComparison {
    pub host: String,
    pub active_closure_digest: Option<String>,
    pub target_closure_digest: String,
}

/// Per-host rollout action emitted by [`plan_early_cutoff_rollout`].
// r[impl derive.onixos.per_host_cutoff]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum HostRolloutAction {
    SkipUnchangedEarlyCutoff {
        host: String,
        closure_digest: String,
    },
    DeployUpdated {
        host: String,
        previous_digest: Option<String>,
        target_digest: String,
    },
}

impl HostRolloutAction {
    /// Return the hostname governed by this rollout action.
    #[must_use]
    pub fn host(&self) -> &str {
        match self {
            Self::SkipUnchangedEarlyCutoff { host, .. } | Self::DeployUpdated { host, .. } => {
                host.as_str()
            }
        }
    }

    /// Return `true` when this host was short-circuited via early cutoff.
    #[must_use]
    pub const fn is_early_cutoff_noop(&self) -> bool {
        matches!(self, Self::SkipUnchangedEarlyCutoff { .. })
    }

    /// Return the stable reason code (`early_cutoff_noop` vs `closure_changed`).
    #[must_use]
    pub const fn reason_code(&self) -> &'static str {
        match self {
            Self::SkipUnchangedEarlyCutoff { .. } => EARLY_CUTOFF_NOOP_REASON,
            Self::DeployUpdated { .. } => CLOSURE_CHANGED_REASON,
        }
    }
}

/// Deterministic fleet rollout plan produced by [`plan_early_cutoff_rollout`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EarlyCutoffRolloutPlan {
    pub schema_version: String,
    pub plan_digest: String,
    pub deploy_count: usize,
    pub skipped_early_cutoff_count: usize,
    pub actions: Vec<HostRolloutAction>,
}

impl EarlyCutoffRolloutPlan {
    /// Return the hostnames scheduled for deployment (`DeployUpdated`).
    #[must_use]
    pub fn hosts_to_deploy(&self) -> Vec<&str> {
        self.actions
            .iter()
            .filter(|action| !action.is_early_cutoff_noop())
            .map(HostRolloutAction::host)
            .collect()
    }

    /// Return the hostnames skipped via early cutoff (`SkipUnchangedEarlyCutoff`).
    #[must_use]
    pub fn skipped_hosts(&self) -> Vec<&str> {
        self.actions
            .iter()
            .filter(|action| action.is_early_cutoff_noop())
            .map(HostRolloutAction::host)
            .collect()
    }

    /// Look up the rollout action for a specific hostname.
    #[must_use]
    pub fn action_for(&self, host: &str) -> Option<&HostRolloutAction> {
        self.actions.iter().find(|action| action.host() == host)
    }
}

/// Exhaustive error taxonomy for per-host closure hashing and early-cutoff rollout planning.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EarlyCutoffError {
    EmptyRolloutInput,
    TooManyHosts {
        count: usize,
        max: usize,
    },
    DuplicateHost {
        host: String,
    },
    InvalidHostName {
        host: String,
    },
    InvalidArch {
        host: String,
        arch: String,
    },
    InvalidDigest {
        host: String,
        field: &'static str,
        value: String,
    },
    InvalidStorePath {
        host: String,
        path: String,
    },
    InvalidAttributeKey {
        host: String,
        key: String,
    },
    InvalidAttributeValue {
        host: String,
        key: String,
    },
    TooManyItems {
        host: String,
        field: &'static str,
        count: usize,
        max: usize,
    },
}

impl fmt::Display for EarlyCutoffError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyRolloutInput => {
                write!(f, "early-cutoff rollout input must contain at least one host")
            }
            Self::TooManyHosts { count, max } => {
                write!(f, "rollout host count {count} exceeds maximum {max}")
            }
            Self::DuplicateHost { host } => {
                write!(f, "duplicate host entry in rollout input: {host:?}")
            }
            Self::InvalidHostName { host } => {
                write!(f, "invalid host name: {host:?}")
            }
            Self::InvalidArch { host, arch } => {
                write!(f, "invalid arch for host {host:?}: {arch:?}")
            }
            Self::InvalidDigest { host, field, value } => {
                write!(
                    f,
                    "invalid canonical lowercase 64-hex BLAKE3 digest for host {host:?} field {field}: {value:?}"
                )
            }
            Self::InvalidStorePath { host, path } => {
                write!(f, "invalid store path for host {host:?}: {path:?}")
            }
            Self::InvalidAttributeKey { host, key } => {
                write!(f, "invalid attribute key for host {host:?}: {key:?}")
            }
            Self::InvalidAttributeValue { host, key } => {
                write!(f, "invalid attribute value for host {host:?} key {key:?}")
            }
            Self::TooManyItems {
                host,
                field,
                count,
                max,
            } => write!(
                f,
                "host {host:?} field {field} has {count} entries, exceeding maximum {max}"
            ),
        }
    }
}

impl std::error::Error for EarlyCutoffError {}

/// Compute the deterministic, domain-separated canonical lowercase 64-hex BLAKE3 closure digest
/// for a single host closure descriptor.
// r[impl derive.onixos.per_host_cutoff]
pub fn compute_host_closure_digest(
    descriptor: &HostClosureDescriptor,
) -> Result<String, EarlyCutoffError> {
    validate_host_name(&descriptor.host)?;
    validate_arch(&descriptor.host, &descriptor.arch)?;
    validate_lowercase_hex_64(
        &descriptor.host,
        "system_drv_digest",
        &descriptor.system_drv_digest,
    )?;

    if descriptor.recipe_digests.len() > MAX_RECIPE_DIGESTS_PER_HOST {
        return Err(EarlyCutoffError::TooManyItems {
            host: descriptor.host.clone(),
            field: "recipe_digests",
            count: descriptor.recipe_digests.len(),
            max: MAX_RECIPE_DIGESTS_PER_HOST,
        });
    }
    for digest in &descriptor.recipe_digests {
        validate_lowercase_hex_64(&descriptor.host, "recipe_digests", digest)?;
    }

    if descriptor.store_paths.len() > MAX_STORE_PATHS_PER_HOST {
        return Err(EarlyCutoffError::TooManyItems {
            host: descriptor.host.clone(),
            field: "store_paths",
            count: descriptor.store_paths.len(),
            max: MAX_STORE_PATHS_PER_HOST,
        });
    }
    for store_path in &descriptor.store_paths {
        validate_store_path(&descriptor.host, store_path)?;
    }

    if descriptor.attributes.len() > MAX_ATTRIBUTES_PER_HOST {
        return Err(EarlyCutoffError::TooManyItems {
            host: descriptor.host.clone(),
            field: "attributes",
            count: descriptor.attributes.len(),
            max: MAX_ATTRIBUTES_PER_HOST,
        });
    }
    for (key, value) in &descriptor.attributes {
        validate_attribute_key(&descriptor.host, key)?;
        validate_attribute_value(&descriptor.host, key, value)?;
    }

    let mut hasher = blake3::Hasher::new();
    hasher.update(HOST_CLOSURE_DIGEST_DOMAIN);
    hash_str(&mut hasher, &descriptor.host);
    hash_str(&mut hasher, &descriptor.arch);
    hash_str(&mut hasher, &descriptor.system_drv_digest);
    hash_str_set(&mut hasher, &descriptor.recipe_digests);
    hash_str_set(&mut hasher, &descriptor.store_paths);
    hash_str_map(&mut hasher, &descriptor.attributes);
    Ok(hasher.finalize().to_hex().to_string())
}

/// Compare each host's newly derived target closure digest against its active deployed closure
/// digest, skipping unchanged hosts via early cutoff and scheduling deployment only for hosts
/// whose closure actually changed.
///
/// Fails closed on empty rollout inputs, duplicate host entries, invalid hostnames, or
/// non-canonical BLAKE3 digests.
// r[impl derive.onixos.per_host_cutoff]
pub fn plan_early_cutoff_rollout(
    entries: &[HostClosureComparison],
) -> Result<EarlyCutoffRolloutPlan, EarlyCutoffError> {
    if entries.is_empty() {
        return Err(EarlyCutoffError::EmptyRolloutInput);
    }
    if entries.len() > MAX_HOSTS_PER_ROLLOUT {
        return Err(EarlyCutoffError::TooManyHosts {
            count: entries.len(),
            max: MAX_HOSTS_PER_ROLLOUT,
        });
    }

    let mut seen_hosts = BTreeSet::new();
    let mut ordered_entries: Vec<&HostClosureComparison> = Vec::with_capacity(entries.len());

    for entry in entries {
        validate_host_name(&entry.host)?;
        if !seen_hosts.insert(entry.host.as_str()) {
            return Err(EarlyCutoffError::DuplicateHost {
                host: entry.host.clone(),
            });
        }
        if let Some(active) = &entry.active_closure_digest {
            validate_lowercase_hex_64(&entry.host, "active_closure_digest", active)?;
        }
        validate_lowercase_hex_64(
            &entry.host,
            "target_closure_digest",
            &entry.target_closure_digest,
        )?;
        ordered_entries.push(entry);
    }

    ordered_entries.sort_by(|left, right| left.host.cmp(&right.host));

    let mut actions = Vec::with_capacity(ordered_entries.len());
    let mut deploy_count = 0usize;
    let mut skipped_early_cutoff_count = 0usize;

    for entry in ordered_entries {
        if entry.active_closure_digest.as_deref() == Some(entry.target_closure_digest.as_str()) {
            skipped_early_cutoff_count += 1;
            actions.push(HostRolloutAction::SkipUnchangedEarlyCutoff {
                host: entry.host.clone(),
                closure_digest: entry.target_closure_digest.clone(),
            });
        } else {
            deploy_count += 1;
            actions.push(HostRolloutAction::DeployUpdated {
                host: entry.host.clone(),
                previous_digest: entry.active_closure_digest.clone(),
                target_digest: entry.target_closure_digest.clone(),
            });
        }
    }

    let mut plan_hasher = blake3::Hasher::new();
    plan_hasher.update(EARLY_CUTOFF_PLAN_DOMAIN);
    hash_str(&mut plan_hasher, EARLY_CUTOFF_ROLLOUT_PLAN_SCHEMA);
    hash_u64(&mut plan_hasher, actions.len() as u64);
    for action in &actions {
        hash_str(&mut plan_hasher, action.reason_code());
        match action {
            HostRolloutAction::SkipUnchangedEarlyCutoff {
                host,
                closure_digest,
            } => {
                hash_str(&mut plan_hasher, host);
                hash_str(&mut plan_hasher, closure_digest);
            }
            HostRolloutAction::DeployUpdated {
                host,
                previous_digest,
                target_digest,
            } => {
                hash_str(&mut plan_hasher, host);
                match previous_digest {
                    Some(prev) => {
                        plan_hasher.update(&[1]);
                        hash_str(&mut plan_hasher, prev);
                    }
                    None => {
                        plan_hasher.update(&[0]);
                    }
                }
                hash_str(&mut plan_hasher, target_digest);
            }
        }
    }
    let plan_digest = plan_hasher.finalize().to_hex().to_string();

    Ok(EarlyCutoffRolloutPlan {
        schema_version: EARLY_CUTOFF_ROLLOUT_PLAN_SCHEMA.to_string(),
        plan_digest,
        deploy_count,
        skipped_early_cutoff_count,
        actions,
    })
}

/// Convert an evaluated [`FleetIntentRebasePlan`] directly into an [`EarlyCutoffRolloutPlan`],
/// comparing each host's pre-rebase closure digest against its post-rebase closure digest.
pub fn plan_early_cutoff_from_rebase_plan(
    rebase_plan: &FleetIntentRebasePlan,
) -> Result<EarlyCutoffRolloutPlan, EarlyCutoffError> {
    let comparisons: Vec<HostClosureComparison> = rebase_plan
        .host_results
        .iter()
        .map(|outcome| HostClosureComparison {
            host: outcome.host.clone(),
            active_closure_digest: Some(outcome.before_closure_digest.clone()),
            target_closure_digest: outcome.after_closure_digest.clone(),
        })
        .collect();
    plan_early_cutoff_rollout(&comparisons)
}

fn validate_host_name(host: &str) -> Result<(), EarlyCutoffError> {
    if host.is_empty()
        || host.len() > MAX_IDENTIFIER_BYTES
        || host.contains("..")
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(EarlyCutoffError::InvalidHostName {
            host: host.to_string(),
        });
    }
    Ok(())
}

fn validate_arch(host: &str, arch: &str) -> Result<(), EarlyCutoffError> {
    if arch.is_empty()
        || arch.len() > MAX_IDENTIFIER_BYTES
        || !arch
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(EarlyCutoffError::InvalidArch {
            host: host.to_string(),
            arch: arch.to_string(),
        });
    }
    Ok(())
}

fn validate_lowercase_hex_64(
    host: &str,
    field: &'static str,
    value: &str,
) -> Result<(), EarlyCutoffError> {
    if value.len() != HEX_DIGEST_LEN
        || !value
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    {
        return Err(EarlyCutoffError::InvalidDigest {
            host: host.to_string(),
            field,
            value: value.to_string(),
        });
    }
    Ok(())
}

fn validate_store_path(host: &str, path: &str) -> Result<(), EarlyCutoffError> {
    if path.is_empty()
        || path.len() > MAX_STORE_PATH_BYTES
        || !path.starts_with('/')
        || path.contains('\0')
        || path.contains("//")
        || path.bytes().any(|b| b.is_ascii_control())
        || Path::new(path)
            .components()
            .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(EarlyCutoffError::InvalidStorePath {
            host: host.to_string(),
            path: path.to_string(),
        });
    }
    Ok(())
}

fn validate_attribute_key(host: &str, key: &str) -> Result<(), EarlyCutoffError> {
    if key.is_empty()
        || key.len() > MAX_IDENTIFIER_BYTES
        || key.contains("..")
        || key.starts_with('.')
        || key.ends_with('.')
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
    {
        return Err(EarlyCutoffError::InvalidAttributeKey {
            host: host.to_string(),
            key: key.to_string(),
        });
    }
    Ok(())
}

fn validate_attribute_value(host: &str, key: &str, value: &str) -> Result<(), EarlyCutoffError> {
    if value.len() > MAX_ATTRIBUTE_VALUE_BYTES
        || value.bytes().any(|b| b == 0 || b.is_ascii_control())
    {
        return Err(EarlyCutoffError::InvalidAttributeValue {
            host: host.to_string(),
            key: key.to_string(),
        });
    }
    Ok(())
}

fn hash_u64(hasher: &mut blake3::Hasher, value: u64) {
    hasher.update(&value.to_le_bytes());
}

fn hash_str(hasher: &mut blake3::Hasher, value: &str) {
    hash_u64(hasher, value.len() as u64);
    hasher.update(value.as_bytes());
}

fn hash_str_set(hasher: &mut blake3::Hasher, set: &BTreeSet<String>) {
    hash_u64(hasher, set.len() as u64);
    for item in set {
        hash_str(hasher, item);
    }
}

fn hash_str_map(hasher: &mut blake3::Hasher, map: &BTreeMap<String, String>) {
    hash_u64(hasher, map.len() as u64);
    for (key, value) in map {
        hash_str(hasher, key);
        hash_str(hasher, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kiln_onixos_pilot::intent_recipe::{
        HostInventorySnapshot, HostRecord, HostSelector, HostTransformSpec, OnixosIntentRecipeV1,
        evaluate_fleet_intent_rebase,
    };

    fn digest_of(label: &str) -> String {
        blake3::hash(label.as_bytes()).to_hex().to_string()
    }

    fn set_of(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    fn map_of(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    fn sample_descriptor(host: &str, system_tag: &str) -> HostClosureDescriptor {
        HostClosureDescriptor {
            host: host.to_string(),
            arch: "x86_64-linux".to_string(),
            system_drv_digest: digest_of(system_tag),
            recipe_digests: [digest_of("recipe-a"), digest_of("recipe-b")]
                .into_iter()
                .collect(),
            store_paths: set_of(&[
                "/mantle/store/aaa-systemd-unit",
                "/mantle/store/bbb-kiln-worker",
            ]),
            attributes: map_of(&[("systemd.hardening", "strict"), ("kache.enabled", "true")]),
        }
    }

    #[test]
    fn host_closure_digest_is_canonical_deterministic_and_sensitive_to_changes()
    -> Result<(), String> {
        let mut desc_a = sample_descriptor("aspen1", "sys-v1");
        let digest_a = compute_host_closure_digest(&desc_a).map_err(|err| err.to_string())?;
        assert_eq!(digest_a.len(), HEX_DIGEST_LEN);
        assert!(
            digest_a
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
        );

        // Rebuilding with reversed insertion order yields identical digest.
        let desc_b = HostClosureDescriptor {
            host: "aspen1".to_string(),
            arch: "x86_64-linux".to_string(),
            system_drv_digest: digest_of("sys-v1"),
            recipe_digests: [digest_of("recipe-b"), digest_of("recipe-a")]
                .into_iter()
                .collect(),
            store_paths: set_of(&[
                "/mantle/store/bbb-kiln-worker",
                "/mantle/store/aaa-systemd-unit",
            ]),
            attributes: map_of(&[("kache.enabled", "true"), ("systemd.hardening", "strict")]),
        };
        let digest_b = compute_host_closure_digest(&desc_b).map_err(|err| err.to_string())?;
        assert_eq!(digest_a, digest_b);

        // Changing a single attribute changes the closure digest.
        desc_a
            .attributes
            .insert("systemd.hardening".to_string(), "paranoid".to_string());
        let digest_changed =
            compute_host_closure_digest(&desc_a).map_err(|err| err.to_string())?;
        assert_ne!(digest_a, digest_changed);
        Ok(())
    }

    #[test]
    fn early_cutoff_skips_unchanged_hosts_and_deploys_only_changed_hosts() -> Result<(), String> {
        let aspen1_digest = compute_host_closure_digest(&sample_descriptor("aspen1", "sys-v1"))
            .map_err(|err| err.to_string())?;
        let aspen2_digest = compute_host_closure_digest(&sample_descriptor("aspen2", "sys-v1"))
            .map_err(|err| err.to_string())?;
        let aspen3_digest = compute_host_closure_digest(&sample_descriptor("aspen3", "sys-v1"))
            .map_err(|err| err.to_string())?;
        let aspen4_prev = compute_host_closure_digest(&sample_descriptor("aspen4", "sys-v1"))
            .map_err(|err| err.to_string())?;
        let aspen4_next = compute_host_closure_digest(&sample_descriptor("aspen4", "sys-v2"))
            .map_err(|err| err.to_string())?;
        let spark_next = compute_host_closure_digest(&sample_descriptor("spark-a0a0", "sys-v1"))
            .map_err(|err| err.to_string())?;

        let inputs = vec![
            HostClosureComparison {
                host: "aspen4".to_string(),
                active_closure_digest: Some(aspen4_prev.clone()),
                target_closure_digest: aspen4_next.clone(),
            },
            HostClosureComparison {
                host: "aspen2".to_string(),
                active_closure_digest: Some(aspen2_digest.clone()),
                target_closure_digest: aspen2_digest.clone(),
            },
            HostClosureComparison {
                host: "aspen1".to_string(),
                active_closure_digest: Some(aspen1_digest.clone()),
                target_closure_digest: aspen1_digest.clone(),
            },
            HostClosureComparison {
                host: "spark-a0a0".to_string(),
                active_closure_digest: None,
                target_closure_digest: spark_next.clone(),
            },
            HostClosureComparison {
                host: "aspen3".to_string(),
                active_closure_digest: Some(aspen3_digest.clone()),
                target_closure_digest: aspen3_digest.clone(),
            },
        ];

        let plan = plan_early_cutoff_rollout(&inputs).map_err(|err| err.to_string())?;
        assert_eq!(plan.schema_version, EARLY_CUTOFF_ROLLOUT_PLAN_SCHEMA);
        assert_eq!(plan.skipped_early_cutoff_count, 3);
        assert_eq!(plan.deploy_count, 2);
        assert_eq!(plan.skipped_hosts(), vec!["aspen1", "aspen2", "aspen3"]);
        assert_eq!(plan.hosts_to_deploy(), vec!["aspen4", "spark-a0a0"]);

        assert_eq!(
            plan.action_for("aspen1"),
            Some(&HostRolloutAction::SkipUnchangedEarlyCutoff {
                host: "aspen1".to_string(),
                closure_digest: aspen1_digest,
            })
        );
        assert_eq!(
            plan.action_for("aspen1").map(HostRolloutAction::reason_code),
            Some(EARLY_CUTOFF_NOOP_REASON)
        );
        assert_eq!(
            plan.action_for("aspen4"),
            Some(&HostRolloutAction::DeployUpdated {
                host: "aspen4".to_string(),
                previous_digest: Some(aspen4_prev),
                target_digest: aspen4_next,
            })
        );
        assert_eq!(
            plan.action_for("spark-a0a0"),
            Some(&HostRolloutAction::DeployUpdated {
                host: "spark-a0a0".to_string(),
                previous_digest: None,
                target_digest: spark_next,
            })
        );

        // Input order does not change the canonical rollout plan or plan_digest.
        let mut reversed_inputs = inputs;
        reversed_inputs.reverse();
        let plan_reversed =
            plan_early_cutoff_rollout(&reversed_inputs).map_err(|err| err.to_string())?;
        assert_eq!(plan, plan_reversed);

        // Roundtrip serialization preserves the exact plan.
        let json = serde_json::to_string(&plan).map_err(|err| err.to_string())?;
        let decoded: EarlyCutoffRolloutPlan =
            serde_json::from_str(&json).map_err(|err| err.to_string())?;
        assert_eq!(plan, decoded);
        Ok(())
    }

    #[test]
    fn duplicate_hosts_and_non_canonical_digests_fail_closed() {
        let valid_digest = digest_of("valid-closure");

        assert_eq!(
            plan_early_cutoff_rollout(&[]),
            Err(EarlyCutoffError::EmptyRolloutInput)
        );

        let duplicate = vec![
            HostClosureComparison {
                host: "aspen1".to_string(),
                active_closure_digest: Some(valid_digest.clone()),
                target_closure_digest: valid_digest.clone(),
            },
            HostClosureComparison {
                host: "aspen1".to_string(),
                active_closure_digest: Some(valid_digest.clone()),
                target_closure_digest: valid_digest.clone(),
            },
        ];
        assert_eq!(
            plan_early_cutoff_rollout(&duplicate),
            Err(EarlyCutoffError::DuplicateHost {
                host: "aspen1".to_string(),
            })
        );

        let uppercase_target = vec![HostClosureComparison {
            host: "aspen1".to_string(),
            active_closure_digest: Some(valid_digest.clone()),
            target_closure_digest: valid_digest.to_uppercase(),
        }];
        assert!(matches!(
            plan_early_cutoff_rollout(&uppercase_target),
            Err(EarlyCutoffError::InvalidDigest {
                field: "target_closure_digest",
                ..
            })
        ));

        let malformed_active = vec![HostClosureComparison {
            host: "aspen1".to_string(),
            active_closure_digest: Some("deadbeef".to_string()),
            target_closure_digest: valid_digest,
        }];
        assert!(matches!(
            plan_early_cutoff_rollout(&malformed_active),
            Err(EarlyCutoffError::InvalidDigest {
                field: "active_closure_digest",
                ..
            })
        ));

        let mut bad_store_path = sample_descriptor("aspen1", "sys-v1");
        bad_store_path
            .store_paths
            .insert("/mantle/store/../etc/shadow".to_string());
        assert_eq!(
            compute_host_closure_digest(&bad_store_path),
            Err(EarlyCutoffError::InvalidStorePath {
                host: "aspen1".to_string(),
                path: "/mantle/store/../etc/shadow".to_string(),
            })
        );

        let mut bad_recipe_digest = sample_descriptor("aspen1", "sys-v1");
        bad_recipe_digest
            .recipe_digests
            .insert(digest_of("recipe-upper").to_uppercase());
        assert!(matches!(
            compute_host_closure_digest(&bad_recipe_digest),
            Err(EarlyCutoffError::InvalidDigest {
                field: "recipe_digests",
                ..
            })
        ));
    }

    #[test]
    fn end_to_end_rebase_plan_bridges_into_per_host_early_cutoff_rollout() -> Result<(), String> {
        let selector = HostSelector {
            required_tags: set_of(&["fleet"]),
            ..HostSelector::default()
        };
        let transform = HostTransformSpec {
            set_attributes: map_of(&[("systemd.hardening", "strict")]),
            ..HostTransformSpec::default()
        };
        let recipe = OnixosIntentRecipeV1::new(
            "fleet/systemd-hardening",
            selector,
            transform,
            4,
            true,
        )
        .map_err(|err| err.to_string())?;

        let make_host = |name: &str, hardening: &str| HostRecord {
            host: name.to_string(),
            arch: "x86_64-linux".to_string(),
            role: "builder".to_string(),
            host_class: "aspen".to_string(),
            backend: "mantle".to_string(),
            tags: set_of(&["fleet"]),
            attributes: map_of(&[("systemd.hardening", hardening)]),
        };

        // 3 of 4 hosts already match the hardened closure; only newly added `aspen4` changes.
        let inventory = HostInventorySnapshot::new(
            digest_of("trunk-with-aspen4"),
            vec![
                make_host("aspen1", "strict"),
                make_host("aspen2", "strict"),
                make_host("aspen3", "strict"),
                make_host("aspen4", "baseline"),
            ],
        );

        let rebase_plan =
            evaluate_fleet_intent_rebase(&recipe, &inventory).map_err(|err| err.to_string())?;
        let rollout_plan =
            plan_early_cutoff_from_rebase_plan(&rebase_plan).map_err(|err| err.to_string())?;

        assert_eq!(rollout_plan.skipped_early_cutoff_count, 3);
        assert_eq!(rollout_plan.deploy_count, 1);
        assert_eq!(rollout_plan.skipped_hosts(), vec!["aspen1", "aspen2", "aspen3"]);
        assert_eq!(rollout_plan.hosts_to_deploy(), vec!["aspen4"]);
        for skipped in ["aspen1", "aspen2", "aspen3"] {
            assert_eq!(
                rollout_plan
                    .action_for(skipped)
                    .map(HostRolloutAction::reason_code),
                Some(EARLY_CUTOFF_NOOP_REASON)
            );
        }
        assert!(matches!(
            rollout_plan.action_for("aspen4"),
            Some(HostRolloutAction::DeployUpdated {
                previous_digest: Some(_),
                ..
            })
        ));
        Ok(())
    }
}
