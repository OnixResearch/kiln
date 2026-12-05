use std::collections::VecDeque;

use kiln_core::build::{
    BuildCacheKind, BuildEvaluationObservation, BuildEvaluationOutcome, RebuildCheck,
};
use kiln_ui_core::mantle_snapshot::{
    MAX_DIFF_REASONS, MAX_RECENT_BUILDS, MantleCacheDiffSummary, MantleProvenanceChain,
    MantleReproducibilityState,
};
use serde::{Deserialize, Serialize};

pub const MANTLE_STATUS_SCHEMA: &str = "kiln.mantle-status.v1";
pub const BUILDERS_FILE_SCHEMA: &str = "kiln.mantle-builders.v1";
pub const PROJECTS_FILE_SCHEMA: &str = "kiln.mantle-projects.v1";
pub const STORE_IDENTITY_SCHEMA: &str = "kiln.mantle-store-identity.v1";

pub const DOCTOR_CACHE_TTL_MS: u64 = 30_000;
pub const MAX_CONFIG_FILE_BYTES: usize = 64 * 1024;
pub const MAX_BUILDERS: usize = 64;
pub const MAX_ENROLLED_PROJECTS: usize = 256;
pub const MAX_BUILD_REQUEST_BYTES: usize = 4 * 1024;
pub const MAX_PROJECT_NAME_BYTES: usize = 128;

pub const DEFAULT_STORE_DIR: &str = "/var/lib/kiln-mantle/store";
pub const DEFAULT_STATE_DIR: &str = "/var/lib/kiln-mantle/state";
pub const DEFAULT_STORE_PREFIX: &str = "/mantle/store";
pub const DEFAULT_RUST_CACHE_SOCKET: &str = "/run/mantle-rust-cache/daemon.sock";
pub const DEFAULT_CANARY_PLAN: &str = "/etc/kiln/mantle-canary.ncl";

pub const ENV_MANTLE_BIN: &str = "KILN_MANTLE_BIN";
pub const ENV_BWRAP_BIN: &str = "KILN_MANTLE_BWRAP_BIN";
pub const ENV_STORE_DIR: &str = "KILN_MANTLE_STORE";
pub const ENV_STATE_DIR: &str = "KILN_MANTLE_STATE";
pub const ENV_STORE_PREFIX: &str = "KILN_MANTLE_STORE_PREFIX";
pub const ENV_RUST_CACHE_SOCKET: &str = "KILN_MANTLE_RUST_CACHE_SOCKET";
pub const ENV_BUILDERS_FILE: &str = "KILN_MANTLE_BUILDERS_FILE";
pub const ENV_PROJECTS_FILE: &str = "KILN_MANTLE_PROJECTS_FILE";
pub const ENV_CANARY_PLAN: &str = "KILN_MANTLE_CANARY_PLAN";

/// Wire contract for `GET /api/mantle/status` and `POST /api/mantle/canary`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MantleStatus {
    pub schema: String,
    pub available: bool,
    pub doctor_ok: bool,
    pub mantle_bin: Option<String>,
    pub bwrap_bin: Option<String>,
    pub store_dir: String,
    pub state_dir: String,
    pub rust_cache_socket: String,
    pub rust_cache_online: bool,
    pub builder_pool: Vec<MantleBuilderEntry>,
    pub enrolled_projects: Vec<String>,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub last_build: Option<MantleLastBuild>,
    #[serde(default)]
    pub recent_builds: Vec<MantleLastBuild>,
    #[serde(default)]
    pub last_cache_diff: Option<MantleCacheDiffSummary>,
    #[serde(default)]
    pub reproducibility: MantleReproducibilityState,
    #[serde(default)]
    pub provenance: Option<MantleProvenanceChain>,
}

/// One configured Mantle builder host in `builder_pool`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MantleBuilderEntry {
    pub host: String,
    pub address: String,
    pub role: String,
    pub online: bool,
}

