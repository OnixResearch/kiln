use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};

/// Canonical schema version for OnixOS rebaseable fleet-intent recipes.
pub const ONIXOS_INTENT_RECIPE_SCHEMA: &str = "onixos.intent-recipe.v1";

/// Canonical schema version for offline OnixOS host inventory snapshots.
pub const HOST_INVENTORY_SNAPSHOT_SCHEMA: &str = "onixos.host-inventory.v1";

/// Canonical schema version for evaluated fleet-intent rebase plans.
pub const FLEET_INTENT_REBASE_PLAN_SCHEMA: &str = "onixos.fleet-intent-rebase-plan.v1";

/// Canonical domain separator for host transform digest computation.
const TRANSFORM_DIGEST_DOMAIN: &[u8] = b"onixos.intent-recipe.transform.v1\0";

/// Canonical domain separator for intent recipe identity digest computation.
const RECIPE_DIGEST_DOMAIN: &[u8] = b"onixos.intent-recipe.v1\0";

/// Canonical domain separator for offline host closure digest computation.
const HOST_RECORD_CLOSURE_DOMAIN: &[u8] = b"onixos.intent-recipe.host-closure.v1\0";

/// Canonical domain separator for rebased inventory digest computation.
const REBASED_INVENTORY_DOMAIN: &[u8] = b"onixos.fleet-intent-rebase-plan.v1\0";

/// Expected lowercase hexadecimal length for canonical BLAKE3 digests.
const HEX_DIGEST_LEN: usize = 64;

/// Maximum permitted byte length for identifiers (recipe IDs, hostnames, tags, roles, classes).
const MAX_IDENTIFIER_BYTES: usize = 128;

/// Maximum permitted byte length for attribute values.
const MAX_ATTRIBUTE_VALUE_BYTES: usize = 4096;

/// Maximum permitted selector terms across all selector dimensions.
const MAX_SELECTOR_TERMS: usize = 64;

/// Maximum permitted transform mutation entries across all transform dimensions.
const MAX_TRANSFORM_ENTRIES: usize = 128;

/// Maximum permitted hosts in a single offline inventory snapshot.
const MAX_HOSTS_PER_INVENTORY: usize = 4096;

/// Maximum permitted tags per host record.
const MAX_TAGS_PER_HOST: usize = 64;

/// Maximum permitted attributes per host record.
const MAX_ATTRS_PER_HOST: usize = 256;

/// Standard OnixOS fleet host classes recognized by default.
pub const STANDARD_HOST_CLASSES: &[&str] = &[
    "aspen",
    "builder",
    "control-plane",
    "edge",
    "gpu-worker",
    "server",
    "spark",
    "workstation",
];

/// Typed host selector predicate matching fleet hosts by tags, arch, roles, classes, and backend.
///
/// Semantics:
/// - `required_tags`: host must have ALL listed tags (logical AND).
/// - `excluded_tags`: host must have NONE of the listed tags.
/// - `arches`, `roles`, `host_classes`, `backends`: if non-empty, host field must match at least
///   one entry in that dimension (logical OR within a dimension, logical AND across dimensions).
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostSelector {
    #[serde(default)]
    pub required_tags: BTreeSet<String>,
    #[serde(default)]
    pub excluded_tags: BTreeSet<String>,
    #[serde(default)]
    pub arches: BTreeSet<String>,
    #[serde(default)]
    pub roles: BTreeSet<String>,
    #[serde(default)]
    pub host_classes: BTreeSet<String>,
    #[serde(default)]
    pub backends: BTreeSet<String>,
}

impl HostSelector {
    /// Validate that the selector is non-empty, bounded, syntactically valid, and non-contradictory.
    pub fn validate(&self) -> Result<(), IntentRecipeError> {
        let positive_terms = self.required_tags.len()
            + self.arches.len()
            + self.roles.len()
            + self.host_classes.len()
            + self.backends.len();
        if positive_terms == 0 {
            return Err(IntentRecipeError::EmptySelector);
        }
        let total_terms = positive_terms + self.excluded_tags.len();
        if total_terms > MAX_SELECTOR_TERMS {
            return Err(IntentRecipeError::MalformedSelector {
                detail: format!(
                    "selector term count {total_terms} exceeds maximum {MAX_SELECTOR_TERMS}"
                ),
            });
        }

        for tag in &self.required_tags {
            validate_token("selector.required_tags", tag)?;
            if self.excluded_tags.contains(tag) {
                return Err(IntentRecipeError::MalformedSelector {
                    detail: format!(
                        "tag {tag:?} cannot appear in both required_tags and excluded_tags"
                    ),
                });
            }
        }
        for tag in &self.excluded_tags {
            validate_token("selector.excluded_tags", tag)?;
        }
        for arch in &self.arches {
            validate_token("selector.arches", arch)?;
        }
        for role in &self.roles {
            validate_token("selector.roles", role)?;
        }
        for host_class in &self.host_classes {
            validate_token("selector.host_classes", host_class)?;
        }
        for backend in &self.backends {
            validate_token("selector.backends", backend)?;
        }
        Ok(())
    }

