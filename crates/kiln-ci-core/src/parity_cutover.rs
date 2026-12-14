//! Pure `no_std + alloc` Phase 4 Buildbot shadow parity, single-writer cutover,
//! and legacy CI retirement verification.
//!
//! Shells own live Nix builds, GitHub/Gitea branch protection API calls,
//! SOPS/clan-vars secret revocations, `onix-deploy` invocations, and filesystem
//! GC-root symlinks. This module encodes the deterministic, fail-closed domain
//! invariants that govern Phase 4:
//!
//! - [`LegacyCiInventory`]: bounded, cross-checked inventory of active legacy
//!   Buildbot/nixbot builders, schedules, required contexts, cache writers,
//!   GC-root prefixes, deploy effects, credential scopes, consumers, and
//!   rollback owner.
//! - [`ShadowIsolationPolicy`] and [`ShadowParityComparator`]: strict shadow
//!   isolation (`kiln/ci-shadow`, isolated GC-root prefix, read-only cache,
//!   disabled production effects) and order/log-independent semantic parity
//!   verification that mints a sealed [`ShadowParityQualification`] witness.
//! - [`SingleWriterCutoverMachine`]: compile-time and state-machine single-writer
//!   authority transfer enforcing add-then-remove branch protection,
//!   revoke-before-grant writer authority, `onix-deploy` from `main`, and
//!   single-writer rollback.
//! - [`RetirementVerifier`]: verify-before-delete authorization for legacy GC
//!   roots and services while preserving `nix-daemon`, remote builders, and
//!   `kiln-adapter-nix`.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use serde::{Deserialize, Serialize};

use crate::types::{BLAKE3_HEX_BYTES, CoreResult, Diagnostic};

/// Default isolated status context used during shadow parity qualification.
pub const DEFAULT_SHADOW_CONTEXT: &str = "kiln/ci-shadow";
/// Default authoritative Kiln aggregate status context after cutover.
pub const DEFAULT_CUTOVER_CONTEXT: &str = "kiln/ci";
/// Default legacy Buildbot aggregate status context replaced during cutover.
pub const DEFAULT_LEGACY_CONTEXT: &str = "buildbot/nix-build";

/// Maximum builders recorded in one [`LegacyCiInventory`].
pub const MAX_INVENTORY_BUILDERS: usize = 64;
/// Maximum scheduled jobs recorded in one [`LegacyCiInventory`].
pub const MAX_INVENTORY_SCHEDULES: usize = 64;
/// Maximum required status contexts recorded in one [`LegacyCiInventory`].
pub const MAX_INVENTORY_CONTEXTS: usize = 64;
/// Maximum binary cache writers recorded in one [`LegacyCiInventory`].
pub const MAX_INVENTORY_CACHE_WRITERS: usize = 64;
/// Maximum legacy GC-root prefixes recorded in one [`LegacyCiInventory`].
pub const MAX_INVENTORY_GC_PREFIXES: usize = 64;
/// Maximum legacy deploy/automation effects recorded in one [`LegacyCiInventory`].
pub const MAX_INVENTORY_EFFECTS: usize = 64;
/// Maximum legacy credential scopes recorded in one [`LegacyCiInventory`].
pub const MAX_INVENTORY_CREDENTIALS: usize = 64;
/// Maximum downstream consumers recorded in one [`LegacyCiInventory`].
pub const MAX_INVENTORY_CONSUMERS: usize = 128;
/// Maximum Nix systems listed on a single builder entry.
pub const MAX_INVENTORY_SYSTEMS_PER_BUILDER: usize = 16;
/// Maximum scopes listed on a single credential entry.
pub const MAX_SCOPES_PER_CREDENTIAL: usize = 32;
/// Maximum byte length for canonical identifiers, names, and paths.
pub const MAX_IDENTIFIER_BYTES: usize = 256;
/// Maximum byte length for free-form rationale or diagnostic detail strings.
pub const MAX_DETAIL_BYTES: usize = 1_024;

/// Maximum evaluated attributes compared in one shadow parity run.
pub const MAX_PARITY_ATTRS: usize = 4_096;
/// Maximum dependencies listed per attribute observation.
pub const MAX_PARITY_DEPS_PER_ATTR: usize = 128;
/// Maximum retained objects compared in one shadow parity run.
pub const MAX_RETAINED_OBJECTS: usize = 4_096;
/// Maximum documented intentional divergences supplied to one comparison.
pub const MAX_EXPLAINED_DIVERGENCES: usize = 256;
/// Maximum runs evaluated together in one shadow qualification batch.
pub const MAX_PARITY_RUNS_PER_BATCH: usize = 64;
/// Maximum shadow drills attached to one qualification batch.
pub const MAX_SHADOW_DRILLS: usize = 32;

/// Maximum legacy credential scopes tracked in one cutover state machine.
pub const MAX_CUTOVER_SCOPES: usize = 64;
/// Maximum audit transitions recorded in one cutover state machine.
pub const MAX_CUTOVER_AUDIT_ENTRIES: usize = 128;

/// Maximum repositories verified in one retirement plan.
pub const MAX_RETIREMENT_REPOS: usize = 128;
/// Maximum replacement GC-root proofs verified in one retirement plan.
pub const MAX_RETIREMENT_ROOTS: usize = 4_096;
/// Maximum retirement actions authorized in one retirement plan.
pub const MAX_RETIREMENT_ACTIONS: usize = 256;

const NIX_STORE_PREFIX: &str = "/nix/store/";

const REQUIRED_SHADOW_CATEGORIES: [RunCategory; 6] = [
    RunCategory::PullRequest,
    RunCategory::DefaultBranch,
    RunCategory::Nightly,
    RunCategory::Failed,
    RunCategory::Cancelled,
    RunCategory::MultiArch,
];

const REQUIRED_SHADOW_DRILLS: [ShadowDrillKind; 4] = [
    ShadowDrillKind::CoordinatorRestart,
    ShadowDrillKind::GcDuringSwap,
    ShadowDrillKind::ForgeRateLimit,
    ShadowDrillKind::RollbackDrill,
];

fn reject(code: &str, field: &str, message: &str) -> Diagnostic {
    Diagnostic::new(code, field, message)
}

fn validate_bounded_text_field(
    value: &str,
    field: &str,
    max_bytes: usize,
    require_exact_trim: bool,
    code: &str,
    message: &str,
) -> CoreResult<()> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || (require_exact_trim && trimmed != value)
        || value.len() > max_bytes
        || value.chars().any(char::is_control)
    {
        return Err(reject(code, field, message));
    }
    Ok(())
}

fn validate_identifier(value: &str, field: &str) -> CoreResult<()> {
    validate_bounded_text_field(
        value,
        field,
        MAX_IDENTIFIER_BYTES,
        true,
        "invalid_identifier",
        "identifier must be non-empty, trimmed, within MAX_IDENTIFIER_BYTES, and free of control characters",
    )
}

fn validate_detail(value: &str, field: &str) -> CoreResult<()> {
    validate_bounded_text_field(
        value,
        field,
        MAX_DETAIL_BYTES,
        false,
        "invalid_detail",
        "detail text must be non-empty, within MAX_DETAIL_BYTES, and free of control characters",
    )
}

fn validate_absolute_path(path: &str, field: &str) -> CoreResult<()> {
    validate_identifier(path, field)?;
    if !path.starts_with('/') || path.contains('\\') {
        return Err(reject(
            "invalid_absolute_path",
            field,
            "path must be an absolute POSIX path without backslashes",
        ));
    }
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(reject(
            "root_path_forbidden",
            field,
            "bare filesystem root '/' is forbidden as a GC-root prefix",
        ));
    }
    if trimmed
        .split('/')
        .skip(1)
        .any(|segment| matches!(segment, "" | "." | ".."))
    {
        return Err(reject(
            "non_canonical_path",
            field,
            "path must not contain empty, '.' or '..' segments",
        ));
    }
    Ok(())
}

fn normalize_prefix(path: &str) -> &str {
    path.trim_end_matches('/')
}

fn path_within_prefix(path: &str, prefix: &str) -> bool {
    let norm_path = normalize_prefix(path);
    let norm_prefix = normalize_prefix(prefix);
    if norm_path == norm_prefix {
        return true;
    }
    match norm_path.strip_prefix(norm_prefix) {
        Some(rest) => rest.starts_with('/'),
        None => false,
    }
}

fn prefixes_overlap(lhs: &str, rhs: &str) -> bool {
    path_within_prefix(lhs, rhs) || path_within_prefix(rhs, lhs)
}

fn validate_blake3_hex(digest: &str, field: &str) -> CoreResult<()> {
    if digest.len() != BLAKE3_HEX_BYTES
        || !digest
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(reject(
            "invalid_blake3_digest",
            field,
            "receipt digest must be a 64-character lowercase hexadecimal BLAKE3 digest",
        ));
    }
    Ok(())
}

fn hash_str(hasher: &mut blake3::Hasher, tag: &str, value: &str) {
    hasher.update(tag.as_bytes());
    hasher.update(b":");
    hasher.update(&(value.len() as u64).to_le_bytes());
    hasher.update(value.as_bytes());
    hasher.update(b"\n");
}

fn hash_u64(hasher: &mut blake3::Hasher, tag: &str, value: u64) {
    hasher.update(tag.as_bytes());
    hasher.update(b":");
    hasher.update(&value.to_le_bytes());
    hasher.update(b"\n");
}

// ============================================================================
// 1. Legacy CI Inventory
// ============================================================================

/// Active legacy Buildbot/nixbot builder node and execution capacity.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LegacyBuilder {
    pub name: String,
    pub host: String,
    pub role: String,
    pub systems: Vec<String>,
    pub worker_slots: u16,
    pub eval_workers: u16,
}

/// Active legacy scheduled CI or effect trigger.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LegacySchedule {
    pub name: String,
    pub repository: String,
    pub schedule_expression: String,
    pub target: String,
}

/// Required branch-protection status context currently owned by legacy CI.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RequiredContextRecord {
    pub repository: String,
    pub branch: String,
    pub context_name: String,
}

/// Active binary cache writer or signing publisher associated with legacy CI.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LegacyCacheWriter {
    pub name: String,
    pub host: String,
    pub endpoint: String,
    pub signing_key_scope: String,
}

/// Legacy GC-root or retained build-output directory prefix on a host.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LegacyGcRootPrefix {
    pub host: String,
    pub prefix: String,
    pub owner_service: String,
}

/// Legacy deploy or repository-mutation effect (for example `flake-update`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LegacyDeployEffect {
    pub name: String,
    pub repository: String,
    pub trigger: String,
    pub credential_scope: String,
}

/// Credential or secret scope held by legacy CI services.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LegacyCredentialScope {
    pub name: String,
    pub host: String,
    pub secret_store: String,
    pub scopes: Vec<String>,
}

/// Designated operator responsible for cutover rollback decisions.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RollbackOwner {
    pub handle: String,
    pub escalation_channel: String,
}

/// Structured, bounded Phase 4 inventory of active legacy Buildbot/nixbot CI.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LegacyCiInventory {
    pub inventory_id: String,
    pub builders: Vec<LegacyBuilder>,
    pub schedules: Vec<LegacySchedule>,
    pub required_contexts: Vec<RequiredContextRecord>,
    pub cache_writers: Vec<LegacyCacheWriter>,
    pub gc_root_prefixes: Vec<LegacyGcRootPrefix>,
    pub deploy_effects: Vec<LegacyDeployEffect>,
    pub credential_scopes: Vec<LegacyCredentialScope>,
    pub consumers: Vec<String>,
    pub rollback_owner: RollbackOwner,
}