/// Summary of the most recent canary build executed in-process.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MantleLastBuild {
    pub plan: String,
    pub outcome: String,
    pub cache: String,
    pub receipt_identity: Option<String>,
    pub nar_sha256: Option<String>,
    pub nar_size: Option<u64>,
    pub observed_at_ms: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DoctorCacheEntry {
    pub ok: bool,
    pub checked_at_mono_ms: u64,
}

/// In-process Mantle doctor TTL cache + canary/build telemetry counters.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MantleMetricsState {
    pub doctor_cache: Option<DoctorCacheEntry>,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub last_build: Option<MantleLastBuild>,
    pub recent_builds: VecDeque<MantleLastBuild>,
    pub last_cache_diff: Option<MantleCacheDiffSummary>,
    pub reproducibility: MantleReproducibilityState,
    pub provenance: Option<MantleProvenanceChain>,
}

impl MantleMetricsState {
    #[must_use]
    pub const fn cached_doctor_ok(&self, now_mono_ms: u64, ttl_ms: u64) -> Option<bool> {
        is_doctor_cache_fresh(self.doctor_cache, now_mono_ms, ttl_ms)
    }

    pub const fn update_doctor_cache(&mut self, ok: bool, checked_at_mono_ms: u64) {
        self.doctor_cache = Some(DoctorCacheEntry {
            ok,
            checked_at_mono_ms,
        });
    }

    pub fn record_observation(
        &mut self,
        plan: &str,
        observation: &BuildEvaluationObservation,
        observed_at_ms: u64,
    ) {
        match observation.cache_kind {
            BuildCacheKind::None => {
                self.cache_misses = self.cache_misses.saturating_add(1);
            }
            BuildCacheKind::Local | BuildCacheKind::Substitution => {
                self.cache_hits = self.cache_hits.saturating_add(1);
            }
        }
        let outcome = outcome_label(observation.outcome).to_owned();
        let cache = cache_kind_label(observation.cache_kind).to_owned();
        let receipt_identity = observation
            .receipt_identity
            .as_ref()
            .map(|id| format!("b3:{}", id.as_str()));
        let store_facts = observation
            .products
            .iter()
            .find_map(|product| product.store.as_ref());
        let nar_sha256 = store_facts.map(|facts| facts.nar_sha256.clone());
        let nar_size = store_facts.map(|facts| facts.nar_size);
        let current = MantleLastBuild {
            plan: plan.to_owned(),
            outcome,
            cache,
            receipt_identity,
            nar_sha256,
            nar_size,
            observed_at_ms,
        };
        let previous = self.last_build.as_ref();
        self.last_cache_diff = Some(compute_cache_diff(previous, &current, observation));
        self.reproducibility = compute_reproducibility(previous, &current, observation);
        self.provenance = Some(build_provenance_chain(&current, observation));
        self.recent_builds.push_front(current.clone());
        self.recent_builds.truncate(MAX_RECENT_BUILDS);
        self.last_build = Some(current);
    }

    /// Returns the latest computed cache-miss diff, or a clean empty/no-diff state.
    #[must_use]
    pub fn latest_diff(&self) -> MantleCacheDiffSummary {
        if let Some(diff) = &self.last_cache_diff {
            return diff.clone();
        }
        MantleCacheDiffSummary {
            previous_receipt: String::new(),
            current_receipt: self
                .last_build
                .as_ref()
                .and_then(|build| build.receipt_identity.clone())
                .unwrap_or_default(),
            changed_inputs: Vec::new(),
            summary: "No cache-miss diff recorded yet.".to_owned(),
        }
    }
}