    /// Evaluate whether `host` satisfies every active predicate in this selector.
    #[must_use]
    pub fn matches(&self, host: &HostRecord) -> bool {
        if !self.required_tags.is_subset(&host.tags) {
            return false;
        }
        if !self.excluded_tags.is_disjoint(&host.tags) {
            return false;
        }
        if !self.arches.is_empty() && !self.arches.contains(&host.arch) {
            return false;
        }
        if !self.roles.is_empty() && !self.roles.contains(&host.role) {
            return false;
        }
        if !self.host_classes.is_empty() && !self.host_classes.contains(&host.host_class) {
            return false;
        }
        if !self.backends.is_empty() && !self.backends.contains(&host.backend) {
            return false;
        }
        true
    }
}

/// Pure, typed, deterministic host-record transform applied to every host matching a selector.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostTransformSpec {
    #[serde(default)]
    pub set_attributes: BTreeMap<String, String>,
    #[serde(default)]
    pub remove_attributes: BTreeSet<String>,
    #[serde(default)]
    pub add_tags: BTreeSet<String>,
    #[serde(default)]
    pub remove_tags: BTreeSet<String>,
}

impl HostTransformSpec {
    /// Validate that this transform is non-empty, bounded, typed, and non-contradictory.
    pub fn validate(&self) -> Result<(), IntentRecipeError> {
        let total_entries = self.set_attributes.len()
            + self.remove_attributes.len()
            + self.add_tags.len()
            + self.remove_tags.len();
        if total_entries == 0 {
            return Err(IntentRecipeError::EmptyTransform);
        }
        if total_entries > MAX_TRANSFORM_ENTRIES {
            return Err(IntentRecipeError::MalformedTransform {
                detail: format!(
                    "transform entry count {total_entries} exceeds maximum {MAX_TRANSFORM_ENTRIES}"
                ),
            });
        }
        for (key, value) in &self.set_attributes {
            validate_attribute_key("transform.set_attributes", key)?;
            validate_attribute_value("transform.set_attributes", key, value)?;
            if self.remove_attributes.contains(key) {
                return Err(IntentRecipeError::MalformedTransform {
                    detail: format!(
                        "attribute {key:?} cannot appear in both set_attributes and remove_attributes"
                    ),
                });
            }
        }
        for key in &self.remove_attributes {
            validate_attribute_key("transform.remove_attributes", key)?;
        }
        for tag in &self.add_tags {
            validate_token("transform.add_tags", tag)?;
            if self.remove_tags.contains(tag) {
                return Err(IntentRecipeError::MalformedTransform {
                    detail: format!("tag {tag:?} cannot appear in both add_tags and remove_tags"),
                });
            }
        }
        for tag in &self.remove_tags {
            validate_token("transform.remove_tags", tag)?;
        }
        Ok(())
    }

    /// Compute the canonical lowercase 64-hex BLAKE3 digest of this transform specification.
    pub fn digest(&self) -> Result<String, IntentRecipeError> {
        compute_transform_digest(self)
    }

    /// Purely apply this transform to a host record without mutating the original.
    #[must_use]
    pub fn apply(&self, host: &HostRecord) -> HostRecord {
        let mut updated = host.clone();
        for key in &self.remove_attributes {
            updated.attributes.remove(key);
        }
        for (key, value) in &self.set_attributes {
            updated.attributes.insert(key.clone(), value.clone());
        }
        for tag in &self.remove_tags {
            updated.tags.remove(tag);
        }
        for tag in &self.add_tags {
            updated.tags.insert(tag.clone());
        }
        updated
    }
}

/// Canonical `onixos.intent-recipe.v1` contract declaring a typed fleet-intent transform.
// r[impl derive.onixos.intent_contract]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OnixosIntentRecipeV1 {
    pub schema_version: String,
    pub recipe_id: String,
    pub selector: HostSelector,
    pub transform: HostTransformSpec,
    pub transform_digest: String,
    pub expected_min_hosts: usize,
    #[serde(default)]
    pub expected_max_hosts: Option<usize>,
    pub fail_on_empty_match: bool,
}

impl OnixosIntentRecipeV1 {
    /// Construct a validated recipe with its canonical lowercase 64-hex BLAKE3 `transform_digest`.
    pub fn new(
        recipe_id: impl Into<String>,
        selector: HostSelector,
        transform: HostTransformSpec,
        expected_min_hosts: usize,
        fail_on_empty_match: bool,
    ) -> Result<Self, IntentRecipeError> {
        let transform_digest = compute_transform_digest(&transform)?;
        let recipe = Self {
            schema_version: ONIXOS_INTENT_RECIPE_SCHEMA.to_string(),
            recipe_id: recipe_id.into(),
            selector,
            transform,
            transform_digest,
            expected_min_hosts,
            expected_max_hosts: None,
            fail_on_empty_match,
        };
        recipe.validate()?;
        Ok(recipe)
    }

    /// Attach an optional upper-bound blast-radius guard and re-validate bounds.
    pub fn with_expected_max_hosts(
        mut self,
        expected_max_hosts: usize,
    ) -> Result<Self, IntentRecipeError> {
        self.expected_max_hosts = Some(expected_max_hosts);
        self.validate()?;
        Ok(self)
    }

