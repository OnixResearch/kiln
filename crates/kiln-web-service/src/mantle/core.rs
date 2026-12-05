use kiln_core::build::{BuildCacheKind, BuildEvaluationObservation, BuildEvaluationOutcome};
use serde::{Deserialize, Serialize};

pub const MANTLE_STATUS_SCHEMA: &str = "kiln.mantle-status.v1";
pub const BUILDERS_FILE_SCHEMA: &str = "kiln.mantle-builders.v1";
pub const PROJECTS_FILE_SCHEMA: &str = "kiln.mantle-projects.v1";
pub const STORE_IDENTITY_SCHEMA: &str = "kiln.mantle-store-identity.v1";

pub const DOCTOR_CACHE_TTL_MS: u64 = 30_000;
pub const MAX_CONFIG_FILE_BYTES: usize = 64 * 1024;
pub const MAX_BUILDERS: usize = 64;
pub const MAX_ENROLLED_PROJECTS: usize = 256;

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

/// In-process Mantle doctor TTL cache + canary telemetry counters.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MantleMetricsState {
    pub doctor_cache: Option<DoctorCacheEntry>,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub last_build: Option<MantleLastBuild>,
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
        self.last_build = Some(MantleLastBuild {
            plan: plan.to_owned(),
            outcome,
            cache,
            receipt_identity,
            nar_sha256,
            nar_size,
            observed_at_ms,
        });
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

#[derive(Deserialize)]
#[serde(untagged)]
enum RawProjectEntry {
    Named { name: String },
    Plain(String),
}

#[derive(Deserialize)]
struct ProjectsFileDocument {
    #[serde(default)]
    schema: Option<String>,
    projects: Vec<RawProjectEntry>,
}

/// Parse `KILN_MANTLE_PROJECTS_FILE` JSON (`kiln.mantle-projects.v1` or string array).
///
/// # Errors
/// Returns a static error code when the document is malformed, uses an unknown
/// schema, or exceeds `MAX_ENROLLED_PROJECTS`.
pub fn parse_projects_json(bytes: &[u8]) -> Result<Vec<String>, &'static str> {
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
        let name = match entry {
            RawProjectEntry::Named { name } | RawProjectEntry::Plain(name) => name,
        };
        if name.trim().is_empty() {
            return Err("mantle_projects_entry_invalid");
        }
        out.push(name);
    }
    Ok(out)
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
    }
}