/// Computes a bounded [`MantleCacheDiffSummary`] comparing the previous and current builds.
#[must_use]
pub fn compute_cache_diff(
    previous: Option<&MantleLastBuild>,
    current: &MantleLastBuild,
    observation: &BuildEvaluationObservation,
) -> MantleCacheDiffSummary {
    let previous_receipt = previous
        .and_then(|build| build.receipt_identity.clone())
        .unwrap_or_default();
    let current_receipt = current.receipt_identity.clone().unwrap_or_default();
    let mut changed_inputs = Vec::new();
    match previous {
        None => {
            if observation.cache_kind == BuildCacheKind::None {
                changed_inputs.push("initial_build: no prior receipt recorded".to_owned());
            } else {
                changed_inputs.push(format!(
                    "cache_{}: warm artifact from prior store state",
                    current.cache
                ));
            }
        }
        Some(prev) => {
            if prev.plan != current.plan {
                changed_inputs.push(format!("plan changed: {} -> {}", prev.plan, current.plan));
            }
            if prev.receipt_identity != current.receipt_identity {
                changed_inputs.push("receipt_identity changed".to_owned());
            }
            if prev.nar_sha256 != current.nar_sha256 {
                changed_inputs.push("output_nar_sha256 changed".to_owned());
            }
            if prev.nar_size != current.nar_size {
                changed_inputs.push(format!(
                    "output_nar_size changed: {:?} -> {:?}",
                    prev.nar_size, current.nar_size
                ));
            }
            if prev.outcome != current.outcome {
                changed_inputs.push(format!(
                    "outcome changed: {} -> {}",
                    prev.outcome, current.outcome
                ));
            }
        }
    }
    if observation.cache_kind == BuildCacheKind::None {
        for input in &observation.inputs {
            if changed_inputs.len() >= MAX_DIFF_REASONS {
                break;
            }
            let preview_len = input.nar_sha256.len().min(12);
            let digest_preview = input.nar_sha256.get(..preview_len).unwrap_or("");
            changed_inputs.push(format!("input:{} ({digest_preview})", input.path));
        }
    }
    if changed_inputs.is_empty() {
        if observation.cache_kind == BuildCacheKind::None {
            changed_inputs.push("rebuild_triggered: identical receipt/output metadata".to_owned());
        } else {
            changed_inputs.push("cache_hit: inputs and outputs unchanged".to_owned());
        }
    }
    changed_inputs.truncate(MAX_DIFF_REASONS);
    let summary = match previous {
        None => format!("{} ({}) — baseline build recorded", current.plan, current.cache),
        Some(_) if !current_receipt.is_empty() && previous_receipt == current_receipt => {
            format!("{} ({}) — receipt unchanged", current.plan, current.cache)
        }
        Some(_) => format!(
            "{} ({}) — {} change(s) vs prior build",
            current.plan,
            current.cache,
            changed_inputs.len()
        ),
    };
    MantleCacheDiffSummary {
        previous_receipt,
        current_receipt,
        changed_inputs,
        summary,
    }
}

/// Derives the reproducibility state from rebuild observations and consecutive receipt/NAR checks.
#[must_use]
pub fn compute_reproducibility(
    previous: Option<&MantleLastBuild>,
    current: &MantleLastBuild,
    observation: &BuildEvaluationObservation,
) -> MantleReproducibilityState {
    if observation
        .rebuild
        .iter()
        .any(|check| check.check == RebuildCheck::Differed)
    {
        return MantleReproducibilityState::Equivocation;
    }
    if let Some(prev) = previous
        && prev.plan == current.plan
        && prev.receipt_identity.is_some()
        && prev.receipt_identity == current.receipt_identity
        && prev.nar_sha256.is_some()
        && current.nar_sha256.is_some()
        && prev.nar_sha256 != current.nar_sha256
    {
        return MantleReproducibilityState::Equivocation;
    }
    if observation
        .rebuild
        .iter()
        .any(|check| check.check == RebuildCheck::Matched)
    {
        return MantleReproducibilityState::VerifiedDualHost;
    }
    if observation.outcome == BuildEvaluationOutcome::Success {
        MantleReproducibilityState::SingleHost
    } else {
        MantleReproducibilityState::None
    }
}

/// Builds the cryptographic provenance chain (`commit -> aterm -> nar -> host`) for a build.
#[must_use]
pub fn build_provenance_chain(
    current: &MantleLastBuild,
    observation: &BuildEvaluationObservation,
) -> MantleProvenanceChain {
    let commit_sha = observation.pipeline_revision.as_str().to_owned();
    let aterm_hash = observation.derivation_identity.as_ref().map_or_else(
        || format!("b3:{}", observation.plan_identity.as_str()),
        |id| format!("b3:{}", id.as_str()),
    );
    let nar_sha256 = current.nar_sha256.clone().unwrap_or_default();
    let builder_hex = observation.builder_identity.as_str();
    let builder_preview = builder_hex.get(..builder_hex.len().min(12)).unwrap_or("");
    let host_system_path = format!("{}:b3:{builder_preview}", observation.platform.as_str());
    MantleProvenanceChain {
        commit_sha,
        aterm_hash,
        nar_sha256,
        host_system_path,
    }
}