    /// Fail closed on invalid schema, non-canonical digests, malformed selectors/transforms, or bounds.
    pub fn validate(&self) -> Result<(), IntentRecipeError> {
        if self.schema_version != ONIXOS_INTENT_RECIPE_SCHEMA {
            return Err(IntentRecipeError::InvalidSchema {
                expected: ONIXOS_INTENT_RECIPE_SCHEMA,
                actual: self.schema_version.clone(),
            });
        }
        validate_recipe_id(&self.recipe_id)?;
        self.selector.validate()?;
        self.transform.validate()?;
        validate_lowercase_hex_64("transform_digest", &self.transform_digest)?;
        let actual_transform_digest = compute_transform_digest(&self.transform)?;
        if self.transform_digest != actual_transform_digest {
            return Err(IntentRecipeError::TransformDigestMismatch {
                expected: self.transform_digest.clone(),
                actual: actual_transform_digest,
            });
        }
        if let Some(expected_max) = self.expected_max_hosts
            && expected_max < self.expected_min_hosts
        {
            return Err(IntentRecipeError::InvalidHostBounds {
                expected_min: self.expected_min_hosts,
                expected_max,
            });
        }
        Ok(())
    }

    /// Compute the deterministic canonical BLAKE3 digest of this entire recipe.
    pub fn canonical_recipe_digest(&self) -> Result<String, IntentRecipeError> {
        self.validate()?;
        let mut hasher = blake3::Hasher::new();
        hasher.update(RECIPE_DIGEST_DOMAIN);
        hash_str(&mut hasher, &self.schema_version);
        hash_str(&mut hasher, &self.recipe_id);
        hash_str_set(&mut hasher, &self.selector.required_tags);
        hash_str_set(&mut hasher, &self.selector.excluded_tags);
        hash_str_set(&mut hasher, &self.selector.arches);
        hash_str_set(&mut hasher, &self.selector.roles);
        hash_str_set(&mut hasher, &self.selector.host_classes);
        hash_str_set(&mut hasher, &self.selector.backends);
        hash_str(&mut hasher, &self.transform_digest);
        hash_u64(&mut hasher, self.expected_min_hosts as u64);
        match self.expected_max_hosts {
            Some(max) => {
                hasher.update(&[1]);
                hash_u64(&mut hasher, max as u64);
            }
            None => {
                hasher.update(&[0]);
            }
        }
        hasher.update(&[u8::from(self.fail_on_empty_match)]);
        Ok(hasher.finalize().to_hex().to_string())
    }
}

/// Typed host record inside an offline OnixOS fleet inventory snapshot.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostRecord {
    pub host: String,
    pub arch: String,
    pub role: String,
    pub host_class: String,
    pub backend: String,
    #[serde(default)]
    pub tags: BTreeSet<String>,
    #[serde(default)]
    pub attributes: BTreeMap<String, String>,
}

impl HostRecord {
    /// Validate host fields and verify that `host_class` belongs to `known_host_classes`.
    pub fn validate(
        &self,
        known_host_classes: &BTreeSet<String>,
    ) -> Result<(), IntentRecipeError> {
        validate_token("host", &self.host)?;
        validate_token("arch", &self.arch)?;
        validate_token("role", &self.role)?;
        validate_token("host_class", &self.host_class)?;
        validate_token("backend", &self.backend)?;
        if !known_host_classes.contains(&self.host_class) {
            return Err(IntentRecipeError::UnknownHostClass {
                host: Some(self.host.clone()),
                host_class: self.host_class.clone(),
            });
        }
        if self.tags.len() > MAX_TAGS_PER_HOST {
            return Err(IntentRecipeError::MalformedTransform {
                detail: format!(
                    "host {} tag count {} exceeds maximum {MAX_TAGS_PER_HOST}",
                    self.host,
                    self.tags.len()
                ),
            });
        }
        for tag in &self.tags {
            validate_token("host.tags", tag)?;
        }
        if self.attributes.len() > MAX_ATTRS_PER_HOST {
            return Err(IntentRecipeError::MalformedTransform {
                detail: format!(
                    "host {} attribute count {} exceeds maximum {MAX_ATTRS_PER_HOST}",
                    self.host,
                    self.attributes.len()
                ),
            });
        }
        for (key, value) in &self.attributes {
            validate_attribute_key("host.attributes", key)?;
            validate_attribute_value("host.attributes", key, value)?;
        }
        Ok(())
    }

    /// Compute the deterministic canonical lowercase 64-hex BLAKE3 closure digest for this host state.
    pub fn closure_digest(&self) -> Result<String, IntentRecipeError> {
        validate_token("host", &self.host)?;
        validate_token("arch", &self.arch)?;
        validate_token("role", &self.role)?;
        validate_token("host_class", &self.host_class)?;
        validate_token("backend", &self.backend)?;
        for tag in &self.tags {
            validate_token("host.tags", tag)?;
        }
        for (key, value) in &self.attributes {
            validate_attribute_key("host.attributes", key)?;
            validate_attribute_value("host.attributes", key, value)?;
        }
        let mut hasher = blake3::Hasher::new();
        hasher.update(HOST_RECORD_CLOSURE_DOMAIN);
        hash_str(&mut hasher, &self.host);
        hash_str(&mut hasher, &self.arch);
        hash_str(&mut hasher, &self.role);
        hash_str(&mut hasher, &self.host_class);
        hash_str(&mut hasher, &self.backend);
        hash_str_set(&mut hasher, &self.tags);
        hash_str_map(&mut hasher, &self.attributes);
        Ok(hasher.finalize().to_hex().to_string())
    }
}

/// Offline snapshot of the trunk OnixOS host inventory used for sandboxed recipe replay.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostInventorySnapshot {
    pub schema_version: String,
    pub trunk_tree_id: String,
    pub known_host_classes: BTreeSet<String>,
    pub hosts: Vec<HostRecord>,
}