impl LegacyCiInventory {
    /// Validates completeness, bounds, uniqueness, canonical GC-root prefixes,
    /// and credential-scope referential integrity.
    ///
    /// # Errors
    /// Returns a [`Diagnostic`] if any required inventory category is empty,
    /// exceeds its named bound, contains duplicates, or references an
    /// undeclared credential scope.
    pub fn validate(&self) -> CoreResult<()> {
        validate_identifier(&self.inventory_id, "inventory.inventory_id")?;
        validate_identifier(
            &self.rollback_owner.handle,
            "inventory.rollback_owner.handle",
        )?;
        validate_identifier(
            &self.rollback_owner.escalation_channel,
            "inventory.rollback_owner.escalation_channel",
        )?;

        if self.builders.is_empty() || self.builders.len() > MAX_INVENTORY_BUILDERS {
            return Err(reject(
                "inventory_builders_bound",
                "inventory.builders",
                "builders must contain between 1 and MAX_INVENTORY_BUILDERS entries",
            ));
        }
        if self.schedules.len() > MAX_INVENTORY_SCHEDULES {
            return Err(reject(
                "inventory_schedules_bound",
                "inventory.schedules",
                "schedules exceeds MAX_INVENTORY_SCHEDULES",
            ));
        }
        if self.required_contexts.is_empty()
            || self.required_contexts.len() > MAX_INVENTORY_CONTEXTS
        {
            return Err(reject(
                "inventory_contexts_bound",
                "inventory.required_contexts",
                "required_contexts must contain between 1 and MAX_INVENTORY_CONTEXTS entries",
            ));
        }
        if self.cache_writers.len() > MAX_INVENTORY_CACHE_WRITERS {
            return Err(reject(
                "inventory_cache_writers_bound",
                "inventory.cache_writers",
                "cache_writers exceeds MAX_INVENTORY_CACHE_WRITERS",
            ));
        }
        if self.gc_root_prefixes.is_empty()
            || self.gc_root_prefixes.len() > MAX_INVENTORY_GC_PREFIXES
        {
            return Err(reject(
                "inventory_gc_prefixes_bound",
                "inventory.gc_root_prefixes",
                "gc_root_prefixes must contain between 1 and MAX_INVENTORY_GC_PREFIXES entries",
            ));
        }
        if self.deploy_effects.len() > MAX_INVENTORY_EFFECTS {
            return Err(reject(
                "inventory_effects_bound",
                "inventory.deploy_effects",
                "deploy_effects exceeds MAX_INVENTORY_EFFECTS",
            ));
        }
        if self.credential_scopes.is_empty()
            || self.credential_scopes.len() > MAX_INVENTORY_CREDENTIALS
        {
            return Err(reject(
                "inventory_credentials_bound",
                "inventory.credential_scopes",
                "credential_scopes must contain between 1 and MAX_INVENTORY_CREDENTIALS entries",
            ));
        }
        if self.consumers.len() > MAX_INVENTORY_CONSUMERS {
            return Err(reject(
                "inventory_consumers_bound",
                "inventory.consumers",
                "consumers exceeds MAX_INVENTORY_CONSUMERS",
            ));
        }

        let mut builder_names = BTreeSet::new();
        for builder in &self.builders {
            validate_identifier(&builder.name, "inventory.builders.name")?;
            validate_identifier(&builder.host, "inventory.builders.host")?;
            validate_identifier(&builder.role, "inventory.builders.role")?;
            if builder.worker_slots == 0 && builder.eval_workers == 0 {
                return Err(reject(
                    "inventory_builder_zero_capacity",
                    "inventory.builders",
                    "builder must declare positive worker_slots or eval_workers",
                ));
            }
            if builder.systems.is_empty()
                || builder.systems.len() > MAX_INVENTORY_SYSTEMS_PER_BUILDER
            {
                return Err(reject(
                    "inventory_builder_systems_bound",
                    "inventory.builders.systems",
                    "builder systems must be non-empty and within MAX_INVENTORY_SYSTEMS_PER_BUILDER",
                ));
            }
            let mut seen_systems = BTreeSet::new();
            for system in &builder.systems {
                validate_identifier(system, "inventory.builders.systems")?;
                if !seen_systems.insert(system.as_str()) {
                    return Err(reject(
                        "inventory_duplicate_system",
                        "inventory.builders.systems",
                        "duplicate system listed on builder",
                    ));
                }
            }
            if !builder_names.insert(builder.name.as_str()) {
                return Err(reject(
                    "inventory_duplicate_builder",
                    "inventory.builders.name",
                    "duplicate legacy builder name",
                ));
            }
        }

        let mut schedule_names = BTreeSet::new();
        for schedule in &self.schedules {
            validate_identifier(&schedule.name, "inventory.schedules.name")?;
            validate_identifier(&schedule.repository, "inventory.schedules.repository")?;
            validate_identifier(
                &schedule.schedule_expression,
                "inventory.schedules.schedule_expression",
            )?;
            validate_identifier(&schedule.target, "inventory.schedules.target")?;
            if !schedule_names.insert((schedule.repository.as_str(), schedule.name.as_str())) {
                return Err(reject(
                    "inventory_duplicate_schedule",
                    "inventory.schedules",
                    "duplicate schedule for repository",
                ));
            }
        }

        let mut context_keys = BTreeSet::new();
        for ctx in &self.required_contexts {
            validate_identifier(&ctx.repository, "inventory.required_contexts.repository")?;
            validate_identifier(&ctx.branch, "inventory.required_contexts.branch")?;
            validate_identifier(
                &ctx.context_name,
                "inventory.required_contexts.context_name",
            )?;
            if !context_keys.insert((
                ctx.repository.as_str(),
                ctx.branch.as_str(),
                ctx.context_name.as_str(),
            )) {
                return Err(reject(
                    "inventory_duplicate_context",
                    "inventory.required_contexts",
                    "duplicate required context record",
                ));
            }
        }

        let mut credential_names = BTreeSet::new();
        for cred in &self.credential_scopes {
            validate_identifier(&cred.name, "inventory.credential_scopes.name")?;
            validate_identifier(&cred.host, "inventory.credential_scopes.host")?;
            validate_identifier(
                &cred.secret_store,
                "inventory.credential_scopes.secret_store",
            )?;
            if cred.scopes.is_empty() || cred.scopes.len() > MAX_SCOPES_PER_CREDENTIAL {
                return Err(reject(
                    "inventory_credential_scopes_bound",
                    "inventory.credential_scopes.scopes",
                    "credential scopes must be non-empty and within MAX_SCOPES_PER_CREDENTIAL",
                ));
            }
            for scope in &cred.scopes {
                validate_identifier(scope, "inventory.credential_scopes.scopes")?;
            }
            if !credential_names.insert(cred.name.as_str()) {
                return Err(reject(
                    "inventory_duplicate_credential",
                    "inventory.credential_scopes.name",
                    "duplicate credential scope name",
                ));
            }
        }

        let mut cache_writer_names = BTreeSet::new();
        for writer in &self.cache_writers {
            validate_identifier(&writer.name, "inventory.cache_writers.name")?;
            validate_identifier(&writer.host, "inventory.cache_writers.host")?;
            validate_identifier(&writer.endpoint, "inventory.cache_writers.endpoint")?;
            validate_identifier(
                &writer.signing_key_scope,
                "inventory.cache_writers.signing_key_scope",
            )?;
            if !credential_names.contains(writer.signing_key_scope.as_str()) {
                return Err(reject(
                    "inventory_unknown_credential_scope",
                    "inventory.cache_writers.signing_key_scope",
                    "cache writer references an undeclared credential scope",
                ));
            }
            if !cache_writer_names.insert(writer.name.as_str()) {
                return Err(reject(
                    "inventory_duplicate_cache_writer",
                    "inventory.cache_writers.name",
                    "duplicate cache writer name",
                ));
            }
        }

        let mut gc_prefix_keys = BTreeSet::new();
        for gc_root in &self.gc_root_prefixes {
            validate_identifier(&gc_root.host, "inventory.gc_root_prefixes.host")?;
            validate_absolute_path(&gc_root.prefix, "inventory.gc_root_prefixes.prefix")?;
            validate_identifier(
                &gc_root.owner_service,
                "inventory.gc_root_prefixes.owner_service",
            )?;
            if !gc_prefix_keys.insert((gc_root.host.as_str(), normalize_prefix(&gc_root.prefix))) {
                return Err(reject(
                    "inventory_duplicate_gc_prefix",
                    "inventory.gc_root_prefixes",
                    "duplicate legacy GC-root prefix on host",
                ));
            }
        }

        let mut effect_names = BTreeSet::new();
        for effect in &self.deploy_effects {
            validate_identifier(&effect.name, "inventory.deploy_effects.name")?;
            validate_identifier(&effect.repository, "inventory.deploy_effects.repository")?;
            validate_identifier(&effect.trigger, "inventory.deploy_effects.trigger")?;
            validate_identifier(
                &effect.credential_scope,
                "inventory.deploy_effects.credential_scope",
            )?;
            if !credential_names.contains(effect.credential_scope.as_str()) {
                return Err(reject(
                    "inventory_unknown_credential_scope",
                    "inventory.deploy_effects.credential_scope",
                    "deploy effect references an undeclared credential scope",
                ));
            }
            if !effect_names.insert((effect.repository.as_str(), effect.name.as_str())) {
                return Err(reject(
                    "inventory_duplicate_effect",
                    "inventory.deploy_effects",
                    "duplicate deploy effect for repository",
                ));
            }
        }

        let mut seen_consumers = BTreeSet::new();
        for consumer in &self.consumers {
            validate_identifier(consumer, "inventory.consumers")?;
            if !seen_consumers.insert(consumer.as_str()) {
                return Err(reject(
                    "inventory_duplicate_consumer",
                    "inventory.consumers",
                    "duplicate consumer entry",
                ));
            }
        }

        Ok(())
    }

    /// Computes a deterministic, order-independent BLAKE3 digest over the
    /// validated inventory.
    ///
    /// # Errors
    /// Returns a [`Diagnostic`] if [`Self::validate`] fails.
    pub fn canonical_digest(&self) -> CoreResult<String> {
        self.validate()?;
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"kiln.phase4.legacy_ci_inventory.v1\n");
        hash_str(&mut hasher, "inventory_id", &self.inventory_id);
        hash_str(&mut hasher, "rollback_handle", &self.rollback_owner.handle);
        hash_str(
            &mut hasher,
            "rollback_channel",
            &self.rollback_owner.escalation_channel,
        );

        let mut builders = self.builders.clone();
        builders.sort_by(|lhs, rhs| lhs.name.cmp(&rhs.name));
        for builder in builders {
            hash_str(&mut hasher, "builder.name", &builder.name);
            hash_str(&mut hasher, "builder.host", &builder.host);
            hash_str(&mut hasher, "builder.role", &builder.role);
            hash_u64(
                &mut hasher,
                "builder.slots",
                u64::from(builder.worker_slots),
            );
            hash_u64(&mut hasher, "builder.eval", u64::from(builder.eval_workers));
            let mut systems = builder.systems;
            systems.sort();
            for system in systems {
                hash_str(&mut hasher, "builder.system", &system);
            }
        }

        let mut contexts = self.required_contexts.clone();
        contexts.sort_by(|lhs, rhs| {
            (&lhs.repository, &lhs.branch, &lhs.context_name).cmp(&(
                &rhs.repository,
                &rhs.branch,
                &rhs.context_name,
            ))
        });
        for ctx in contexts {
            hash_str(&mut hasher, "ctx.repo", &ctx.repository);
            hash_str(&mut hasher, "ctx.branch", &ctx.branch);
            hash_str(&mut hasher, "ctx.name", &ctx.context_name);
        }

        let mut writers = self.cache_writers.clone();
        writers.sort_by(|lhs, rhs| lhs.name.cmp(&rhs.name));
        for writer in writers {
            hash_str(&mut hasher, "cache.name", &writer.name);
            hash_str(&mut hasher, "cache.host", &writer.host);
            hash_str(&mut hasher, "cache.endpoint", &writer.endpoint);
            hash_str(&mut hasher, "cache.scope", &writer.signing_key_scope);
        }

        let mut prefixes = self.gc_root_prefixes.clone();
        prefixes.sort_by(|lhs, rhs| (&lhs.host, &lhs.prefix).cmp(&(&rhs.host, &rhs.prefix)));
        for gc_root in prefixes {
            hash_str(&mut hasher, "gc.host", &gc_root.host);
            hash_str(&mut hasher, "gc.prefix", normalize_prefix(&gc_root.prefix));
            hash_str(&mut hasher, "gc.owner", &gc_root.owner_service);
        }

        let mut effects = self.deploy_effects.clone();
        effects.sort_by(|lhs, rhs| (&lhs.repository, &lhs.name).cmp(&(&rhs.repository, &rhs.name)));
        for effect in effects {
            hash_str(&mut hasher, "effect.repo", &effect.repository);
            hash_str(&mut hasher, "effect.name", &effect.name);
            hash_str(&mut hasher, "effect.trigger", &effect.trigger);
            hash_str(&mut hasher, "effect.scope", &effect.credential_scope);
        }

        let mut creds = self.credential_scopes.clone();
        creds.sort_by(|lhs, rhs| lhs.name.cmp(&rhs.name));
        for cred in creds {
            hash_str(&mut hasher, "cred.name", &cred.name);
            hash_str(&mut hasher, "cred.host", &cred.host);
            hash_str(&mut hasher, "cred.store", &cred.secret_store);
            let mut scopes = cred.scopes;
            scopes.sort();
            for scope in scopes {
                hash_str(&mut hasher, "cred.scope", &scope);
            }
        }

        let mut consumers = self.consumers.clone();
        consumers.sort();
        for consumer in consumers {
            hash_str(&mut hasher, "consumer", &consumer);
        }

        Ok(hasher.finalize().to_hex().to_string())
    }
}

// ============================================================================
// 2. Shadow Isolation Policy & Parity Comparator
// ============================================================================

/// Binary cache access mode configured for shadow evaluation/realization.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShadowCacheAccess {
    ReadOnly,
    ReadWrite,
}

/// Production effect execution setting configured for shadow mode.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShadowEffectsPolicy {
    Disabled,
    Enabled,
}

/// Isolation guardrails required before any Kiln shadow run may execute or be
/// compared against Buildbot.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ShadowIsolationPolicy {
    pub shadow_context: String,
    pub legacy_context: String,
    pub production_context: String,
    pub shadow_gc_root_prefix: String,
    pub legacy_gc_root_prefixes: Vec<String>,
    pub production_gc_root_prefix: String,
    pub cache_access: ShadowCacheAccess,
    pub production_effects: ShadowEffectsPolicy,
}

/// Side-effect attempt emitted by a shadow run (any occurrence fails closed).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ShadowSideEffectKind {
    BinaryCacheWrite { endpoint: String },
    ProductionStatusContext { context: String },
    ProductionEffectExecution { effect_name: String },
    NonShadowGcRootMutation { path: String },
}

/// Recorded shadow side-effect attempt.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ShadowSideEffectAttempt {
    pub kind: ShadowSideEffectKind,
    pub detail: String,
}