#[must_use]
pub const fn is_doctor_cache_fresh(
    entry: Option<DoctorCacheEntry>,
    now_mono_ms: u64,
    ttl_ms: u64,
) -> Option<bool> {
    let Some(entry) = entry else {
        return None;
    };
    if now_mono_ms.saturating_sub(entry.checked_at_mono_ms) < ttl_ms {
        Some(entry.ok)
    } else {
        None
    }
}

#[must_use]
pub const fn outcome_label(outcome: BuildEvaluationOutcome) -> &'static str {
    match outcome {
        BuildEvaluationOutcome::Success => "success",
        BuildEvaluationOutcome::Failed => "failed",
        BuildEvaluationOutcome::Cancelled => "cancelled",
        BuildEvaluationOutcome::TimedOut => "timed_out",
        BuildEvaluationOutcome::ProviderError => "provider_error",
        BuildEvaluationOutcome::Unknown => "unknown",
    }
}

#[must_use]
pub const fn cache_kind_label(cache: BuildCacheKind) -> &'static str {
    match cache {
        BuildCacheKind::None => "miss",
        BuildCacheKind::Local => "local_hit",
        BuildCacheKind::Substitution => "substitution_hit",
    }
}

/// Pure parser for `mantle --json doctor` stdout + exit code.
#[must_use]
pub fn parse_doctor_ok(stdout: &[u8], exit_code: Option<i32>) -> bool {
    if exit_code != Some(0) {
        return false;
    }
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(stdout) else {
        return false;
    };
    value
        .get("ok")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

#[derive(Deserialize)]
struct BuildersFileDocument {
    #[serde(default)]
    schema: Option<String>,
    builders: Vec<RawBuilderEntry>,
}

#[derive(Deserialize)]
struct RawBuilderEntry {
    host: String,
    address: String,
    role: String,
    #[serde(default)]
    online: Option<bool>,
}

/// Parse `KILN_MANTLE_BUILDERS_FILE` JSON (`kiln.mantle-builders.v1` or raw array).
///
/// # Errors
/// Returns a static error code when the document is malformed, uses an unknown
/// schema, or exceeds `MAX_BUILDERS`.
pub fn parse_builders_json(bytes: &[u8]) -> Result<Vec<MantleBuilderEntry>, &'static str> {
    if bytes.len() > MAX_CONFIG_FILE_BYTES {
        return Err("mantle_builders_too_large");
    }
    let raw_entries = if let Ok(doc) = serde_json::from_slice::<BuildersFileDocument>(bytes) {
        if let Some(schema) = doc.schema.as_deref()
            && schema != BUILDERS_FILE_SCHEMA
        {
            return Err("mantle_builders_schema_mismatch");
        }
        doc.builders
    } else if let Ok(entries) = serde_json::from_slice::<Vec<RawBuilderEntry>>(bytes) {
        entries
    } else {
        return Err("mantle_builders_malformed");
    };
    if raw_entries.len() > MAX_BUILDERS {
        return Err("mantle_builders_limit_exceeded");
    }
    let mut out = Vec::with_capacity(raw_entries.len());
    for entry in raw_entries {
        if entry.host.trim().is_empty() || entry.address.trim().is_empty() {
            return Err("mantle_builders_entry_invalid");
        }
        out.push(MantleBuilderEntry {
            host: entry.host,
            address: entry.address,
            role: entry.role,
            online: entry.online.unwrap_or(false),
        });
    }
    Ok(out)
}