impl HostInventorySnapshot {
    /// Return the default canonical set of OnixOS host classes.
    #[must_use]
    pub fn standard_host_classes() -> BTreeSet<String> {
        STANDARD_HOST_CLASSES
            .iter()
            .map(|class| (*class).to_string())
            .collect()
    }

    /// Construct a new inventory snapshot using [`Self::standard_host_classes`].
    #[must_use]
    pub fn new(trunk_tree_id: impl Into<String>, hosts: Vec<HostRecord>) -> Self {
        Self {
            schema_version: HOST_INVENTORY_SNAPSHOT_SCHEMA.to_string(),
            trunk_tree_id: trunk_tree_id.into(),
            known_host_classes: Self::standard_host_classes(),
            hosts,
        }
    }

    /// Validate schema, trunk tree digest, host class registry, and unique valid host records.
    pub fn validate(&self) -> Result<(), IntentRecipeError> {
        if self.schema_version != HOST_INVENTORY_SNAPSHOT_SCHEMA {
            return Err(IntentRecipeError::InvalidSchema {
                expected: HOST_INVENTORY_SNAPSHOT_SCHEMA,
                actual: self.schema_version.clone(),
            });
        }
        validate_lowercase_hex_64("trunk_tree_id", &self.trunk_tree_id)?;
        if self.known_host_classes.is_empty() {
            return Err(IntentRecipeError::EmptyKnownHostClasses);
        }
        for class in &self.known_host_classes {
            validate_token("known_host_classes", class)?;
        }
        if self.hosts.is_empty() {
            return Err(IntentRecipeError::EmptyInventory);
        }
        if self.hosts.len() > MAX_HOSTS_PER_INVENTORY {
            return Err(IntentRecipeError::TooManyHosts {
                count: self.hosts.len(),
                max: MAX_HOSTS_PER_INVENTORY,
            });
        }
        let mut seen_hosts = BTreeSet::new();
        for host in &self.hosts {
            host.validate(&self.known_host_classes)?;
            if !seen_hosts.insert(host.host.as_str()) {
                return Err(IntentRecipeError::DuplicateHost {
                    host: host.host.clone(),
                });
            }
        }
        Ok(())
    }
}

/// Per-host result emitted by [`evaluate_fleet_intent_rebase`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostRebaseOutcome {
    pub host: String,
    pub matched: bool,
    pub mutated: bool,
    pub before_closure_digest: String,
    pub after_closure_digest: String,
    pub resulting_host: HostRecord,
}

/// Deterministic offline result of replaying an [`OnixosIntentRecipeV1`] across a [`HostInventorySnapshot`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FleetIntentRebasePlan {
    pub schema_version: String,
    pub recipe_id: String,
    pub trunk_tree_id: String,
    pub transform_digest: String,
    pub rebased_inventory_digest: String,
    pub matched_hosts: Vec<String>,
    pub skipped_hosts: Vec<String>,
    pub host_results: Vec<HostRebaseOutcome>,
}

impl FleetIntentRebasePlan {
    /// Look up the rebase outcome for a specific host by hostname.
    #[must_use]
    pub fn outcome_for(&self, host: &str) -> Option<&HostRebaseOutcome> {
        self.host_results.iter().find(|entry| entry.host == host)
    }

    /// Return the hostnames whose materialized state actually changed under the recipe.
    #[must_use]
    pub fn mutated_hosts(&self) -> Vec<&str> {
        self.host_results
            .iter()
            .filter(|entry| entry.mutated)
            .map(|entry| entry.host.as_str())
            .collect()
    }
}

/// Exhaustive error taxonomy for OnixOS fleet-intent recipes and offline rebase evaluation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IntentRecipeError {
    InvalidSchema {
        expected: &'static str,
        actual: String,
    },
    InvalidIdentifier {
        field: &'static str,
        value: String,
    },
    InvalidDigest {
        field: &'static str,
        value: String,
    },
    TransformDigestMismatch {
        expected: String,
        actual: String,
    },
    EmptySelector,
    MalformedSelector {
        detail: String,
    },
    EmptyTransform,
    MalformedTransform {
        detail: String,
    },
    InvalidHostBounds {
        expected_min: usize,
        expected_max: usize,
    },
    EmptyKnownHostClasses,
    EmptyInventory,
    TooManyHosts {
        count: usize,
        max: usize,
    },
    DuplicateHost {
        host: String,
    },
    UnknownHostClass {
        host: Option<String>,
        host_class: String,
    },
    EmptySelectorMatch {
        recipe_id: String,
    },
    SelectorDriftUnderMinHosts {
        recipe_id: String,
        matched: usize,
        expected_min: usize,
    },
    SelectorDriftOverMaxHosts {
        recipe_id: String,
        matched: usize,
        expected_max: usize,
    },
}