impl ShadowIsolationPolicy {
    /// Reviewed isolated policy: `kiln/ci-shadow` beside the production
    /// `kiln/ci` and legacy `buildbot/nix-build` contexts, read-only cache,
    /// production effects disabled, and shadow GC roots disjoint from both.
    #[must_use]
    pub fn reviewed_default() -> Self {
        Self {
            shadow_context: DEFAULT_SHADOW_CONTEXT.to_string(),
            legacy_context: DEFAULT_LEGACY_CONTEXT.to_string(),
            production_context: DEFAULT_CUTOVER_CONTEXT.to_string(),
            shadow_gc_root_prefix: "/nix/var/nix/gcroots/kiln-shadow".to_string(),
            legacy_gc_root_prefixes: alloc::vec![
                "/var/www/buildbot/nix-outputs".to_string(),
                "/nix/var/nix/gcroots/per-user/buildbot".to_string(),
            ],
            production_gc_root_prefix: "/nix/var/nix/gcroots/kiln".to_string(),
            cache_access: ShadowCacheAccess::ReadOnly,
            production_effects: ShadowEffectsPolicy::Disabled,
        }
    }

    /// Validates strict shadow isolation:
    /// - isolated status context distinct from both legacy and production contexts;
    /// - isolated GC-root prefix non-overlapping with all legacy and production prefixes;
    /// - strictly read-only binary cache access;
    /// - strictly disabled production effects.
    ///
    /// # Errors
    /// Returns a [`Diagnostic`] if any isolation boundary is violated.
    pub fn validate(&self) -> CoreResult<()> {
        validate_identifier(&self.shadow_context, "shadow_policy.shadow_context")?;
        validate_identifier(&self.legacy_context, "shadow_policy.legacy_context")?;
        validate_identifier(&self.production_context, "shadow_policy.production_context")?;
        validate_absolute_path(
            &self.shadow_gc_root_prefix,
            "shadow_policy.shadow_gc_root_prefix",
        )?;
        validate_absolute_path(
            &self.production_gc_root_prefix,
            "shadow_policy.production_gc_root_prefix",
        )?;

        if self.shadow_context == self.legacy_context {
            return Err(reject(
                "shadow_context_collides_legacy",
                "shadow_policy.shadow_context",
                "shadow status context must not collide with legacy required context",
            ));
        }
        if self.shadow_context == self.production_context {
            return Err(reject(
                "shadow_context_collides_production",
                "shadow_policy.shadow_context",
                "shadow status context must not collide with production Kiln context",
            ));
        }
        if self.legacy_context == self.production_context {
            return Err(reject(
                "legacy_context_collides_production",
                "shadow_policy.production_context",
                "production Kiln context must be distinct from legacy context",
            ));
        }

        if self.legacy_gc_root_prefixes.is_empty()
            || self.legacy_gc_root_prefixes.len() > MAX_INVENTORY_GC_PREFIXES
        {
            return Err(reject(
                "shadow_legacy_prefixes_bound",
                "shadow_policy.legacy_gc_root_prefixes",
                "legacy_gc_root_prefixes must contain between 1 and MAX_INVENTORY_GC_PREFIXES entries",
            ));
        }
        if prefixes_overlap(&self.shadow_gc_root_prefix, &self.production_gc_root_prefix) {
            return Err(reject(
                "shadow_gc_prefix_collides_production",
                "shadow_policy.shadow_gc_root_prefix",
                "shadow GC-root prefix must not overlap with production Kiln GC-root prefix",
            ));
        }
        for legacy_prefix in &self.legacy_gc_root_prefixes {
            validate_absolute_path(legacy_prefix, "shadow_policy.legacy_gc_root_prefixes")?;
            if prefixes_overlap(&self.shadow_gc_root_prefix, legacy_prefix) {
                return Err(reject(
                    "shadow_gc_prefix_collides_legacy",
                    "shadow_policy.shadow_gc_root_prefix",
                    "shadow GC-root prefix must not overlap with any legacy GC-root prefix",
                ));
            }
        }

        match self.cache_access {
            ShadowCacheAccess::ReadOnly => {}
            ShadowCacheAccess::ReadWrite => {
                return Err(reject(
                    "shadow_cache_write_forbidden",
                    "shadow_policy.cache_access",
                    "shadow mode MUST enforce read-only binary cache access",
                ));
            }
        }

        match self.production_effects {
            ShadowEffectsPolicy::Disabled => {}
            ShadowEffectsPolicy::Enabled => {
                return Err(reject(
                    "shadow_effects_forbidden",
                    "shadow_policy.production_effects",
                    "shadow mode MUST disable production deploy/automation effects",
                ));
            }
        }

        Ok(())
    }

    /// Rejects any shadow side-effect attempt before external execution.
    ///
    /// # Errors
    /// Always returns a [`Diagnostic`] describing the forbidden shadow side effect.
    pub fn deny_side_effect(&self, attempt: &ShadowSideEffectAttempt) -> CoreResult<()> {
        let (code, field, msg) = match &attempt.kind {
            ShadowSideEffectKind::BinaryCacheWrite { endpoint } => (
                "shadow_side_effect_cache_write",
                "shadow.side_effect.cache_write",
                format!(
                    "shadow run attempted forbidden binary cache write to '{endpoint}' (policy requires read-only)"
                ),
            ),
            ShadowSideEffectKind::ProductionStatusContext { context } => (
                "shadow_side_effect_status_context",
                "shadow.side_effect.status_context",
                format!(
                    "shadow run attempted forbidden status publish to '{context}' (only '{}' is isolated)",
                    self.shadow_context
                ),
            ),
            ShadowSideEffectKind::ProductionEffectExecution { effect_name } => (
                "shadow_side_effect_production_effect",
                "shadow.side_effect.production_effect",
                format!(
                    "shadow run attempted forbidden production effect '{effect_name}' while effects are disabled"
                ),
            ),
            ShadowSideEffectKind::NonShadowGcRootMutation { path } => (
                "shadow_side_effect_gc_root",
                "shadow.side_effect.gc_root",
                format!(
                    "shadow run attempted forbidden GC-root mutation at '{path}' outside '{}'",
                    self.shadow_gc_root_prefix
                ),
            ),
        };
        Err(reject(code, field, &msg))
    }
}

/// Representative run category required by `r[kiln.ci.shadow.parity]`.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunCategory {
    PullRequest,
    DefaultBranch,
    Nightly,
    Failed,
    Cancelled,
    MultiArch,
}

impl RunCategory {
    #[must_use]
    const fn as_str(self) -> &'static str {
        match self {
            Self::PullRequest => "pull_request",
            Self::DefaultBranch => "default_branch",
            Self::Nightly => "nightly",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::MultiArch => "multi_arch",
        }
    }
}

/// Semantic outcome classification of one evaluated/built attribute.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttrOutcomeKind {
    Passed,
    Failed,
    EvalError,
    Skipped,
    Cancelled,
    DependencyFailed,
}

impl AttrOutcomeKind {
    #[must_use]
    const fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::EvalError => "eval_error",
            Self::Skipped => "skipped",
            Self::Cancelled => "cancelled",
            Self::DependencyFailed => "dependency_failed",
        }
    }
}

/// Observed outcome of one dependency of an attribute.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DependencyOutcome {
    pub dep_attr: String,
    pub outcome: AttrOutcomeKind,
}

/// Recorded semantic outcome for one `(attr_path, system)` row.
///
/// `finish_sequence` and `raw_log_excerpt` are recorded for diagnostics but are
/// explicitly ignored by [`ShadowParityComparator`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AttributeObservation {
    pub attr_path: String,
    pub system: String,
    pub outcome: AttrOutcomeKind,
    pub dependencies: Vec<DependencyOutcome>,
    pub finish_sequence: u64,
    pub raw_log_excerpt: String,
}

/// Aggregate gate verdict produced for a revision.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AggregateGateDecision {
    Green,
    Red,
    Cancelled,
}

impl AggregateGateDecision {
    #[must_use]
    const fn as_str(self) -> &'static str {
        match self {
            Self::Green => "green",
            Self::Red => "red",
            Self::Cancelled => "cancelled",
        }
    }
}

/// Complete CI run observation for one immutable revision from either legacy
/// Buildbot/nixbot or shadow Kiln.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CiRunObservation {
    pub repository: String,
    pub revision_id: String,
    pub category: RunCategory,
    pub status_context: String,
    pub gc_root_prefix: String,
    pub aggregate_decision: AggregateGateDecision,
    pub attributes: Vec<AttributeObservation>,
    pub retained_objects: Vec<String>,
    pub side_effect_attempts: Vec<ShadowSideEffectAttempt>,
}

/// Documented intentional divergence (for example a legacy Buildbot bug fixed
/// by Kiln's fail-closed evaluator).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ExplainedDivergence {
    pub repository: String,
    pub revision_id: String,
    pub attr_key: Option<(String, String)>,
    pub divergence_code: String,
    pub rationale: String,
}

/// Specific semantic divergence detected between legacy Buildbot and shadow Kiln.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ParityDivergenceKind {
    MissingInShadow {
        attr_path: String,
        system: String,
    },
    UnexpectedInShadow {
        attr_path: String,
        system: String,
    },
    AttributeOutcomeMismatch {
        attr_path: String,
        system: String,
        legacy: AttrOutcomeKind,
        shadow: AttrOutcomeKind,
    },
    DependencyOutcomeMismatch {
        attr_path: String,
        system: String,
        dep_attr: String,
        legacy: Option<AttrOutcomeKind>,
        shadow: Option<AttrOutcomeKind>,
    },
    RetainedObjectMissingInShadow {
        object: String,
    },
    RetainedObjectUnexpectedInShadow {
        object: String,
    },
    AggregateDecisionMismatch {
        legacy: AggregateGateDecision,
        shadow: AggregateGateDecision,
    },
}

/// One detected semantic parity divergence and optional documented explanation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ParityDivergence {
    pub code: String,
    pub kind: ParityDivergenceKind,
    pub explained_by: Option<String>,
}

/// Deterministic report produced by comparing one legacy run against one shadow
/// Kiln run on the exact same immutable revision.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ShadowParityReport {
    pub repository: String,
    pub revision_id: String,
    pub category: RunCategory,
    pub compared_attributes: usize,
    pub compared_retained_objects: usize,
    pub divergences: Vec<ParityDivergence>,
    pub unexplained_count: usize,
    pub passed: bool,
    pub receipt_blake3: String,
}

/// Operational resilience drill required before granting cutover readiness.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShadowDrillKind {
    CoordinatorRestart,
    GcDuringSwap,
    ForgeRateLimit,
    RollbackDrill,
}

impl ShadowDrillKind {
    #[must_use]
    const fn as_str(self) -> &'static str {
        match self {
            Self::CoordinatorRestart => "coordinator_restart",
            Self::GcDuringSwap => "gc_during_swap",
            Self::ForgeRateLimit => "forge_rate_limit",
            Self::RollbackDrill => "rollback_drill",
        }
    }
}

/// Recorded evidence from running one operational shadow drill.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ShadowDrillEvidence {
    pub kind: ShadowDrillKind,
    pub passed: bool,
    pub receipt_blake3: String,
}

/// Sealed proof that shadow parity passed across all required run categories
/// and operational drills with zero unexplained divergence and zero shadow side
/// effects.
///
/// Intentionally does NOT implement `Deserialize`: the only way to construct
/// this witness is through [`ShadowParityComparator::qualify_batch`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShadowParityQualification {
    batch_receipt_blake3: String,
    report_count: usize,
    drills_verified: usize,
    _sealed: (),
}

impl ShadowParityQualification {
    /// Deterministic BLAKE3 digest sealing the qualified shadow batch and drills.
    #[must_use]
    pub fn batch_receipt_blake3(&self) -> &str {
        &self.batch_receipt_blake3
    }

    /// Number of compared revision runs included in this qualification.
    #[must_use]
    pub const fn report_count(&self) -> usize {
        self.report_count
    }

    /// Number of operational drills verified in this qualification.
    #[must_use]
    pub const fn drills_verified(&self) -> usize {
        self.drills_verified
    }
}

/// Pure semantic parity comparator enforcing [`ShadowIsolationPolicy`] and
/// zero-unexplained-divergence gating.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShadowParityComparator {
    policy: ShadowIsolationPolicy,
}

type NormalizedAttrs =
    BTreeMap<(String, String), (AttrOutcomeKind, BTreeMap<String, AttrOutcomeKind>)>;

impl ShadowParityComparator {
    /// Constructs a comparator after validating strict shadow isolation.
    ///
    /// # Errors
    /// Returns a [`Diagnostic`] if [`ShadowIsolationPolicy::validate`] fails.
    pub fn new(policy: ShadowIsolationPolicy) -> CoreResult<Self> {
        policy.validate()?;
        Ok(Self { policy })
    }

    /// Returns the validated shadow isolation policy.
    #[must_use]
    pub const fn policy(&self) -> &ShadowIsolationPolicy {
        &self.policy
    }