/// Reconcile builder pool liveness against live `kiln-fleet` `/v1/machines` telemetry.
///
/// When fleet telemetry is available, a builder is marked `online` iff the matching
/// fleet machine reports `health == "available"` and `draining == false`. When fleet
/// telemetry is unavailable, only the local coordinator builder falls back to
/// `local_doctor_ok`; unverified peers stay `false`.
pub fn reconcile_builder_liveness(
    builders: &mut [MantleBuilderEntry],
    fleet_machines: Option<&serde_json::Value>,
    local_doctor_ok: bool,
) {
    let machine_list = fleet_machines.and_then(|value| {
        value
            .get("machines")
            .and_then(serde_json::Value::as_array)
            .or_else(|| value.as_array())
    });
    for builder in builders {
        if let Some(machines) = machine_list {
            let live = machines.iter().find(|entry| {
                entry
                    .get("machine")
                    .or_else(|| entry.get("name"))
                    .or_else(|| entry.get("host"))
                    .and_then(serde_json::Value::as_str)
                    == Some(builder.host.as_str())
            });
            builder.online = match live {
                Some(entry) => {
                    let available = entry
                        .get("health")
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|health| health.eq_ignore_ascii_case("available"));
                    let draining = entry
                        .get("draining")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false);
                    available && !draining
                }
                None => false,
            };
        } else if builder.role.contains("coordinator") {
            builder.online = local_doctor_ok;
        }
    }
}

/// One enrolled Mantle project entry loaded from `KILN_MANTLE_PROJECTS_FILE`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MantleProjectConfig {
    pub name: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub plan: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawProjectEntry {
    Named {
        name: String,
        #[serde(default)]
        path: Option<String>,
        #[serde(default)]
        plan: Option<String>,
    },
    Plain(String),
}

#[derive(Deserialize)]
struct ProjectsFileDocument {
    #[serde(default)]
    schema: Option<String>,
    projects: Vec<RawProjectEntry>,
}

/// Parse `KILN_MANTLE_PROJECTS_FILE` JSON into full [`MantleProjectConfig`] records.
///
/// # Errors
/// Returns a static error code when the document is malformed, uses an unknown
/// schema, or exceeds `MAX_ENROLLED_PROJECTS`.
pub fn parse_project_configs_json(bytes: &[u8]) -> Result<Vec<MantleProjectConfig>, &'static str> {
    if bytes.len() > MAX_CONFIG_FILE_BYTES {
        return Err("mantle_projects_too_large");
    }
    let raw_entries = if let Ok(doc) = serde_json::from_slice::<ProjectsFileDocument>(bytes) {
        if let Some(schema) = doc.schema.as_deref()
            && schema != PROJECTS_FILE_SCHEMA
        {
            return Err("mantle_projects_schema_mismatch");
        }
        doc.projects
    } else if let Ok(entries) = serde_json::from_slice::<Vec<RawProjectEntry>>(bytes) {
        entries
    } else {
        return Err("mantle_projects_malformed");
    };
    if raw_entries.len() > MAX_ENROLLED_PROJECTS {
        return Err("mantle_projects_limit_exceeded");
    }
    let mut out = Vec::with_capacity(raw_entries.len());
    for entry in raw_entries {
        let cfg = match entry {
            RawProjectEntry::Named { name, path, plan } => MantleProjectConfig { name, path, plan },
            RawProjectEntry::Plain(name) => MantleProjectConfig {
                name,
                path: None,
                plan: None,
            },
        };
        if cfg.name.trim().is_empty() {
            return Err("mantle_projects_entry_invalid");
        }
        out.push(cfg);
    }
    Ok(out)
}

/// Parse `KILN_MANTLE_PROJECTS_FILE` JSON (`kiln.mantle-projects.v1` or string array).
///
/// # Errors
/// Returns a static error code when the document is malformed, uses an unknown
/// schema, or exceeds `MAX_ENROLLED_PROJECTS`.
pub fn parse_projects_json(bytes: &[u8]) -> Result<Vec<String>, &'static str> {
    parse_project_configs_json(bytes)
        .map(|configs| configs.into_iter().map(|cfg| cfg.name).collect())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MantleBuildRequestDoc {
    project: String,
}