impl fmt::Display for IntentRecipeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSchema { expected, actual } => {
                write!(f, "invalid schema_version: expected {expected}, got {actual}")
            }
            Self::InvalidIdentifier { field, value } => {
                write!(f, "invalid identifier for {field}: {value:?}")
            }
            Self::InvalidDigest { field, value } => {
                write!(
                    f,
                    "invalid canonical lowercase 64-hex BLAKE3 digest for {field}: {value:?}"
                )
            }
            Self::TransformDigestMismatch { expected, actual } => {
                write!(
                    f,
                    "transform_digest mismatch: declared {expected}, computed {actual}"
                )
            }
            Self::EmptySelector => {
                write!(f, "host selector must specify at least one positive matcher")
            }
            Self::MalformedSelector { detail } => {
                write!(f, "malformed host selector: {detail}")
            }
            Self::EmptyTransform => {
                write!(f, "host transform must declare at least one mutation")
            }
            Self::MalformedTransform { detail } => {
                write!(f, "malformed host transform: {detail}")
            }
            Self::InvalidHostBounds {
                expected_min,
                expected_max,
            } => write!(
                f,
                "invalid host bounds: expected_max_hosts ({expected_max}) < expected_min_hosts ({expected_min})"
            ),
            Self::EmptyKnownHostClasses => {
                write!(f, "inventory known_host_classes must not be empty")
            }
            Self::EmptyInventory => write!(f, "host inventory snapshot must contain at least one host"),
            Self::TooManyHosts { count, max } => {
                write!(f, "host inventory count {count} exceeds maximum {max}")
            }
            Self::DuplicateHost { host } => {
                write!(f, "duplicate host entry in inventory: {host:?}")
            }
            Self::UnknownHostClass { host, host_class } => match host {
                Some(host_name) => write!(
                    f,
                    "host {host_name:?} declares unknown host_class {host_class:?}"
                ),
                None => write!(
                    f,
                    "selector references unknown host_class {host_class:?}"
                ),
            },
            Self::EmptySelectorMatch { recipe_id } => {
                write!(
                    f,
                    "selector drift: recipe {recipe_id:?} matched 0 hosts with fail_on_empty_match enabled"
                )
            }
            Self::SelectorDriftUnderMinHosts {
                recipe_id,
                matched,
                expected_min,
            } => write!(
                f,
                "selector drift: recipe {recipe_id:?} matched {matched} hosts, below expected_min_hosts {expected_min}"
            ),
            Self::SelectorDriftOverMaxHosts {
                recipe_id,
                matched,
                expected_max,
            } => write!(
                f,
                "selector drift: recipe {recipe_id:?} matched {matched} hosts, above expected_max_hosts {expected_max}"
            ),
        }
    }
}

impl std::error::Error for IntentRecipeError {}

/// Compute the canonical lowercase 64-hex BLAKE3 digest of a [`HostTransformSpec`].
pub fn compute_transform_digest(
    transform: &HostTransformSpec,
) -> Result<String, IntentRecipeError> {
    transform.validate()?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(TRANSFORM_DIGEST_DOMAIN);
    hash_str_map(&mut hasher, &transform.set_attributes);
    hash_str_set(&mut hasher, &transform.remove_attributes);
    hash_str_set(&mut hasher, &transform.add_tags);
    hash_str_set(&mut hasher, &transform.remove_tags);
    Ok(hasher.finalize().to_hex().to_string())
}

/// Purely offline, deterministic evaluator replaying an [`OnixosIntentRecipeV1`] across a
/// [`HostInventorySnapshot`] so newly added matching hosts automatically inherit rebased fleet
/// transforms without manual per-host edits.
// r[impl derive.onixos.intent_contract] r[impl derive.onixos.rebase_coverage]
pub fn evaluate_fleet_intent_rebase(
    recipe: &OnixosIntentRecipeV1,
    inventory: &HostInventorySnapshot,
) -> Result<FleetIntentRebasePlan, IntentRecipeError> {
    recipe.validate()?;
    inventory.validate()?;

    for selector_class in &recipe.selector.host_classes {
        if !inventory.known_host_classes.contains(selector_class) {
            return Err(IntentRecipeError::UnknownHostClass {
                host: None,
                host_class: selector_class.clone(),
            });
        }
    }

    let mut ordered_hosts: Vec<&HostRecord> = inventory.hosts.iter().collect();
    ordered_hosts.sort_by(|left, right| left.host.cmp(&right.host));

    let mut matched_hosts = Vec::new();
    let mut skipped_hosts = Vec::new();
    let mut host_results = Vec::with_capacity(ordered_hosts.len());

    for host in ordered_hosts {
        let before_closure_digest = host.closure_digest()?;
        let matched = recipe.selector.matches(host);
        let resulting_host = if matched {
            matched_hosts.push(host.host.clone());
            recipe.transform.apply(host)
        } else {
            skipped_hosts.push(host.host.clone());
            host.clone()
        };
        let after_closure_digest = resulting_host.closure_digest()?;
        let mutated = before_closure_digest != after_closure_digest;

        host_results.push(HostRebaseOutcome {
            host: host.host.clone(),
            matched,
            mutated,
            before_closure_digest,
            after_closure_digest,
            resulting_host,
        });
    }

    if matched_hosts.is_empty() && recipe.fail_on_empty_match {
        return Err(IntentRecipeError::EmptySelectorMatch {
            recipe_id: recipe.recipe_id.clone(),
        });
    }
    if matched_hosts.len() < recipe.expected_min_hosts {
        return Err(IntentRecipeError::SelectorDriftUnderMinHosts {
            recipe_id: recipe.recipe_id.clone(),
            matched: matched_hosts.len(),
            expected_min: recipe.expected_min_hosts,
        });
    }
    if let Some(expected_max) = recipe.expected_max_hosts
        && matched_hosts.len() > expected_max
    {
        return Err(IntentRecipeError::SelectorDriftOverMaxHosts {
            recipe_id: recipe.recipe_id.clone(),
            matched: matched_hosts.len(),
            expected_max,
        });
    }

    let mut plan_hasher = blake3::Hasher::new();
    plan_hasher.update(REBASED_INVENTORY_DOMAIN);
    hash_str(&mut plan_hasher, FLEET_INTENT_REBASE_PLAN_SCHEMA);
    hash_str(&mut plan_hasher, &recipe.recipe_id);
    hash_str(&mut plan_hasher, &inventory.trunk_tree_id);
    hash_str(&mut plan_hasher, &recipe.transform_digest);
    hash_u64(&mut plan_hasher, host_results.len() as u64);
    for outcome in &host_results {
        hash_str(&mut plan_hasher, &outcome.host);
        plan_hasher.update(&[u8::from(outcome.matched), u8::from(outcome.mutated)]);
        hash_str(&mut plan_hasher, &outcome.before_closure_digest);
        hash_str(&mut plan_hasher, &outcome.after_closure_digest);
    }
    let rebased_inventory_digest = plan_hasher.finalize().to_hex().to_string();

    Ok(FleetIntentRebasePlan {
        schema_version: FLEET_INTENT_REBASE_PLAN_SCHEMA.to_string(),
        recipe_id: recipe.recipe_id.clone(),
        trunk_tree_id: inventory.trunk_tree_id.clone(),
        transform_digest: recipe.transform_digest.clone(),
        rebased_inventory_digest,
        matched_hosts,
        skipped_hosts,
        host_results,
    })
}