    /// Compares one legacy Buildbot run against one shadow Kiln run on the
    /// exact same immutable revision.
    ///
    /// Raw log text (`raw_log_excerpt`) and finish ordering (`finish_sequence`)
    /// are explicitly ignored. Any shadow isolation breach or side-effect
    /// attempt fails closed immediately with `Err`.
    ///
    /// # Errors
    /// Returns a [`Diagnostic`] if the two runs do not share repository,
    /// revision, and category, if shadow isolation is violated, if any shadow
    /// side-effect attempt is present, or if inputs exceed named bounds.
    pub fn compare_run(
        &self,
        legacy: &CiRunObservation,
        shadow: &CiRunObservation,
        explained: &[ExplainedDivergence],
    ) -> CoreResult<ShadowParityReport> {
        validate_identifier(&legacy.repository, "legacy.repository")?;
        validate_identifier(&legacy.revision_id, "legacy.revision_id")?;
        validate_identifier(&shadow.repository, "shadow.repository")?;
        validate_identifier(&shadow.revision_id, "shadow.revision_id")?;
        validate_identifier(&legacy.status_context, "legacy.status_context")?;
        validate_identifier(&shadow.status_context, "shadow.status_context")?;
        validate_absolute_path(&legacy.gc_root_prefix, "legacy.gc_root_prefix")?;
        validate_absolute_path(&shadow.gc_root_prefix, "shadow.gc_root_prefix")?;

        if legacy.repository != shadow.repository {
            return Err(reject(
                "parity_repository_mismatch",
                "shadow.repository",
                "shadow comparison requires identical repository identities",
            ));
        }
        if legacy.revision_id != shadow.revision_id {
            return Err(reject(
                "parity_revision_mismatch",
                "shadow.revision_id",
                "shadow comparison requires identical immutable revision identities",
            ));
        }
        if legacy.category != shadow.category {
            return Err(reject(
                "parity_category_mismatch",
                "shadow.category",
                "shadow comparison requires matching run categories",
            ));
        }
        if legacy.status_context != self.policy.legacy_context {
            return Err(reject(
                "legacy_context_mismatch",
                "legacy.status_context",
                "legacy run status context does not match policy legacy_context",
            ));
        }
        if shadow.status_context != self.policy.shadow_context {
            return Err(reject(
                "shadow_context_violation",
                "shadow.status_context",
                "shadow run status context does not match isolated shadow_context",
            ));
        }
        if normalize_prefix(&shadow.gc_root_prefix)
            != normalize_prefix(&self.policy.shadow_gc_root_prefix)
        {
            return Err(reject(
                "shadow_gc_prefix_violation",
                "shadow.gc_root_prefix",
                "shadow run GC-root prefix does not match isolated shadow_gc_root_prefix",
            ));
        }
        if let Some(first_attempt) = shadow.side_effect_attempts.first() {
            self.policy.deny_side_effect(first_attempt)?;
        }

        if explained.len() > MAX_EXPLAINED_DIVERGENCES {
            return Err(reject(
                "explained_divergences_bound",
                "explained",
                "explained divergences exceed MAX_EXPLAINED_DIVERGENCES",
            ));
        }
        for exp in explained {
            validate_identifier(&exp.repository, "explained.repository")?;
            validate_identifier(&exp.revision_id, "explained.revision_id")?;
            validate_identifier(&exp.divergence_code, "explained.divergence_code")?;
            validate_detail(&exp.rationale, "explained.rationale")?;
        }

        let legacy_attrs = normalize_attributes(&legacy.attributes, "legacy.attributes")?;
        let shadow_attrs = normalize_attributes(&shadow.attributes, "shadow.attributes")?;
        let legacy_retained =
            normalize_retained(&legacy.retained_objects, "legacy.retained_objects")?;
        let shadow_retained =
            normalize_retained(&shadow.retained_objects, "shadow.retained_objects")?;

        let mut divergences = Vec::new();

        for (key, (legacy_outcome, legacy_deps)) in &legacy_attrs {
            match shadow_attrs.get(key) {
                None => {
                    push_divergence(
                        &mut divergences,
                        &legacy.repository,
                        &legacy.revision_id,
                        Some(key),
                        "missing_in_shadow",
                        ParityDivergenceKind::MissingInShadow {
                            attr_path: key.0.clone(),
                            system: key.1.clone(),
                        },
                        explained,
                    );
                }
                Some((shadow_outcome, shadow_deps)) => {
                    if legacy_outcome != shadow_outcome {
                        push_divergence(
                            &mut divergences,
                            &legacy.repository,
                            &legacy.revision_id,
                            Some(key),
                            "attribute_outcome_mismatch",
                            ParityDivergenceKind::AttributeOutcomeMismatch {
                                attr_path: key.0.clone(),
                                system: key.1.clone(),
                                legacy: *legacy_outcome,
                                shadow: *shadow_outcome,
                            },
                            explained,
                        );
                    }
                    let mut all_deps: BTreeSet<&str> = BTreeSet::new();
                    for dep in legacy_deps.keys() {
                        all_deps.insert(dep.as_str());
                    }
                    for dep in shadow_deps.keys() {
                        all_deps.insert(dep.as_str());
                    }
                    for dep in all_deps {
                        let legacy_dep = legacy_deps.get(dep).copied();
                        let shadow_dep = shadow_deps.get(dep).copied();
                        if legacy_dep != shadow_dep {
                            push_divergence(
                                &mut divergences,
                                &legacy.repository,
                                &legacy.revision_id,
                                Some(key),
                                "dependency_outcome_mismatch",
                                ParityDivergenceKind::DependencyOutcomeMismatch {
                                    attr_path: key.0.clone(),
                                    system: key.1.clone(),
                                    dep_attr: dep.to_string(),
                                    legacy: legacy_dep,
                                    shadow: shadow_dep,
                                },
                                explained,
                            );
                        }
                    }
                }
            }
        }

        for key in shadow_attrs.keys() {
            if !legacy_attrs.contains_key(key) {
                push_divergence(
                    &mut divergences,
                    &legacy.repository,
                    &legacy.revision_id,
                    Some(key),
                    "unexpected_in_shadow",
                    ParityDivergenceKind::UnexpectedInShadow {
                        attr_path: key.0.clone(),
                        system: key.1.clone(),
                    },
                    explained,
                );
            }
        }

        for obj in &legacy_retained {
            if !shadow_retained.contains(obj) {
                push_divergence(
                    &mut divergences,
                    &legacy.repository,
                    &legacy.revision_id,
                    None,
                    "retained_object_missing_in_shadow",
                    ParityDivergenceKind::RetainedObjectMissingInShadow {
                        object: obj.clone(),
                    },
                    explained,
                );
            }
        }
        for obj in &shadow_retained {
            if !legacy_retained.contains(obj) {
                push_divergence(
                    &mut divergences,
                    &legacy.repository,
                    &legacy.revision_id,
                    None,
                    "retained_object_unexpected_in_shadow",
                    ParityDivergenceKind::RetainedObjectUnexpectedInShadow {
                        object: obj.clone(),
                    },
                    explained,
                );
            }
        }

        if legacy.aggregate_decision != shadow.aggregate_decision {
            push_divergence(
                &mut divergences,
                &legacy.repository,
                &legacy.revision_id,
                None,
                "aggregate_decision_mismatch",
                ParityDivergenceKind::AggregateDecisionMismatch {
                    legacy: legacy.aggregate_decision,
                    shadow: shadow.aggregate_decision,
                },
                explained,
            );
        }

        let unexplained_count = divergences
            .iter()
            .filter(|div| div.explained_by.is_none())
            .count();
        let passed = unexplained_count == 0;

        let mut all_attr_keys: BTreeSet<&(String, String)> = BTreeSet::new();
        for key in legacy_attrs.keys() {
            all_attr_keys.insert(key);
        }
        for key in shadow_attrs.keys() {
            all_attr_keys.insert(key);
        }

        let mut all_retained: BTreeSet<&str> = BTreeSet::new();
        for obj in &legacy_retained {
            all_retained.insert(obj.as_str());
        }
        for obj in &shadow_retained {
            all_retained.insert(obj.as_str());
        }

        let receipt_blake3 = compute_parity_receipt(&ParityReceiptInput {
            repository: &legacy.repository,
            revision_id: &legacy.revision_id,
            category: legacy.category,
            legacy_decision: legacy.aggregate_decision,
            shadow_decision: shadow.aggregate_decision,
            legacy_attrs: &legacy_attrs,
            shadow_attrs: &shadow_attrs,
            legacy_retained: &legacy_retained,
            shadow_retained: &shadow_retained,
            divergences: &divergences,
        });

        Ok(ShadowParityReport {
            repository: legacy.repository.clone(),
            revision_id: legacy.revision_id.clone(),
            category: legacy.category,
            compared_attributes: all_attr_keys.len(),
            compared_retained_objects: all_retained.len(),
            divergences,
            unexplained_count,
            passed,
            receipt_blake3,
        })
    }

    /// Fail-closed wrapper over [`Self::compare_run`] returning `Err` whenever
    /// any unexplained divergence remains.
    ///
    /// # Errors
    /// Returns a [`Diagnostic`] on isolation violation, invalid input, or any
    /// unexplained semantic divergence.
    pub fn verify_run_parity(
        &self,
        legacy: &CiRunObservation,
        shadow: &CiRunObservation,
        explained: &[ExplainedDivergence],
    ) -> CoreResult<ShadowParityReport> {
        let report = self.compare_run(legacy, shadow, explained)?;
        if !report.passed {
            return Err(reject(
                "shadow_unexplained_divergence",
                "shadow.parity",
                &format!(
                    "shadow parity failed closed with {} unexplained divergence(s) on {}@{}",
                    report.unexplained_count, report.repository, report.revision_id
                ),
            ));
        }
        Ok(report)
    }

    /// Qualifies a complete shadow batch across all 6 required run categories
    /// (`PullRequest`, `DefaultBranch`, `Nightly`, `Failed`, `Cancelled`,
    /// `MultiArch`) and all 4 required operational drills (`CoordinatorRestart`,
    /// `GcDuringSwap`, `ForgeRateLimit`, `RollbackDrill`), minting a sealed
    /// [`ShadowParityQualification`] witness.
    ///
    /// # Errors
    /// Returns a [`Diagnostic`] if any run fails parity, any required category
    /// or drill is missing or failed, or bounds are exceeded.
    pub fn qualify_batch(
        &self,
        runs: &[(&CiRunObservation, &CiRunObservation)],
        explained: &[ExplainedDivergence],
        drills: &[ShadowDrillEvidence],
    ) -> CoreResult<ShadowParityQualification> {
        if runs.is_empty() || runs.len() > MAX_PARITY_RUNS_PER_BATCH {
            return Err(reject(
                "shadow_batch_bound",
                "runs",
                "shadow qualification batch must contain between 1 and MAX_PARITY_RUNS_PER_BATCH runs",
            ));
        }
        if drills.is_empty() || drills.len() > MAX_SHADOW_DRILLS {
            return Err(reject(
                "shadow_drills_bound",
                "drills",
                "shadow drills must contain between 1 and MAX_SHADOW_DRILLS entries",
            ));
        }

        let mut covered_categories = BTreeSet::new();
        let mut reports = Vec::with_capacity(runs.len());
        for (legacy, shadow) in runs {
            let report = self.verify_run_parity(legacy, shadow, explained)?;
            covered_categories.insert(report.category);
            reports.push(report);
        }

        for required in REQUIRED_SHADOW_CATEGORIES {
            if !covered_categories.contains(&required) {
                return Err(reject(
                    "shadow_missing_required_category",
                    "runs",
                    &format!(
                        "shadow qualification batch missing required run category '{}'",
                        required.as_str()
                    ),
                ));
            }
        }

        let mut passed_drills = BTreeMap::new();
        for drill in drills {
            validate_blake3_hex(&drill.receipt_blake3, "drills.receipt_blake3")?;
            if !drill.passed {
                return Err(reject(
                    "shadow_drill_failed",
                    "drills",
                    &format!(
                        "required shadow drill '{}' did not pass",
                        drill.kind.as_str()
                    ),
                ));
            }
            if passed_drills
                .insert(drill.kind, drill.receipt_blake3.as_str())
                .is_some()
            {
                return Err(reject(
                    "shadow_duplicate_drill",
                    "drills",
                    &format!("duplicate shadow drill entry '{}'", drill.kind.as_str()),
                ));
            }
        }

        for required_drill in REQUIRED_SHADOW_DRILLS {
            if !passed_drills.contains_key(&required_drill) {
                return Err(reject(
                    "shadow_missing_required_drill",
                    "drills",
                    &format!(
                        "shadow qualification batch missing required drill '{}'",
                        required_drill.as_str()
                    ),
                ));
            }
        }

        let mut hasher = blake3::Hasher::new();
        hasher.update(b"kiln.phase4.shadow_qualification.v1\n");
        let mut sorted_receipts: Vec<(&str, &str, RunCategory, &str)> = reports
            .iter()
            .map(|r| {
                (
                    r.repository.as_str(),
                    r.revision_id.as_str(),
                    r.category,
                    r.receipt_blake3.as_str(),
                )
            })
            .collect();
        sorted_receipts.sort();
        for (repo, rev, cat, receipt) in sorted_receipts {
            hash_str(&mut hasher, "run.repo", repo);
            hash_str(&mut hasher, "run.rev", rev);
            hash_str(&mut hasher, "run.category", cat.as_str());
            hash_str(&mut hasher, "run.receipt", receipt);
        }
        for (kind, receipt) in &passed_drills {
            hash_str(&mut hasher, "drill.kind", kind.as_str());
            hash_str(&mut hasher, "drill.receipt", receipt);
        }

        Ok(ShadowParityQualification {
            batch_receipt_blake3: hasher.finalize().to_hex().to_string(),
            report_count: reports.len(),
            drills_verified: passed_drills.len(),
            _sealed: (),
        })
    }
}