/// Validates a project name for `POST /api/mantle/build` and cockpit forms,
/// rejecting empty names, path traversal, separators, and control characters.
///
/// # Errors
/// Returns `"mantle_project_name_invalid"` when the name fails strict validation.
pub fn validate_project_name(name: &str) -> Result<&str, &'static str> {
    if name.is_empty()
        || name.len() > MAX_PROJECT_NAME_BYTES
        || name.starts_with('.')
        || name.contains("..")
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err("mantle_project_name_invalid");
    }
    Ok(name)
}

/// Parses and strictly validates a `POST /api/mantle/build` JSON body (`{"project":"<name>"}`).
///
/// # Errors
/// Returns a static error code when the body is oversized, malformed, or contains an unsafe project name.
pub fn parse_build_request_json(bytes: &[u8]) -> Result<String, &'static str> {
    if bytes.is_empty() || bytes.len() > MAX_BUILD_REQUEST_BYTES {
        return Err("mantle_build_request_invalid");
    }
    let doc = serde_json::from_slice::<MantleBuildRequestDoc>(bytes)
        .map_err(|_| "mantle_build_request_invalid")?;
    let _ = validate_project_name(&doc.project)?;
    Ok(doc.project)
}

/// Looks up `requested` in the allowlisted `projects` list loaded from `mantle-projects.json`.
#[must_use]
pub fn select_allowlisted_project<'a>(
    projects: &'a [MantleProjectConfig],
    requested: &str,
) -> Option<&'a MantleProjectConfig> {
    projects.iter().find(|entry| entry.name == requested)
}

#[derive(Serialize)]
struct StoreIdentityDocument<'a> {
    schema: &'static str,
    store_path: &'a str,
    store_prefix: &'a str,
    state_path: &'a str,
}

/// Canonical JSON bytes written to the Mantle store-identity file before adapter admission.
///
/// # Errors
/// Returns an error if serialization fails.
pub fn canonical_store_identity_bytes(
    store_path: &str,
    store_prefix: &str,
    state_path: &str,
) -> Result<Vec<u8>, &'static str> {
    let doc = StoreIdentityDocument {
        schema: STORE_IDENTITY_SCHEMA,
        store_path,
        store_prefix,
        state_path,
    };
    serde_json::to_vec(&doc).map_err(|_| "mantle_store_identity_encode_failed")
}

/// Observed host facts combined with in-process metrics to build [`MantleStatus`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MantleHostFacts {
    pub mantle_bin: Option<String>,
    pub bwrap_bin: Option<String>,
    pub doctor_ok: bool,
    pub store_dir: String,
    pub state_dir: String,
    pub rust_cache_socket: String,
    pub rust_cache_online: bool,
    pub builder_pool: Vec<MantleBuilderEntry>,
    pub enrolled_projects: Vec<String>,
}

/// Assemble the wire `MantleStatus` snapshot from observed host facts + in-process state.
#[must_use]
pub fn build_status_snapshot(
    facts: MantleHostFacts,
    metrics: &MantleMetricsState,
) -> MantleStatus {
    let available = facts.mantle_bin.is_some();
    MantleStatus {
        schema: MANTLE_STATUS_SCHEMA.to_owned(),
        available,
        doctor_ok: available && facts.doctor_ok,
        mantle_bin: facts.mantle_bin,
        bwrap_bin: facts.bwrap_bin,
        store_dir: facts.store_dir,
        state_dir: facts.state_dir,
        rust_cache_socket: facts.rust_cache_socket,
        rust_cache_online: facts.rust_cache_online,
        builder_pool: facts.builder_pool,
        enrolled_projects: facts.enrolled_projects,
        cache_hits: metrics.cache_hits,
        cache_misses: metrics.cache_misses,
        last_build: metrics.last_build.clone(),
        recent_builds: metrics
            .recent_builds
            .iter()
            .take(MAX_RECENT_BUILDS)
            .cloned()
            .collect(),
        last_cache_diff: metrics.last_cache_diff.clone(),
        reproducibility: metrics.reproducibility,
        provenance: metrics.provenance.clone(),
    }
}