fn validate_recipe_id(value: &str) -> Result<(), IntentRecipeError> {
    if value.is_empty()
        || value.len() > MAX_IDENTIFIER_BYTES
        || value.contains("..")
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/'))
        || value.starts_with('/')
        || value.ends_with('/')
    {
        return Err(IntentRecipeError::InvalidIdentifier {
            field: "recipe_id",
            value: value.to_string(),
        });
    }
    Ok(())
}

fn validate_token(field: &'static str, value: &str) -> Result<(), IntentRecipeError> {
    if value.is_empty()
        || value.len() > MAX_IDENTIFIER_BYTES
        || value.contains("..")
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(IntentRecipeError::InvalidIdentifier {
            field,
            value: value.to_string(),
        });
    }
    Ok(())
}

fn validate_attribute_key(field: &'static str, key: &str) -> Result<(), IntentRecipeError> {
    if key.is_empty()
        || key.len() > MAX_IDENTIFIER_BYTES
        || key.contains("..")
        || key.starts_with('.')
        || key.ends_with('.')
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
    {
        return Err(IntentRecipeError::InvalidIdentifier {
            field,
            value: key.to_string(),
        });
    }
    Ok(())
}

fn validate_attribute_value(
    field: &'static str,
    key: &str,
    value: &str,
) -> Result<(), IntentRecipeError> {
    if value.len() > MAX_ATTRIBUTE_VALUE_BYTES
        || value.bytes().any(|b| b == 0 || b.is_ascii_control())
    {
        return Err(IntentRecipeError::MalformedTransform {
            detail: format!("invalid attribute value for {field}[{key:?}]"),
        });
    }
    Ok(())
}