fn normalize_attributes(
    attrs: &[AttributeObservation],
    field: &str,
) -> CoreResult<NormalizedAttrs> {
    if attrs.len() > MAX_PARITY_ATTRS {
        return Err(reject(
            "parity_attrs_bound",
            field,
            "attribute count exceeds MAX_PARITY_ATTRS",
        ));
    }
    let mut map = BTreeMap::new();
    for attr in attrs {
        validate_identifier(&attr.attr_path, field)?;
        validate_identifier(&attr.system, field)?;
        if attr.dependencies.len() > MAX_PARITY_DEPS_PER_ATTR {
            return Err(reject(
                "parity_deps_bound",
                field,
                "attribute dependencies exceed MAX_PARITY_DEPS_PER_ATTR",
            ));
        }
        let mut dep_map = BTreeMap::new();
        for dep in &attr.dependencies {
            validate_identifier(&dep.dep_attr, field)?;
            if dep_map.insert(dep.dep_attr.clone(), dep.outcome).is_some() {
                return Err(reject(
                    "parity_duplicate_dependency",
                    field,
                    "duplicate dependency recorded on attribute observation",
                ));
            }
        }
        let key = (attr.attr_path.clone(), attr.system.clone());
        if map.insert(key, (attr.outcome, dep_map)).is_some() {
            return Err(reject(
                "parity_duplicate_attribute",
                field,
                "duplicate (attr_path, system) entry in run observation",
            ));
        }
    }
    Ok(map)
}

fn collect_bounded_identifiers(
    items: &[String],
    field: &str,
    require_non_empty: bool,
    max_entries: usize,
    code: &str,
    message: &str,
) -> CoreResult<BTreeSet<String>> {
    if (require_non_empty && items.is_empty()) || items.len() > max_entries {
        return Err(reject(code, field, message));
    }
    let mut set = BTreeSet::new();
    for item in items {
        validate_identifier(item, field)?;
        set.insert(item.clone());
    }
    Ok(set)
}

fn normalize_retained(objects: &[String], field: &str) -> CoreResult<BTreeSet<String>> {
    collect_bounded_identifiers(
        objects,
        field,
        false,
        MAX_RETAINED_OBJECTS,
        "parity_retained_bound",
        "retained_objects exceeds MAX_RETAINED_OBJECTS",
    )
}

fn push_divergence(
    divergences: &mut Vec<ParityDivergence>,
    repository: &str,
    revision_id: &str,
    attr_key: Option<&(String, String)>,
    code: &str,
    kind: ParityDivergenceKind,
    explained: &[ExplainedDivergence],
) {
    let explanation = explained
        .iter()
        .find(|exp| {
            exp.repository == repository
                && exp.revision_id == revision_id
                && exp.divergence_code == code
                && exp.attr_key.as_ref() == attr_key
        })
        .map(|exp| exp.rationale.clone());
    divergences.push(ParityDivergence {
        code: code.to_string(),
        kind,
        explained_by: explanation,
    });
}

struct ParityReceiptInput<'a> {
    repository: &'a str,
    revision_id: &'a str,
    category: RunCategory,
    legacy_decision: AggregateGateDecision,
    shadow_decision: AggregateGateDecision,
    legacy_attrs: &'a NormalizedAttrs,
    shadow_attrs: &'a NormalizedAttrs,
    legacy_retained: &'a BTreeSet<String>,
    shadow_retained: &'a BTreeSet<String>,
    divergences: &'a [ParityDivergence],
}

fn compute_parity_receipt(input: &ParityReceiptInput<'_>) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"kiln.phase4.shadow_parity_report.v1\n");
    hash_str(&mut hasher, "repo", input.repository);
    hash_str(&mut hasher, "rev", input.revision_id);
    hash_str(&mut hasher, "category", input.category.as_str());
    hash_str(
        &mut hasher,
        "legacy_decision",
        input.legacy_decision.as_str(),
    );
    hash_str(
        &mut hasher,
        "shadow_decision",
        input.shadow_decision.as_str(),
    );

    for ((attr, sys), (outcome, deps)) in input.legacy_attrs {
        hash_str(&mut hasher, "legacy.attr", attr);
        hash_str(&mut hasher, "legacy.sys", sys);
        hash_str(&mut hasher, "legacy.outcome", outcome.as_str());
        for (dep, dep_outcome) in deps {
            hash_str(&mut hasher, "legacy.dep", dep);
            hash_str(&mut hasher, "legacy.dep_outcome", dep_outcome.as_str());
        }
    }
    for ((attr, sys), (outcome, deps)) in input.shadow_attrs {
        hash_str(&mut hasher, "shadow.attr", attr);
        hash_str(&mut hasher, "shadow.sys", sys);
        hash_str(&mut hasher, "shadow.outcome", outcome.as_str());
        for (dep, dep_outcome) in deps {
            hash_str(&mut hasher, "shadow.dep", dep);
            hash_str(&mut hasher, "shadow.dep_outcome", dep_outcome.as_str());
        }
    }
    for obj in input.legacy_retained {
        hash_str(&mut hasher, "legacy.retained", obj);
    }
    for obj in input.shadow_retained {
        hash_str(&mut hasher, "shadow.retained", obj);
    }
    for div in input.divergences {
        hash_str(&mut hasher, "div.code", &div.code);
        if let Some(rationale) = &div.explained_by {
            hash_str(&mut hasher, "div.explained", rationale);
        }
    }
    hasher.finalize().to_hex().to_string()
}

// ============================================================================
// 3. Single-Writer Cutover & Rollback State Machine
// ============================================================================

/// Exclusive cache-signing and deploy-effect writer authority.
///
/// By construction there is NO dual-writer variant: Buildbot/nixbot and Kiln
/// can never both hold active write/effect authority simultaneously.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActiveWriterAuthority {
    LegacyOnly,
    NoneDrainingOrRevoked,
    KilnOnly,
}

/// Host deployment provenance required for cutover, rollback, and retirement.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HostDeployMethod {
    /// Sanctioned single-trunk NixOS host deployment via `onix-deploy <host>`
    /// from `onix-core` `main`.
    OnixDeployFromMain {
        host: String,
        branch: String,
        main_revision: String,
        prev_gen_rollback_armed: bool,
    },
    /// Unsanctioned ad-hoc activation (always rejected).
    AdHocSwitchToConfiguration { host: String, branch: String },
}

fn validate_host_deploy(method: &HostDeployMethod, field: &str) -> CoreResult<()> {
    match method {
        HostDeployMethod::OnixDeployFromMain {
            host,
            branch,
            main_revision,
            prev_gen_rollback_armed,
        } => {
            validate_identifier(host, field)?;
            validate_identifier(branch, field)?;
            validate_identifier(main_revision, field)?;
            if branch != "main" {
                return Err(reject(
                    "deploy_branch_not_main",
                    field,
                    "NixOS host deployment must originate from onix-core branch 'main'",
                ));
            }
            if !*prev_gen_rollback_armed {
                return Err(reject(
                    "deploy_rollback_not_armed",
                    field,
                    "onix-deploy must keep automatic $PREV_GEN rollback armed",
                ));
            }
            Ok(())
        }
        HostDeployMethod::AdHocSwitchToConfiguration { host, branch } => Err(reject(
            "adhoc_switch_forbidden",
            field,
            &format!(
                "ad-hoc switch-to-configuration on '{host}' from branch '{branch}' is forbidden; use onix-deploy <host> from onix-core main"
            ),
        )),
    }
}

/// Lifecycle phase of [`SingleWriterCutoverMachine`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CutoverPhase {
    ShadowQualified,
    DualCheckGating,
    LegacyDrained,
    AuthorityQuiesced,
    KilnAuthoritative,
    CutoverComplete,
    RollbackQuiesced,
    RolledBackToLegacy,
}

/// Configuration used to initialize a repository cutover state machine.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CutoverConfig {
    pub repository: String,
    pub legacy_context: String,
    pub kiln_context: String,
    pub legacy_writer_scopes: Vec<String>,
}

/// Transition event applied to [`SingleWriterCutoverMachine`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CutoverEvent {
    /// Adds `kiln/ci` to branch protection alongside `buildbot/nix-build`.
    AddKilnRequiredCheck,
    /// Records a verified green PR + Merge Train cycle under `kiln/ci`.
    RecordKilnGreenCycle {
        revision_id: String,
        merge_train_verified: bool,
    },
    /// Confirms legacy in-flight builds and effects have completely drained.
    DrainLegacyInFlight {
        active_legacy_builds: u32,
        active_legacy_effects: u32,
    },
    /// Revokes all legacy cache-signing and deploy credentials before Kiln grant.
    RevokeLegacyCredentials {
        revoked_scopes: Vec<String>,
        revocation_receipt_blake3: String,
    },
    /// Grants exclusive Kiln cache/effect authority after legacy drain + revoke
    /// and a passing `onix-deploy` from `main`.
    GrantKilnWriteAuthority {
        kiln_writer_scopes: Vec<String>,
        host_deploy: HostDeployMethod,
        smoke_checks_passed: bool,
    },
    /// Removes `buildbot/nix-build` after `kiln/ci` is active and verified green.
    RemoveLegacyRequiredCheck,
    /// Re-adds `buildbot/nix-build` alongside `kiln/ci` during rollback before
    /// removing `kiln/ci` (add-then-remove in reverse).
    RollbackRestoreLegacyCheck,
    /// Drains and revokes Kiln write/effect authority prior to restoring legacy.
    RollbackDrainAndRevokeKiln {
        active_kiln_builds: u32,
        active_kiln_effects: u32,
        revoked_kiln_scopes: Vec<String>,
        revocation_receipt_blake3: String,
    },
    /// Restores legacy write/effect authority only after Kiln is quiesced and
    /// revoked, preserving the single-writer invariant on rollback.
    RollbackRestoreLegacyAuthority {
        restored_legacy_scopes: Vec<String>,
        host_deploy: HostDeployMethod,
        smoke_checks_passed: bool,
    },
    /// Removes `kiln/ci` from branch protection once legacy is restored.
    RollbackRemoveKilnRequiredCheck,
}

/// Immutable audit record of one accepted cutover or rollback transition.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CutoverAuditEntry {
    pub sequence: u32,
    pub from_phase: CutoverPhase,
    pub to_phase: CutoverPhase,
    pub writer_authority: ActiveWriterAuthority,
    pub summary: String,
}

/// Deterministic state machine enforcing single-writer authority transfer,
/// add-then-remove branch protection, `onix-deploy` from `main`, and
/// single-writer rollback (`r[kiln.ci.cutover.single_writer]`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SingleWriterCutoverMachine {
    repository: String,
    legacy_context: String,
    kiln_context: String,
    required_contexts: BTreeSet<String>,
    legacy_writer_scopes: BTreeSet<String>,
    granted_kiln_scopes: BTreeSet<String>,
    phase: CutoverPhase,
    writer_authority: ActiveWriterAuthority,
    kiln_check_verified_green: bool,
    qualification_receipt_blake3: String,
    audit_log: Vec<CutoverAuditEntry>,
}

impl SingleWriterCutoverMachine {
    /// Initializes a single-writer cutover machine for one repository, gated
    /// at the type level by a sealed [`ShadowParityQualification`].
    ///
    /// # Errors
    /// Returns a [`Diagnostic`] if configuration fields are invalid, contexts
    /// collide, or `legacy_writer_scopes` is empty or exceeds bounds.
    pub fn start(
        config: CutoverConfig,
        qualification: &ShadowParityQualification,
    ) -> CoreResult<Self> {
        validate_identifier(&config.repository, "cutover.repository")?;
        validate_identifier(&config.legacy_context, "cutover.legacy_context")?;
        validate_identifier(&config.kiln_context, "cutover.kiln_context")?;
        if config.legacy_context == config.kiln_context {
            return Err(reject(
                "cutover_contexts_collide",
                "cutover.kiln_context",
                "kiln_context must be distinct from legacy_context",
            ));
        }
        if config.legacy_writer_scopes.is_empty()
            || config.legacy_writer_scopes.len() > MAX_CUTOVER_SCOPES
        {
            return Err(reject(
                "cutover_legacy_scopes_bound",
                "cutover.legacy_writer_scopes",
                "legacy_writer_scopes must contain between 1 and MAX_CUTOVER_SCOPES entries",
            ));
        }
        let mut legacy_writer_scopes = BTreeSet::new();
        for scope in config.legacy_writer_scopes {
            validate_identifier(&scope, "cutover.legacy_writer_scopes")?;
            if !legacy_writer_scopes.insert(scope) {
                return Err(reject(
                    "cutover_duplicate_legacy_scope",
                    "cutover.legacy_writer_scopes",
                    "duplicate legacy writer scope",
                ));
            }
        }

        let mut required_contexts = BTreeSet::new();
        required_contexts.insert(config.legacy_context.clone());

        Ok(Self {
            repository: config.repository,
            legacy_context: config.legacy_context,
            kiln_context: config.kiln_context,
            required_contexts,
            legacy_writer_scopes,
            granted_kiln_scopes: BTreeSet::new(),
            phase: CutoverPhase::ShadowQualified,
            writer_authority: ActiveWriterAuthority::LegacyOnly,
            kiln_check_verified_green: false,
            qualification_receipt_blake3: qualification.batch_receipt_blake3().to_string(),
            audit_log: Vec::new(),
        })
    }

    /// Repository governed by this cutover state machine.
    #[must_use]
    pub fn repository(&self) -> &str {
        &self.repository
    }

    /// Current cutover lifecycle phase.
    #[must_use]
    pub const fn phase(&self) -> CutoverPhase {
        self.phase
    }

    /// Current exclusive writer authority (never dual-writer by construction).
    #[must_use]
    pub const fn writer_authority(&self) -> ActiveWriterAuthority {
        self.writer_authority
    }

    /// Active required status contexts in branch protection.
    #[must_use]
    pub const fn required_contexts(&self) -> &BTreeSet<String> {
        &self.required_contexts
    }

    /// Whether `kiln/ci` has passed a verified live PR + Merge Train cycle.
    #[must_use]
    pub const fn kiln_check_verified_green(&self) -> bool {
        self.kiln_check_verified_green
    }

    /// Recorded transition audit log.
    #[must_use]
    pub fn audit_log(&self) -> &[CutoverAuditEntry] {
        &self.audit_log
    }

    /// Deterministic BLAKE3 digest over the cutover machine's current state
    /// and transition history.
    #[must_use]
    pub fn state_receipt_blake3(&self) -> String {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"kiln.phase4.single_writer_cutover.v1\n");
        hash_str(&mut hasher, "repo", &self.repository);
        hash_str(&mut hasher, "qual", &self.qualification_receipt_blake3);
        for ctx in &self.required_contexts {
            hash_str(&mut hasher, "req_ctx", ctx);
        }
        for entry in &self.audit_log {
            hash_u64(&mut hasher, "seq", u64::from(entry.sequence));
            hash_str(&mut hasher, "summary", &entry.summary);
        }
        hasher.finalize().to_hex().to_string()
    }

    /// Applies one transition event, failing closed on any ordering,
    /// dual-writer, branch-protection, or host-deploy invariant violation.
    ///
    /// # Errors
    /// Returns a [`Diagnostic`] leaving the state machine completely unchanged
    /// when any precondition is violated.
    pub fn apply(&mut self, event: CutoverEvent) -> CoreResult<()> {
        if self.audit_log.len() >= MAX_CUTOVER_AUDIT_ENTRIES {
            return Err(reject(
                "cutover_audit_limit_exceeded",
                "cutover.audit_log",
                "cutover transition log reached MAX_CUTOVER_AUDIT_ENTRIES",
            ));
        }

        let from_phase = self.phase;
        match event {
            CutoverEvent::AddKilnRequiredCheck => {
                if self.phase != CutoverPhase::ShadowQualified {
                    return Err(reject(
                        "invalid_phase_for_add_kiln_check",
                        "cutover.phase",
                        "kiln required check may only be added from ShadowQualified phase",
                    ));
                }
                self.required_contexts.insert(self.kiln_context.clone());
                self.phase = CutoverPhase::DualCheckGating;
                self.record(
                    from_phase,
                    format!(
                        "added '{}' alongside '{}' (legacy remains sole writer)",
                        self.kiln_context, self.legacy_context
                    ),
                );
            }

            CutoverEvent::RecordKilnGreenCycle {
                revision_id,
                merge_train_verified,
            } => {
                if self.phase != CutoverPhase::DualCheckGating {
                    return Err(reject(
                        "invalid_phase_for_kiln_green",
                        "cutover.phase",
                        "kiln green verification must occur during DualCheckGating",
                    ));
                }
                validate_identifier(&revision_id, "event.revision_id")?;
                if !merge_train_verified {
                    return Err(reject(
                        "merge_train_not_verified",
                        "event.merge_train_verified",
                        "live PR and Merge Train gating must both be verified green before cutover",
                    ));
                }
                self.kiln_check_verified_green = true;
                self.record(
                    from_phase,
                    format!(
                        "verified '{}' green on revision '{revision_id}' with Merge Train",
                        self.kiln_context
                    ),
                );
            }

            CutoverEvent::DrainLegacyInFlight {
                active_legacy_builds,
                active_legacy_effects,
            } => {
                if self.phase != CutoverPhase::DualCheckGating {
                    return Err(reject(
                        "invalid_phase_for_legacy_drain",
                        "cutover.phase",
                        "legacy drain requires DualCheckGating phase",
                    ));
                }
                if !self.kiln_check_verified_green {
                    return Err(reject(
                        "kiln_not_verified_green",
                        "cutover.kiln_check_verified_green",
                        "cannot drain legacy CI before kiln/ci is verified green",
                    ));
                }
                if active_legacy_builds != 0 || active_legacy_effects != 0 {
                    return Err(reject(
                        "legacy_work_still_inflight",
                        "event.active_legacy_builds",
                        &format!(
                            "legacy CI still has {active_legacy_builds} active build(s) and {active_legacy_effects} active effect(s)"
                        ),
                    ));
                }
                self.phase = CutoverPhase::LegacyDrained;
                self.record(
                    from_phase,
                    "drained all legacy builds and effects".to_string(),
                );
            }

            CutoverEvent::RevokeLegacyCredentials {
                revoked_scopes,
                revocation_receipt_blake3,
            } => {
                if self.phase != CutoverPhase::LegacyDrained {
                    return Err(reject(
                        "legacy_not_drained",
                        "cutover.phase",
                        "legacy credentials may only be revoked after in-flight work is drained",
                    ));
                }
                validate_blake3_hex(
                    &revocation_receipt_blake3,
                    "event.revocation_receipt_blake3",
                )?;
                let revoked_set = collect_scopes(&revoked_scopes, "event.revoked_scopes")?;
                for required_scope in &self.legacy_writer_scopes {
                    if !revoked_set.contains(required_scope) {
                        return Err(reject(
                            "incomplete_legacy_revocation",
                            "event.revoked_scopes",
                            &format!(
                                "legacy writer scope '{required_scope}' was not revoked; single-writer barrier not reached"
                            ),
                        ));
                    }
                }
                self.writer_authority = ActiveWriterAuthority::NoneDrainingOrRevoked;
                self.phase = CutoverPhase::AuthorityQuiesced;
                self.record(
                    from_phase,
                    format!(
                        "revoked all {} legacy writer scope(s) (receipt={revocation_receipt_blake3})",
                        self.legacy_writer_scopes.len()
                    ),
                );
            }

            CutoverEvent::GrantKilnWriteAuthority {
                kiln_writer_scopes,
                host_deploy,
                smoke_checks_passed,
            } => {
                if self.phase != CutoverPhase::AuthorityQuiesced
                    || self.writer_authority != ActiveWriterAuthority::NoneDrainingOrRevoked
                {
                    return Err(reject(
                        "dual_writer_forbidden",
                        "cutover.writer_authority",
                        "cannot grant Kiln write/effect authority until legacy CI is drained AND all legacy writer credentials are revoked",
                    ));
                }
                let kiln_scopes = collect_scopes(&kiln_writer_scopes, "event.kiln_writer_scopes")?;
                validate_host_deploy(&host_deploy, "event.host_deploy")?;
                if !smoke_checks_passed {
                    return Err(reject(
                        "host_smoke_checks_failed",
                        "event.smoke_checks_passed",
                        "onix-deploy smoke checks must pass before activating Kiln write authority",
                    ));
                }
                self.granted_kiln_scopes = kiln_scopes;
                self.writer_authority = ActiveWriterAuthority::KilnOnly;
                self.phase = CutoverPhase::KilnAuthoritative;
                self.record(
                    from_phase,
                    format!(
                        "granted exclusive Kiln write authority across {} scope(s)",
                        self.granted_kiln_scopes.len()
                    ),
                );
            }

            CutoverEvent::RemoveLegacyRequiredCheck => {
                if !self.required_contexts.contains(&self.kiln_context)
                    || !self.kiln_check_verified_green
                    || self.phase != CutoverPhase::KilnAuthoritative
                    || self.writer_authority != ActiveWriterAuthority::KilnOnly
                {
                    return Err(reject(
                        "add_then_remove_violation",
                        "cutover.required_contexts",
                        "cannot remove legacy required context before kiln/ci is added, verified green, and exclusively authoritative",
                    ));
                }
                self.required_contexts.remove(&self.legacy_context);
                self.phase = CutoverPhase::CutoverComplete;
                self.record(
                    from_phase,
                    format!(
                        "removed legacy context '{}'; '{}' is now sole required check",
                        self.legacy_context, self.kiln_context
                    ),
                );
            }

            CutoverEvent::RollbackRestoreLegacyCheck => {
                if !matches!(
                    self.phase,
                    CutoverPhase::CutoverComplete
                        | CutoverPhase::KilnAuthoritative
                        | CutoverPhase::RollbackQuiesced
                        | CutoverPhase::AuthorityQuiesced
                ) {
                    return Err(reject(
                        "invalid_phase_for_rollback_check",
                        "cutover.phase",
                        "rollback legacy check restoration only applies once cutover has progressed",
                    ));
                }
                self.required_contexts.insert(self.legacy_context.clone());
                self.record(
                    from_phase,
                    format!(
                        "re-added legacy context '{}' alongside '{}' for single-writer rollback",
                        self.legacy_context, self.kiln_context
                    ),
                );
            }

            CutoverEvent::RollbackDrainAndRevokeKiln {
                active_kiln_builds,
                active_kiln_effects,
                revoked_kiln_scopes,
                revocation_receipt_blake3,
            } => {
                if !matches!(
                    self.phase,
                    CutoverPhase::KilnAuthoritative | CutoverPhase::CutoverComplete
                ) || self.writer_authority != ActiveWriterAuthority::KilnOnly
                {
                    return Err(reject(
                        "invalid_phase_for_kiln_revoke",
                        "cutover.phase",
                        "Kiln drain and revocation requires active KilnOnly authority",
                    ));
                }
                if active_kiln_builds != 0 || active_kiln_effects != 0 {
                    return Err(reject(
                        "kiln_work_still_inflight",
                        "event.active_kiln_builds",
                        &format!(
                            "Kiln still has {active_kiln_builds} active build(s) and {active_kiln_effects} active effect(s)"
                        ),
                    ));
                }
                validate_blake3_hex(
                    &revocation_receipt_blake3,
                    "event.revocation_receipt_blake3",
                )?;
                let revoked_set =
                    collect_scopes(&revoked_kiln_scopes, "event.revoked_kiln_scopes")?;
                for granted in &self.granted_kiln_scopes {
                    if !revoked_set.contains(granted) {
                        return Err(reject(
                            "incomplete_kiln_revocation",
                            "event.revoked_kiln_scopes",
                            &format!(
                                "Kiln writer scope '{granted}' was not revoked before rollback"
                            ),
                        ));
                    }
                }
                self.granted_kiln_scopes.clear();
                self.writer_authority = ActiveWriterAuthority::NoneDrainingOrRevoked;
                self.phase = CutoverPhase::RollbackQuiesced;
                self.record(
                    from_phase,
                    format!(
                        "drained and revoked Kiln authority for rollback (receipt={revocation_receipt_blake3})"
                    ),
                );
            }

            CutoverEvent::RollbackRestoreLegacyAuthority {
                restored_legacy_scopes,
                host_deploy,
                smoke_checks_passed,
            } => {
                if !matches!(
                    self.phase,
                    CutoverPhase::RollbackQuiesced | CutoverPhase::AuthorityQuiesced
                ) || self.writer_authority != ActiveWriterAuthority::NoneDrainingOrRevoked
                {
                    return Err(reject(
                        "dual_writer_rollback_forbidden",
                        "cutover.writer_authority",
                        "cannot restore legacy write/effect authority while Kiln authority is still active",
                    ));
                }
                if !self.required_contexts.contains(&self.legacy_context) {
                    return Err(reject(
                        "rollback_missing_legacy_context",
                        "cutover.required_contexts",
                        "re-add legacy required context before restoring legacy authority",
                    ));
                }
                let restored_set =
                    collect_scopes(&restored_legacy_scopes, "event.restored_legacy_scopes")?;
                for required_scope in &self.legacy_writer_scopes {
                    if !restored_set.contains(required_scope) {
                        return Err(reject(
                            "incomplete_legacy_restore",
                            "event.restored_legacy_scopes",
                            &format!(
                                "legacy writer scope '{required_scope}' missing from rollback restoration"
                            ),
                        ));
                    }
                }
                validate_host_deploy(&host_deploy, "event.host_deploy")?;
                if !smoke_checks_passed {
                    return Err(reject(
                        "rollback_smoke_checks_failed",
                        "event.smoke_checks_passed",
                        "rollback host deploy smoke checks must pass",
                    ));
                }
                self.writer_authority = ActiveWriterAuthority::LegacyOnly;
                self.phase = CutoverPhase::RolledBackToLegacy;
                self.record(
                    from_phase,
                    "restored exclusive legacy writer authority after Kiln revocation".to_string(),
                );
            }

            CutoverEvent::RollbackRemoveKilnRequiredCheck => {
                if self.phase != CutoverPhase::RolledBackToLegacy
                    || self.writer_authority != ActiveWriterAuthority::LegacyOnly
                    || !self.required_contexts.contains(&self.legacy_context)
                {
                    return Err(reject(
                        "rollback_add_then_remove_violation",
                        "cutover.required_contexts",
                        "cannot remove kiln/ci during rollback until legacy context and authority are restored",
                    ));
                }
                self.required_contexts.remove(&self.kiln_context);
                self.record(
                    from_phase,
                    format!(
                        "removed '{}' after restoring '{}'",
                        self.kiln_context, self.legacy_context
                    ),
                );
            }
        }

        Ok(())
    }

    fn record(&mut self, from_phase: CutoverPhase, summary: String) {
        let sequence = u32::try_from(self.audit_log.len())
            .unwrap_or(u32::MAX)
            .saturating_add(1);
        self.audit_log.push(CutoverAuditEntry {
            sequence,
            from_phase,
            to_phase: self.phase,
            writer_authority: self.writer_authority,
            summary,
        });
    }
}