fn validate_lowercase_hex_64(field: &'static str, value: &str) -> Result<(), IntentRecipeError> {
    if value.len() != HEX_DIGEST_LEN
        || !value
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    {
        return Err(IntentRecipeError::InvalidDigest {
            field,
            value: value.to_string(),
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

    fn sample_tree_id(label: &str) -> String {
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

    fn sample_host(
        host: &str,
        arch: &str,
        role: &str,
        host_class: &str,
        tags: &[&str],
        attributes: &[(&str, &str)],
    ) -> HostRecord {
        HostRecord {
            host: host.to_string(),
            arch: arch.to_string(),
            role: role.to_string(),
            host_class: host_class.to_string(),
            backend: "mantle".to_string(),
            tags: set_of(tags),
            attributes: map_of(attributes),
        }
    }

    fn fleet_hardening_recipe(expected_min_hosts: usize) -> Result<OnixosIntentRecipeV1, String> {
        let selector = HostSelector {
            required_tags: set_of(&["fleet"]),
            arches: set_of(&["x86_64-linux"]),
            roles: set_of(&["builder"]),
            ..HostSelector::default()
        };
        let transform = HostTransformSpec {
            set_attributes: map_of(&[
                ("systemd.hardening", "strict"),
                ("kache.enabled", "true"),
            ]),
            add_tags: set_of(&["hardened"]),
            ..HostTransformSpec::default()
        };
        OnixosIntentRecipeV1::new(
            "fleet/systemd-hardening-v1",
            selector,
            transform,
            expected_min_hosts,
            true,
        )
        .map_err(|err| err.to_string())
    }

    #[test]
    fn newly_added_matching_host_inherits_rebased_fleet_transform_automatically()
    -> Result<(), String> {
        let recipe = fleet_hardening_recipe(3)?;

        let trunk_v1 = HostInventorySnapshot::new(
            sample_tree_id("trunk-v1"),
            vec![
                sample_host(
                    "aspen1",
                    "x86_64-linux",
                    "builder",
                    "aspen",
                    &["fleet", "hardened"],
                    &[("systemd.hardening", "strict"), ("kache.enabled", "true")],
                ),
                sample_host(
                    "aspen2",
                    "x86_64-linux",
                    "builder",
                    "aspen",
                    &["fleet", "hardened"],
                    &[("systemd.hardening", "strict"), ("kache.enabled", "true")],
                ),
                sample_host(
                    "aspen3",
                    "x86_64-linux",
                    "builder",
                    "aspen",
                    &["fleet", "hardened"],
                    &[("systemd.hardening", "strict"), ("kache.enabled", "true")],
                ),
                sample_host(
                    "spark-a0a0",
                    "aarch64-linux",
                    "gpu-worker",
                    "spark",
                    &["fleet", "spark"],
                    &[("systemd.hardening", "baseline")],
                ),
            ],
        );

        let plan_v1 = evaluate_fleet_intent_rebase(&recipe, &trunk_v1)
            .map_err(|err| err.to_string())?;
        assert_eq!(plan_v1.matched_hosts, vec!["aspen1", "aspen2", "aspen3"]);
        assert_eq!(plan_v1.skipped_hosts, vec!["spark-a0a0"]);
        assert!(plan_v1.mutated_hosts().is_empty());

        // Concurrently added host `aspen4` joins trunk with tag `"fleet"` and unhardened defaults.
        let mut trunk_v2 = trunk_v1;
        trunk_v2.trunk_tree_id = sample_tree_id("trunk-v2-with-aspen4");
        trunk_v2.hosts.push(sample_host(
            "aspen4",
            "x86_64-linux",
            "builder",
            "aspen",
            &["fleet"],
            &[("systemd.hardening", "baseline")],
        ));

        let plan_v2 = evaluate_fleet_intent_rebase(&recipe, &trunk_v2)
            .map_err(|err| err.to_string())?;
        assert_eq!(
            plan_v2.matched_hosts,
            vec!["aspen1", "aspen2", "aspen3", "aspen4"]
        );
        assert_eq!(plan_v2.skipped_hosts, vec!["spark-a0a0"]);
        assert_eq!(plan_v2.mutated_hosts(), vec!["aspen4"]);

        let Some(aspen4) = plan_v2.outcome_for("aspen4") else {
            return Err("missing outcome for aspen4".to_string());
        };
        assert!(aspen4.matched);
        assert!(aspen4.mutated);
        assert_ne!(aspen4.before_closure_digest, aspen4.after_closure_digest);
        assert_eq!(
            aspen4.resulting_host.attributes.get("systemd.hardening").map(String::as_str),
            Some("strict")
        );
        assert_eq!(
            aspen4.resulting_host.attributes.get("kache.enabled").map(String::as_str),
            Some("true")
        );
        assert!(aspen4.resulting_host.tags.contains("hardened"));

        // Existing already-hardened hosts keep identical closure digests.
        for unchanged in ["aspen1", "aspen2", "aspen3", "spark-a0a0"] {
            let Some(outcome) = plan_v2.outcome_for(unchanged) else {
                return Err(format!("missing outcome for {unchanged}"));
            };
            assert!(!outcome.mutated);
            assert_eq!(outcome.before_closure_digest, outcome.after_closure_digest);
        }

        // Reversed host ordering produces the exact same canonical plan digest.
        let mut reversed_v2 = trunk_v2;
        reversed_v2.hosts.reverse();
        let plan_v2_reversed = evaluate_fleet_intent_rebase(&recipe, &reversed_v2)
            .map_err(|err| err.to_string())?;
        assert_eq!(plan_v2, plan_v2_reversed);
        Ok(())
    }

    #[test]
    fn invalid_schema_digests_and_malformed_selectors_fail_closed() -> Result<(), String> {
        let base_recipe = fleet_hardening_recipe(1)?;
        let inventory = HostInventorySnapshot::new(
            sample_tree_id("trunk-base"),
            vec![sample_host(
                "aspen1",
                "x86_64-linux",
                "builder",
                "aspen",
                &["fleet"],
                &[],
            )],
        );

        let mut bad_schema = base_recipe.clone();
        bad_schema.schema_version = "onixos.intent-recipe.v999".to_string();
        assert_eq!(
            evaluate_fleet_intent_rebase(&bad_schema, &inventory),
            Err(IntentRecipeError::InvalidSchema {
                expected: ONIXOS_INTENT_RECIPE_SCHEMA,
                actual: "onixos.intent-recipe.v999".to_string(),
            })
        );

        let mut uppercase_digest = base_recipe.clone();
        uppercase_digest.transform_digest = uppercase_digest.transform_digest.to_uppercase();
        assert!(matches!(
            evaluate_fleet_intent_rebase(&uppercase_digest, &inventory),
            Err(IntentRecipeError::InvalidDigest {
                field: "transform_digest",
                ..
            })
        ));

        let mut tampered_transform = base_recipe.clone();
        tampered_transform
            .transform
            .set_attributes
            .insert("tampered.flag".to_string(), "1".to_string());
        assert!(matches!(
            evaluate_fleet_intent_rebase(&tampered_transform, &inventory),
            Err(IntentRecipeError::TransformDigestMismatch { .. })
        ));

        let mut empty_selector = base_recipe.clone();
        empty_selector.selector = HostSelector::default();
        assert_eq!(
            evaluate_fleet_intent_rebase(&empty_selector, &inventory),
            Err(IntentRecipeError::EmptySelector)
        );

        let mut contradictory_selector = base_recipe.clone();
        contradictory_selector.selector.excluded_tags = set_of(&["fleet"]);
        assert!(matches!(
            evaluate_fleet_intent_rebase(&contradictory_selector, &inventory),
            Err(IntentRecipeError::MalformedSelector { .. })
        ));

        let mut bad_trunk_digest = inventory;
        bad_trunk_digest.trunk_tree_id = "not-a-blake3-digest".to_string();
        assert!(matches!(
            evaluate_fleet_intent_rebase(&base_recipe, &bad_trunk_digest),
            Err(IntentRecipeError::InvalidDigest {
                field: "trunk_tree_id",
                ..
            })
        ));
        Ok(())
    }

    #[test]
    fn selector_drift_empty_match_bounds_and_unknown_host_class_fail_closed()
    -> Result<(), String> {
        let recipe = fleet_hardening_recipe(2)?;

        // 0 hosts match when fail_on_empty_match is set.
        let unmatched_inventory = HostInventorySnapshot::new(
            sample_tree_id("trunk-unmatched"),
            vec![sample_host(
                "spark-a0a0",
                "aarch64-linux",
                "gpu-worker",
                "spark",
                &["spark"],
                &[],
            )],
        );
        assert_eq!(
            evaluate_fleet_intent_rebase(&recipe, &unmatched_inventory),
            Err(IntentRecipeError::EmptySelectorMatch {
                recipe_id: "fleet/systemd-hardening-v1".to_string(),
            })
        );

        // 1 host matches, below expected_min_hosts = 2.
        let under_min_inventory = HostInventorySnapshot::new(
            sample_tree_id("trunk-under-min"),
            vec![sample_host(
                "aspen1",
                "x86_64-linux",
                "builder",
                "aspen",
                &["fleet"],
                &[],
            )],
        );
        assert_eq!(
            evaluate_fleet_intent_rebase(&recipe, &under_min_inventory),
            Err(IntentRecipeError::SelectorDriftUnderMinHosts {
                recipe_id: "fleet/systemd-hardening-v1".to_string(),
                matched: 1,
                expected_min: 2,
            })
        );

        // Exceeding expected_max_hosts fails closed.
        let bounded_recipe = fleet_hardening_recipe(1)?
            .with_expected_max_hosts(1)
            .map_err(|err| err.to_string())?;
        let over_max_inventory = HostInventorySnapshot::new(
            sample_tree_id("trunk-over-max"),
            vec![
                sample_host(
                    "aspen1",
                    "x86_64-linux",
                    "builder",
                    "aspen",
                    &["fleet"],
                    &[],
                ),
                sample_host(
                    "aspen2",
                    "x86_64-linux",
                    "builder",
                    "aspen",
                    &["fleet"],
                    &[],
                ),
            ],
        );
        assert_eq!(
            evaluate_fleet_intent_rebase(&bounded_recipe, &over_max_inventory),
            Err(IntentRecipeError::SelectorDriftOverMaxHosts {
                recipe_id: "fleet/systemd-hardening-v1".to_string(),
                matched: 2,
                expected_max: 1,
            })
        );

        // Unknown host class in inventory fails closed.
        let unknown_host_class_inventory = HostInventorySnapshot::new(
            sample_tree_id("trunk-unknown-host-class"),
            vec![sample_host(
                "mystery-node",
                "x86_64-linux",
                "builder",
                "mystery-appliance",
                &["fleet"],
                &[],
            )],
        );
        assert_eq!(
            evaluate_fleet_intent_rebase(&bounded_recipe, &unknown_host_class_inventory),
            Err(IntentRecipeError::UnknownHostClass {
                host: Some("mystery-node".to_string()),
                host_class: "mystery-appliance".to_string(),
            })
        );

        // Unknown host class in selector fails closed.
        let mut unknown_selector_class = fleet_hardening_recipe(1)?;
        unknown_selector_class.selector.host_classes = set_of(&["mystery-appliance"]);
        assert_eq!(
            evaluate_fleet_intent_rebase(&unknown_selector_class, &under_min_inventory),
            Err(IntentRecipeError::UnknownHostClass {
                host: None,
                host_class: "mystery-appliance".to_string(),
            })
        );

        // Duplicate host entries in inventory fail closed.
        let duplicate_inventory = HostInventorySnapshot::new(
            sample_tree_id("trunk-dup"),
            vec![
                sample_host(
                    "aspen1",
                    "x86_64-linux",
                    "builder",
                    "aspen",
                    &["fleet"],
                    &[],
                ),
                sample_host(
                    "aspen1",
                    "x86_64-linux",
                    "builder",
                    "aspen",
                    &["fleet"],
                    &[],
                ),
            ],
        );
        assert_eq!(
            evaluate_fleet_intent_rebase(&bounded_recipe, &duplicate_inventory),
            Err(IntentRecipeError::DuplicateHost {
                host: "aspen1".to_string(),
            })
        );
        Ok(())
    }

    #[test]
    fn recipe_json_roundtrip_and_canonical_digest_stability() -> Result<(), String> {
        let recipe = fleet_hardening_recipe(1)?;
        let digest_a = recipe
            .canonical_recipe_digest()
            .map_err(|err| err.to_string())?;
        let json = serde_json::to_string(&recipe).map_err(|err| err.to_string())?;
        let parsed: OnixosIntentRecipeV1 =
            serde_json::from_str(&json).map_err(|err| err.to_string())?;
        assert_eq!(recipe, parsed);
        let digest_b = parsed
            .canonical_recipe_digest()
            .map_err(|err| err.to_string())?;
        assert_eq!(digest_a, digest_b);
        assert_eq!(digest_a.len(), HEX_DIGEST_LEN);
        Ok(())
    }
}