fn collect_scopes(scopes: &[String], field: &str) -> CoreResult<BTreeSet<String>> {
    collect_bounded_identifiers(
        scopes,
        field,
        true,
        MAX_CUTOVER_SCOPES,
        "cutover_scopes_bound",
        "scopes must contain between 1 and MAX_CUTOVER_SCOPES entries",
    )
}

// ============================================================================
// 4. Legacy CI Retirement Verifier
// ============================================================================

/// Proof that a replacement Kiln GC root resolves in its owning Nix store.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReplacementRootProof {
    pub repository: String,
    pub branch_or_ref: String,
    pub store_host: String,
    pub kiln_root_path: String,
    pub target_store_path: String,
    pub resolved_in_store: bool,
    pub covers_latest_green: bool,
}

/// Verified historical build-record archive receipt for a cut-over repository.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct HistoricalArchiveReceipt {
    pub repository: String,
    pub archive_uri: String,
    pub record_count: u64,
    pub receipt_blake3: String,
    pub verified: bool,
}

/// Required Nix & Kiln infrastructure that MUST remain intact across retirement.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PreservedInfrastructureStatus {
    pub nix_daemon_active: bool,
    pub remote_builders_configured: bool,
    pub kiln_adapter_nix_operational: bool,
    pub kiln_ci_gating_active: bool,
}

/// Candidate action in a legacy CI retirement plan.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RetirementActionKind {
    UnlinkLegacyGcRoot {
        host: String,
        path: String,
    },
    DisableLegacySystemdUnit {
        host: String,
        unit: String,
    },
    RemoveLegacyWebhook {
        repository: String,
        webhook_id: String,
    },
    RemoveLegacySecret {
        host: String,
        secret_scope: String,
    },
    CloseLegacyFirewallPort {
        host: String,
        port: u16,
    },
    RemoveLegacyWrapper {
        repository: String,
        wrapper_name: String,
    },
    /// Explicitly modeled so retirement verification fails closed if attempted.
    RemoveNixDaemon {
        host: String,
    },
    /// Explicitly modeled so retirement verification fails closed if attempted.
    RemoveRemoteBuilderConfig {
        host: String,
    },
    /// Explicitly modeled so retirement verification fails closed if attempted.
    RemoveKilnAdapterNix,
}

/// Complete Phase 4 legacy CI retirement plan submitted for verification before
/// deleting any legacy GC roots or removing NixOS modules.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RetirementPlan {
    pub rollback_window_elapsed: bool,
    pub regressions_during_window: u32,
    pub cut_over_repositories: Vec<String>,
    pub kiln_gc_root_prefix: String,
    pub legacy_gc_root_prefixes: Vec<String>,
    pub replacement_roots: Vec<ReplacementRootProof>,
    pub archive_receipts: Vec<HistoricalArchiveReceipt>,
    pub preserved_infrastructure: PreservedInfrastructureStatus,
    pub planned_actions: Vec<RetirementActionKind>,
    pub host_deploy: HostDeployMethod,
}

/// Post-retirement end-to-end smoke check observation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PostRetirementSmokeCheck {
    pub nix_daemon_healthy: bool,
    pub remote_builders_healthy: bool,
    pub kiln_adapter_nix_healthy: bool,
    pub pr_run_passed: bool,
    pub nightly_run_passed: bool,
    pub remaining_legacy_units: Vec<String>,
    pub remaining_legacy_processes: Vec<String>,
}

/// Sealed authorization proving verify-before-delete roots, archived history,
/// single-trunk deploy, and preserved Nix infrastructure (`r[kiln.ci.retire.clean]`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RetirementAuthorization {
    authorized_actions: usize,
    verified_repositories: usize,
    verified_replacement_roots: usize,
    receipt_blake3: String,
    _sealed: (),
}

impl RetirementAuthorization {
    /// Number of verified decommissioning actions authorized by this witness.
    #[must_use]
    pub const fn authorized_actions(&self) -> usize {
        self.authorized_actions
    }

    /// Number of cut-over repositories whose replacement roots and archives were verified.
    #[must_use]
    pub const fn verified_repositories(&self) -> usize {
        self.verified_repositories
    }

    /// Number of replacement Kiln GC roots confirmed resolved in their owning store.
    #[must_use]
    pub const fn verified_replacement_roots(&self) -> usize {
        self.verified_replacement_roots
    }

    /// Deterministic BLAKE3 digest over the authorized retirement plan.
    #[must_use]
    pub fn receipt_blake3(&self) -> &str {
        &self.receipt_blake3
    }
}

/// Pure verifier enforcing `r[kiln.ci.retire.clean]` verify-before-delete root
/// checks and Nix infrastructure preservation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RetirementVerifier;

impl RetirementVerifier {
    /// Verifies a retirement plan before any legacy GC root is unlinked or any
    /// legacy NixOS module is removed.
    ///
    /// # Errors
    /// Returns a [`Diagnostic`] if the rollback window has not elapsed cleanly,
    /// any replacement Kiln GC root is unverified or outside the Kiln namespace,
    /// any repository lacks a verified replacement root or archive receipt,
    /// `nix-daemon`/remote builders/`kiln-adapter-nix` would be removed or
    /// unhealthy, or deployment is not via `onix-deploy` from `main`.
    pub fn verify_plan(plan: &RetirementPlan) -> CoreResult<RetirementAuthorization> {
        if !plan.rollback_window_elapsed {
            return Err(reject(
                "rollback_window_not_elapsed",
                "retirement.rollback_window_elapsed",
                "cannot retire legacy CI before the post-cutover rollback window elapses",
            ));
        }
        if plan.regressions_during_window != 0 {
            return Err(reject(
                "rollback_window_regressions",
                "retirement.regressions_during_window",
                "cannot retire legacy CI while regressions occurred during the rollback window",
            ));
        }

        validate_host_deploy(&plan.host_deploy, "retirement.host_deploy")?;
        validate_absolute_path(&plan.kiln_gc_root_prefix, "retirement.kiln_gc_root_prefix")?;

        if plan.cut_over_repositories.is_empty()
            || plan.cut_over_repositories.len() > MAX_RETIREMENT_REPOS
        {
            return Err(reject(
                "retirement_repos_bound",
                "retirement.cut_over_repositories",
                "cut_over_repositories must contain between 1 and MAX_RETIREMENT_REPOS entries",
            ));
        }
        if plan.legacy_gc_root_prefixes.is_empty()
            || plan.legacy_gc_root_prefixes.len() > MAX_INVENTORY_GC_PREFIXES
        {
            return Err(reject(
                "retirement_legacy_prefixes_bound",
                "retirement.legacy_gc_root_prefixes",
                "legacy_gc_root_prefixes must contain between 1 and MAX_INVENTORY_GC_PREFIXES entries",
            ));
        }
        if plan.replacement_roots.is_empty() || plan.replacement_roots.len() > MAX_RETIREMENT_ROOTS
        {
            return Err(reject(
                "retirement_roots_bound",
                "retirement.replacement_roots",
                "replacement_roots must contain between 1 and MAX_RETIREMENT_ROOTS entries",
            ));
        }
        if plan.planned_actions.is_empty() || plan.planned_actions.len() > MAX_RETIREMENT_ACTIONS {
            return Err(reject(
                "retirement_actions_bound",
                "retirement.planned_actions",
                "planned_actions must contain between 1 and MAX_RETIREMENT_ACTIONS entries",
            ));
        }

        if !plan.preserved_infrastructure.nix_daemon_active {
            return Err(reject(
                "nix_daemon_not_preserved",
                "retirement.preserved_infrastructure.nix_daemon_active",
                "retirement MUST preserve active nix-daemon",
            ));
        }
        if !plan.preserved_infrastructure.remote_builders_configured {
            return Err(reject(
                "remote_builders_not_preserved",
                "retirement.preserved_infrastructure.remote_builders_configured",
                "retirement MUST preserve configured remote builders",
            ));
        }
        if !plan.preserved_infrastructure.kiln_adapter_nix_operational {
            return Err(reject(
                "kiln_adapter_nix_not_preserved",
                "retirement.preserved_infrastructure.kiln_adapter_nix_operational",
                "retirement MUST preserve operational kiln-adapter-nix",
            ));
        }
        if !plan.preserved_infrastructure.kiln_ci_gating_active {
            return Err(reject(
                "kiln_ci_gating_not_active",
                "retirement.preserved_infrastructure.kiln_ci_gating_active",
                "retirement requires active kiln/ci gating",
            ));
        }

        for legacy_prefix in &plan.legacy_gc_root_prefixes {
            validate_absolute_path(legacy_prefix, "retirement.legacy_gc_root_prefixes")?;
            if prefixes_overlap(&plan.kiln_gc_root_prefix, legacy_prefix) {
                return Err(reject(
                    "kiln_and_legacy_prefixes_overlap",
                    "retirement.kiln_gc_root_prefix",
                    "kiln_gc_root_prefix must be disjoint from legacy_gc_root_prefixes",
                ));
            }
        }

        let mut cut_over_repos = BTreeSet::new();
        for repo in &plan.cut_over_repositories {
            validate_identifier(repo, "retirement.cut_over_repositories")?;
            if !cut_over_repos.insert(repo.as_str()) {
                return Err(reject(
                    "retirement_duplicate_repo",
                    "retirement.cut_over_repositories",
                    "duplicate repository in cut_over_repositories",
                ));
            }
        }

        // Verify-before-delete: every declared replacement root must resolve in
        // its owning store, and every cut-over repository must have at least
        // one latest-green replacement root under kiln_gc_root_prefix.
        let mut green_root_repos = BTreeSet::new();
        for root in &plan.replacement_roots {
            validate_identifier(&root.repository, "retirement.replacement_roots.repository")?;
            validate_identifier(
                &root.branch_or_ref,
                "retirement.replacement_roots.branch_or_ref",
            )?;
            validate_identifier(&root.store_host, "retirement.replacement_roots.store_host")?;
            validate_absolute_path(
                &root.kiln_root_path,
                "retirement.replacement_roots.kiln_root_path",
            )?;
            validate_absolute_path(
                &root.target_store_path,
                "retirement.replacement_roots.target_store_path",
            )?;
            if !path_within_prefix(&root.kiln_root_path, &plan.kiln_gc_root_prefix) {
                return Err(reject(
                    "replacement_root_outside_kiln_prefix",
                    "retirement.replacement_roots.kiln_root_path",
                    "replacement GC root must reside inside kiln_gc_root_prefix",
                ));
            }
            if !root.target_store_path.starts_with(NIX_STORE_PREFIX) {
                return Err(reject(
                    "replacement_root_invalid_store_target",
                    "retirement.replacement_roots.target_store_path",
                    "replacement GC root target must point into /nix/store/",
                ));
            }
            if !root.resolved_in_store {
                return Err(reject(
                    "unverified_replacement_gc_root",
                    "retirement.replacement_roots.resolved_in_store",
                    &format!(
                        "replacement Kiln GC root '{}' for '{}' is unverified or dangling in store '{}'",
                        root.kiln_root_path, root.repository, root.store_host
                    ),
                ));
            }
            if root.covers_latest_green {
                green_root_repos.insert(root.repository.as_str());
            }
        }

        for repo in &cut_over_repos {
            if !green_root_repos.contains(repo) {
                return Err(reject(
                    "missing_replacement_green_root",
                    "retirement.replacement_roots",
                    &format!(
                        "repository '{repo}' lacks a verified latest-green Kiln replacement GC root"
                    ),
                ));
            }
        }

        // Verify historical build-record archive receipts for every cut-over repo.
        let mut archived_repos = BTreeSet::new();
        for receipt in &plan.archive_receipts {
            validate_identifier(
                &receipt.repository,
                "retirement.archive_receipts.repository",
            )?;
            validate_identifier(
                &receipt.archive_uri,
                "retirement.archive_receipts.archive_uri",
            )?;
            validate_blake3_hex(
                &receipt.receipt_blake3,
                "retirement.archive_receipts.receipt_blake3",
            )?;
            if !receipt.verified || receipt.record_count == 0 {
                return Err(reject(
                    "unverified_historical_archive",
                    "retirement.archive_receipts",
                    &format!(
                        "historical archive receipt for '{}' must be verified with record_count > 0",
                        receipt.repository
                    ),
                ));
            }
            archived_repos.insert(receipt.repository.as_str());
        }
        for repo in &cut_over_repos {
            if !archived_repos.contains(repo) {
                return Err(reject(
                    "missing_historical_archive_receipt",
                    "retirement.archive_receipts",
                    &format!(
                        "repository '{repo}' lacks a verified historical build archive receipt"
                    ),
                ));
            }
        }

        // Verify every planned retirement action is safe and preserves Nix/Kiln.
        for action in &plan.planned_actions {
            match action {
                RetirementActionKind::UnlinkLegacyGcRoot { host, path } => {
                    validate_identifier(host, "retirement.planned_actions.host")?;
                    validate_absolute_path(path, "retirement.planned_actions.path")?;
                    if path_within_prefix(path, &plan.kiln_gc_root_prefix) {
                        return Err(reject(
                            "cannot_unlink_kiln_root",
                            "retirement.planned_actions.path",
                            "retirement action attempted to unlink a path inside kiln_gc_root_prefix",
                        ));
                    }
                    let in_legacy_prefix = plan
                        .legacy_gc_root_prefixes
                        .iter()
                        .any(|prefix| path_within_prefix(path, prefix));
                    if !in_legacy_prefix {
                        return Err(reject(
                            "unlink_outside_legacy_prefix",
                            "retirement.planned_actions.path",
                            "retirement unlink path must reside inside a declared legacy_gc_root_prefixes entry",
                        ));
                    }
                }
                RetirementActionKind::DisableLegacySystemdUnit { host, unit } => {
                    validate_identifier(host, "retirement.planned_actions.host")?;
                    validate_identifier(unit, "retirement.planned_actions.unit")?;
                    if is_protected_infrastructure_unit(unit) {
                        return Err(reject(
                            "protected_infrastructure_unit_forbidden",
                            "retirement.planned_actions.unit",
                            &format!(
                                "retirement action cannot disable protected infrastructure unit '{unit}'"
                            ),
                        ));
                    }
                }
                RetirementActionKind::RemoveLegacyWebhook {
                    repository,
                    webhook_id,
                } => {
                    validate_identifier(repository, "retirement.planned_actions.repository")?;
                    validate_identifier(webhook_id, "retirement.planned_actions.webhook_id")?;
                }
                RetirementActionKind::RemoveLegacySecret { host, secret_scope } => {
                    validate_identifier(host, "retirement.planned_actions.host")?;
                    validate_identifier(secret_scope, "retirement.planned_actions.secret_scope")?;
                    if secret_scope.starts_with("nix-signing-key")
                        || secret_scope.starts_with("nix-builder-ssh")
                        || secret_scope.starts_with("nix-build-farm")
                        || secret_scope.starts_with("kiln-")
                    {
                        return Err(reject(
                            "protected_secret_forbidden",
                            "retirement.planned_actions.secret_scope",
                            &format!(
                                "retirement cannot remove protected Nix/Kiln secret scope '{secret_scope}'"
                            ),
                        ));
                    }
                }
                RetirementActionKind::CloseLegacyFirewallPort { host, port } => {
                    validate_identifier(host, "retirement.planned_actions.host")?;
                    if *port == 0 || *port == 22 {
                        return Err(reject(
                            "protected_firewall_port_forbidden",
                            "retirement.planned_actions.port",
                            "retirement cannot close invalid port 0 or SSH port 22",
                        ));
                    }
                }
                RetirementActionKind::RemoveLegacyWrapper {
                    repository,
                    wrapper_name,
                } => {
                    validate_identifier(repository, "retirement.planned_actions.repository")?;
                    validate_identifier(wrapper_name, "retirement.planned_actions.wrapper_name")?;
                }
                RetirementActionKind::RemoveNixDaemon { host } => {
                    return Err(reject(
                        "remove_nix_daemon_forbidden",
                        "retirement.planned_actions",
                        &format!(
                            "retirement MUST preserve nix-daemon on '{host}'; removal is forbidden"
                        ),
                    ));
                }
                RetirementActionKind::RemoveRemoteBuilderConfig { host } => {
                    return Err(reject(
                        "remove_remote_builders_forbidden",
                        "retirement.planned_actions",
                        &format!(
                            "retirement MUST preserve remote builder config on '{host}'; removal is forbidden"
                        ),
                    ));
                }
                RetirementActionKind::RemoveKilnAdapterNix => {
                    return Err(reject(
                        "remove_kiln_adapter_nix_forbidden",
                        "retirement.planned_actions",
                        "retirement MUST preserve kiln-adapter-nix; removal is forbidden",
                    ));
                }
            }
        }

        let mut hasher = blake3::Hasher::new();
        hasher.update(b"kiln.phase4.retirement_authorization.v1\n");
        hash_str(
            &mut hasher,
            "kiln_gc_prefix",
            normalize_prefix(&plan.kiln_gc_root_prefix),
        );
        for repo in &cut_over_repos {
            hash_str(&mut hasher, "repo", repo);
        }
        hash_u64(&mut hasher, "roots", plan.replacement_roots.len() as u64);
        hash_u64(&mut hasher, "actions", plan.planned_actions.len() as u64);

        Ok(RetirementAuthorization {
            authorized_actions: plan.planned_actions.len(),
            verified_repositories: cut_over_repos.len(),
            verified_replacement_roots: plan.replacement_roots.len(),
            receipt_blake3: hasher.finalize().to_hex().to_string(),
            _sealed: (),
        })
    }

    /// Verifies post-retirement end-to-end smoke checks after `onix-deploy`
    /// removes legacy units and secrets.
    ///
    /// # Errors
    /// Returns a [`Diagnostic`] if Nix/Kiln health checks failed, PR or nightly
    /// smoke runs failed, or any legacy Buildbot/nixbot units/processes remain.
    pub fn verify_post_retirement_smoke(
        authorization: &RetirementAuthorization,
        smoke: &PostRetirementSmokeCheck,
    ) -> CoreResult<String> {
        if !smoke.nix_daemon_healthy {
            return Err(reject(
                "post_retirement_nix_daemon_unhealthy",
                "smoke.nix_daemon_healthy",
                "nix-daemon health check failed after retirement",
            ));
        }
        if !smoke.remote_builders_healthy {
            return Err(reject(
                "post_retirement_remote_builders_unhealthy",
                "smoke.remote_builders_healthy",
                "remote builders health check failed after retirement",
            ));
        }
        if !smoke.kiln_adapter_nix_healthy {
            return Err(reject(
                "post_retirement_kiln_adapter_nix_unhealthy",
                "smoke.kiln_adapter_nix_healthy",
                "kiln-adapter-nix health check failed after retirement",
            ));
        }
        if !smoke.pr_run_passed || !smoke.nightly_run_passed {
            return Err(reject(
                "post_retirement_ci_smoke_failed",
                "smoke.pr_run_passed",
                "post-retirement Kiln PR and nightly smoke runs must both pass",
            ));
        }
        if !smoke.remaining_legacy_units.is_empty() {
            return Err(reject(
                "legacy_units_still_present",
                "smoke.remaining_legacy_units",
                "legacy Buildbot/nixbot systemd units still remain active after retirement",
            ));
        }
        if !smoke.remaining_legacy_processes.is_empty() {
            return Err(reject(
                "legacy_processes_still_running",
                "smoke.remaining_legacy_processes",
                "legacy Buildbot/nixbot processes are still running after retirement",
            ));
        }

        let mut hasher = blake3::Hasher::new();
        hasher.update(b"kiln.phase4.post_retirement_smoke.v1\n");
        hash_str(&mut hasher, "auth_receipt", authorization.receipt_blake3());
        hash_u64(
            &mut hasher,
            "verified_repos",
            authorization.verified_repositories() as u64,
        );
        Ok(hasher.finalize().to_hex().to_string())
    }
}

fn is_protected_infrastructure_unit(unit: &str) -> bool {
    let lower = unit.to_ascii_lowercase();
    lower == "nix-daemon"
        || lower.starts_with("nix-daemon.")
        || lower.starts_with("nix-build-farm")
        || lower.starts_with("nix-grpc-daemon")
        || lower.starts_with("kiln-")
        || lower.starts_with("sshd")
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    fn sample_digest(ch: char) -> String {
        core::iter::repeat_n(ch, BLAKE3_HEX_BYTES).collect()
    }

    fn sample_policy() -> ShadowIsolationPolicy {
        ShadowIsolationPolicy {
            shadow_context: DEFAULT_SHADOW_CONTEXT.to_string(),
            legacy_context: DEFAULT_LEGACY_CONTEXT.to_string(),
            production_context: DEFAULT_CUTOVER_CONTEXT.to_string(),
            shadow_gc_root_prefix: "/nix/var/nix/gcroots/kiln-shadow".to_string(),
            legacy_gc_root_prefixes: vec![
                "/var/www/buildbot/nix-outputs".to_string(),
                "/nix/var/nix/gcroots/per-user/buildbot".to_string(),
            ],
            production_gc_root_prefix: "/nix/var/nix/gcroots/kiln".to_string(),
            cache_access: ShadowCacheAccess::ReadOnly,
            production_effects: ShadowEffectsPolicy::Disabled,
        }
    }

    #[test]
    fn inventory_validates_and_produces_order_independent_digest() -> CoreResult<()> {
        let inv_a = LegacyCiInventory {
            inventory_id: "onix-core-phase4-2026-12-03".to_string(),
            builders: vec![LegacyBuilder {
                name: "aspen1-buildbot".to_string(),
                host: "aspen1".to_string(),
                role: "master+worker".to_string(),
                systems: vec!["x86_64-linux".to_string(), "aarch64-linux".to_string()],
                worker_slots: 16,
                eval_workers: 8,
            }],
            schedules: vec![LegacySchedule {
                name: "flake-update".to_string(),
                repository: "onixcomputer/onix-core".to_string(),
                schedule_expression: "Mon,Thu 04:00 UTC".to_string(),
                target: "herculesCI.onSchedule.flake-update".to_string(),
            }],
            required_contexts: vec![RequiredContextRecord {
                repository: "onixcomputer/onix-core".to_string(),
                branch: "main".to_string(),
                context_name: DEFAULT_LEGACY_CONTEXT.to_string(),
            }],
            cache_writers: vec![LegacyCacheWriter {
                name: "aspen1-harmonia".to_string(),
                host: "aspen1".to_string(),
                endpoint: "http://100.100.103.95:5000".to_string(),
                signing_key_scope: "nix-signing-key:aspen1".to_string(),
            }],
            gc_root_prefixes: vec![LegacyGcRootPrefix {
                host: "aspen1".to_string(),
                prefix: "/var/www/buildbot/nix-outputs/".to_string(),
                owner_service: "buildbot-master".to_string(),
            }],
            deploy_effects: vec![LegacyDeployEffect {
                name: "flake-update".to_string(),
                repository: "onixcomputer/onix-core".to_string(),
                trigger: "onSchedule".to_string(),
                credential_scope: "onix-effects-secrets".to_string(),
            }],
            credential_scopes: vec![
                LegacyCredentialScope {
                    name: "nix-signing-key:aspen1".to_string(),
                    host: "aspen1".to_string(),
                    secret_store: "clan-vars".to_string(),
                    scopes: vec!["cache:sign".to_string()],
                },
                LegacyCredentialScope {
                    name: "onix-effects-secrets".to_string(),
                    host: "aspen1".to_string(),
                    secret_store: "clan-vars".to_string(),
                    scopes: vec![
                        "contents:write".to_string(),
                        "pull_requests:write".to_string(),
                    ],
                },
            ],
            consumers: vec![
                "onixcomputer/onix-core".to_string(),
                "OnixResearch/kiln".to_string(),
            ],
            rollback_owner: RollbackOwner {
                handle: "brittonr".to_string(),
                escalation_channel: "bots.announce".to_string(),
            },
        };

        let mut inv_b = inv_a.clone();
        inv_b.consumers.reverse();
        inv_b.credential_scopes.reverse();
        assert_eq!(inv_a.canonical_digest()?, inv_b.canonical_digest()?);
        Ok(())
    }

    #[test]
    fn shadow_policy_rejects_overlapping_prefixes_and_writes() {
        let mut bad_cache = sample_policy();
        bad_cache.cache_access = ShadowCacheAccess::ReadWrite;
        assert!(ShadowParityComparator::new(bad_cache).is_err());

        let mut bad_effects = sample_policy();
        bad_effects.production_effects = ShadowEffectsPolicy::Enabled;
        assert!(ShadowParityComparator::new(bad_effects).is_err());

        let mut bad_prefix = sample_policy();
        bad_prefix.shadow_gc_root_prefix = "/nix/var/nix/gcroots/kiln/shadow".to_string();
        assert!(ShadowParityComparator::new(bad_prefix).is_err());

        let mut bad_ctx = sample_policy();
        bad_ctx.shadow_context = DEFAULT_LEGACY_CONTEXT.to_string();
        assert!(ShadowParityComparator::new(bad_ctx).is_err());
    }

    #[test]
    fn protected_unit_classifier_protects_nix_and_kiln() {
        assert!(is_protected_infrastructure_unit("nix-daemon.service"));
        assert!(is_protected_infrastructure_unit("nix-daemon.socket"));
        assert!(is_protected_infrastructure_unit("kiln-web-service.service"));
        assert!(is_protected_infrastructure_unit(
            "nix-build-farm-node.service"
        ));
        assert!(!is_protected_infrastructure_unit("buildbot-master.service"));
        assert!(!is_protected_infrastructure_unit("buildbot-worker.service"));
        assert_eq!(sample_digest('a').len(), BLAKE3_HEX_BYTES);
    }
}
