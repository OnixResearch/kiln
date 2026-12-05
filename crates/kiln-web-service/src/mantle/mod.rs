//! Live Mantle executor status & canary build API (`GET /api/mantle/status`, `POST /api/mantle/canary`).
//!
//! Pure data/parsing/projection lives in [`core`]; this shell owns bounded file reads,
//! executable discovery via `crate::host`, TTL-cached `mantle --json doctor`, and
//! `MantleAdapter::new_operator_host` canary execution.

pub mod core;

#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use bounded_exec::{
    CommandSpec, Disposition, EnvironmentMode, ExecutionLimits, Input, OutcomePolicy, RunRequest,
    TerminationScope, run as run_bounded,
};
use kiln_adapter_mantle::{
    BoundedMantleRuntime, MantleAdapter, MantleAdapterLimits, MantleProfile, MantleRuntime,
    MantleRuntimeBinding, PlacementError,
};
use kiln_core::build::{BuildEffectPlan, BuildEvaluationObservation};
use kiln_core::types::{
    Alias, AttemptId, CandidateId, ContentId, EffectId, PipelineRevisionId, ProviderProfileId,
};
use kiln_provider_api::BuildPort;

pub const STATUS_ROUTE: &str = "/api/mantle/status";
pub const CANARY_ROUTE: &str = "/api/mantle/canary";
pub const BUILD_ROUTE: &str = "/api/mantle/build";
pub const DIFF_ROUTE: &str = "/api/mantle/diff";

const DOCTOR_TIMEOUT_MS: u64 = 15_000;
const CANARY_TIMEOUT_MS: u64 = 120_000;
const POLL_INTERVAL_MS: u64 = 10;
const TEARDOWN_TIMEOUT_MS: u64 = 2_000;
const MAX_REPORT_BYTES: usize = 2 * 1024 * 1024;
const MAX_STDERR_BYTES: usize = 256 * 1024;
const MAX_LOG_BYTES: usize = 1024 * 1024;
const MAX_EXECUTABLE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_PLAN_BYTES: u64 = 1024 * 1024;
const MAX_STORE_IDENTITY_BYTES: u64 = 64 * 1024;

const STORE_IDENTITY_FILENAME: &str = "kiln-web-mantle-store-identity.json";
const PROFILE_ID: &str = "mantle-web-canary";
const REVISION_LABEL: &str = "mantle-web-v1";
const PLATFORM_LINUX_X86_64: &str = "x86_64-linux";
const POLICY_DOMAIN: &str = "kiln.mantle.web.policy.v1";
const BUILDER_DOMAIN: &str = "kiln.mantle.web.builder.v1";
const WORKER_DOMAIN: &str = "kiln.mantle.web.worker.v1";
const IDEMPOTENCY_DOMAIN: &str = "kiln.mantle.web.idempotency.v1";
const DISPATCH_DERIVATION_DOMAIN: &str = "kiln.mantle.web.dispatch-derivation.v1";
const CURRENT_SYSTEM_SYMLINK: &str = "/run/current-system";

const DEFAULT_SYSTEM_BIN_DIRS: &[&str] = &["/run/current-system/sw/bin", "/usr/bin", "/bin"];

/// Thread-safe in-process state for Mantle doctor TTL caching and canary telemetry.
#[derive(Debug, Default)]
pub struct MantleService {
    state: Mutex<core::MantleMetricsState>,
    canary_exec: Mutex<()>,
}

impl MantleService {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Observe current Mantle availability, TTL-cached doctor status, builders, projects,
    /// and in-process canary counters.
    #[must_use]
    pub(crate) fn status_snapshot(&self, fleet: Option<&crate::fleet::Client>) -> core::MantleStatus {
        let cfg = HostMantleConfig::from_host_env();
        let now_mono = crate::host::mono_ms();
        let doctor_ok = match (&cfg.mantle_bin, self.cached_doctor_ok(now_mono)) {
            (None, _) => false,
            (Some(_), Some(cached)) => cached,
            (Some(mantle_bin), None) => {
                let fresh = run_bounded_doctor(
                    mantle_bin,
                    cfg.bwrap_bin.as_deref(),
                    Path::new(&cfg.store_dir),
                    Path::new(&cfg.state_dir),
                );
                if let Ok(mut guard) = self.state.lock() {
                    guard.update_doctor_cache(fresh, now_mono);
                }
                fresh
            }
        };
        self.build_snapshot(&cfg, doctor_ok, fleet)
    }

    /// Execute the configured Mantle canary derivation through `MantleAdapter::new_operator_host`,
    /// update in-process hit/miss/last-build metrics, and return the updated `MantleStatus`.
    ///
    /// # Errors
    /// Returns `(http_status, error_code)` when Mantle is unavailable, the canary plan is missing,
    /// or adapter admission/dispatch fails.
    pub(crate) fn run_canary(
        &self,
        fleet: Option<&crate::fleet::Client>,
    ) -> Result<core::MantleStatus, (u16, &'static str)> {
        let _exec_guard = self
            .canary_exec
            .lock()
            .map_err(|_| (503, "mantle_canary_lock_poisoned"))?;
        let cfg = HostMantleConfig::from_host_env();
        let Some(mantle_bin) = cfg.mantle_bin.as_deref() else {
            return Err((503, "mantle_unavailable"));
        };
        let plan_path = PathBuf::from(&cfg.canary_plan);
        if !plan_path.is_absolute() || !plan_path.is_file() {
            return Err((503, "mantle_canary_plan_missing"));
        }
        let placement = plan_live_fleet_dispatch(&cfg, &cfg.canary_plan, &plan_path, fleet, true)?;
        let observation = execute_canary_build(
            mantle_bin,
            cfg.bwrap_bin.as_deref(),
            &plan_path,
            Path::new(&cfg.store_dir),
            Path::new(&cfg.state_dir),
            Path::new(&cfg.store_prefix),
        )?;
        let now_wall = crate::host::wall_ms();
        let now_mono = crate::host::mono_ms();
        let doctor_ok = observation.outcome == kiln_core::build::BuildEvaluationOutcome::Success;
        let host_system_path = read_current_system_path();
        let host_id = placement
            .as_ref()
            .map_or("local", |decision| decision.selected_host.as_str())
            .to_owned();
        if let Ok(mut guard) = self.state.lock() {
            guard.record_observation_with_context(
                &cfg.canary_plan,
                &observation,
                now_wall,
                core::ObservationRecordContext {
                    store_prefix: &cfg.store_prefix,
                    host_id: &host_id,
                    host_system_path: host_system_path.as_deref(),
                    placement,
                },
            );
            if doctor_ok {
                guard.update_doctor_cache(true, now_mono);
            }
        }
        Ok(self.build_snapshot(&cfg, doctor_ok, fleet))
    }

    /// Execute a Mantle build for one strictly allowlisted project from `mantle-projects.json`,
    /// serialized behind `canary_exec`, planning live builder placement via `FleetMantleScheduler`,
    /// recording the result in the bounded `recent_builds` ring buffer and computing a causal
    /// cache-miss diff against the previous receipt.
    ///
    /// # Errors
    /// Returns `(http_status, error_code)` when the project name is invalid (400), not enrolled
    /// in the allowlist (404), or Mantle / placement / plan execution fails (503).
    pub(crate) fn run_project_build(
        &self,
        project: &str,
        fleet: Option<&crate::fleet::Client>,
    ) -> Result<core::MantleStatus, (u16, &'static str)> {
        let project = core::validate_project_name(project).map_err(|code| (400, code))?;
        let _exec_guard = self
            .canary_exec
            .lock()
            .map_err(|_| (503, "mantle_build_lock_poisoned"))?;
        let cfg = HostMantleConfig::from_host_env();
        let allowlist = load_project_configs(&cfg);
        let Some(entry) = core::select_allowlisted_project(&allowlist, project) else {
            return Err((404, "mantle_project_not_enrolled"));
        };
        let Some(mantle_bin) = cfg.mantle_bin.as_deref() else {
            return Err((503, "mantle_unavailable"));
        };
        let plan_path = resolve_project_plan_path(entry, &cfg.canary_plan)
            .ok_or((503, "mantle_project_plan_missing"))?;
        let plan_label = format!("project:{project}");
        let placement = plan_live_fleet_dispatch(&cfg, &plan_label, &plan_path, fleet, true)?;
        let observation = execute_canary_build(
            mantle_bin,
            cfg.bwrap_bin.as_deref(),
            &plan_path,
            Path::new(&cfg.store_dir),
            Path::new(&cfg.state_dir),
            Path::new(&cfg.store_prefix),
        )?;
        let now_wall = crate::host::wall_ms();
        let now_mono = crate::host::mono_ms();
        let doctor_ok = observation.outcome == kiln_core::build::BuildEvaluationOutcome::Success;
        let host_system_path = read_current_system_path();
        let host_id = placement
            .as_ref()
            .map_or("local", |decision| decision.selected_host.as_str())
            .to_owned();
        if let Ok(mut guard) = self.state.lock() {
            guard.record_observation_with_context(
                &plan_label,
                &observation,
                now_wall,
                core::ObservationRecordContext {
                    store_prefix: &cfg.store_prefix,
                    host_id: &host_id,
                    host_system_path: host_system_path.as_deref(),
                    placement,
                },
            );
            if doctor_ok {
                guard.update_doctor_cache(true, now_mono);
            }
        }
        Ok(self.build_snapshot(&cfg, doctor_ok, fleet))
    }

    /// Returns the latest computed cache-miss diff between consecutive Mantle builds.
    #[must_use]
    pub(crate) fn latest_diff(&self) -> kiln_ui_core::mantle_snapshot::MantleCacheDiffSummary {
        self.state
            .lock()
            .map(|guard| guard.latest_diff())
            .unwrap_or_default()
    }

    fn cached_doctor_ok(&self, now_mono: u64) -> Option<bool> {
        let guard = self.state.lock().ok()?;
        guard.cached_doctor_ok(now_mono, core::DOCTOR_CACHE_TTL_MS)
    }

    fn build_snapshot(
        &self,
        cfg: &HostMantleConfig,
        doctor_ok: bool,
        fleet: Option<&crate::fleet::Client>,
    ) -> core::MantleStatus {
        let metrics = self
            .state
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default();
        let rust_cache_online = is_unix_socket(Path::new(&cfg.rust_cache_socket));
        let (mut builder_pool, cas_peers) = load_builders_and_cas_peers(cfg);
        if builder_pool.is_empty()
            && let Some(peers_cfg) = &cas_peers
        {
            builder_pool = peers_cfg
                .peers
                .iter()
                .map(|peer| core::MantleBuilderEntry {
                    host: peer.host.clone(),
                    address: peer.address.clone(),
                    role: peer.role.clone(),
                    online: false,
                })
                .collect();
        }
        let fleet_machines = fetch_fleet_machines_json(fleet);
        core::reconcile_builder_liveness(
            &mut builder_pool,
            fleet_machines.as_ref(),
            doctor_ok,
        );
        let cas_peer_health = self.resolve_cas_peer_health(cas_peers.as_ref());
        core::reconcile_cas_peer_health(
            &mut builder_pool,
            &cas_peer_health,
            fleet_machines.is_some(),
        );
        let enrolled_projects = cfg
            .projects_file
            .as_deref()
            .and_then(|path| read_bounded_file(Path::new(path), core::MAX_CONFIG_FILE_BYTES))
            .and_then(|bytes| core::parse_projects_json(&bytes).ok())
            .unwrap_or_default();
        let host_system_path = read_current_system_path();
        core::build_status_snapshot(
            core::MantleHostFacts {
                mantle_bin: cfg
                    .mantle_bin
                    .as_ref()
                    .map(|path| path.display().to_string()),
                bwrap_bin: cfg
                    .bwrap_bin
                    .as_ref()
                    .map(|path| path.display().to_string()),
                doctor_ok,
                store_dir: cfg.store_dir.clone(),
                state_dir: cfg.state_dir.clone(),
                rust_cache_socket: cfg.rust_cache_socket.clone(),
                rust_cache_online,
                builder_pool,
                cas_peer_health,
                enrolled_projects,
                host_system_path,
            },
            &metrics,
        )
    }

    fn resolve_cas_peer_health(
        &self,
        cas_peers: Option<&core::MantleCasPeersConfig>,
    ) -> Vec<core::CasPeerHealth> {
        let Some(peers_cfg) = cas_peers else {
            return Vec::new();
        };
        if peers_cfg.peers.is_empty() {
            return Vec::new();
        }
        let now_mono = crate::host::mono_ms();
        if let Ok(guard) = self.state.lock()
            && let Some(cached) =
                guard.cached_cas_peer_health(now_mono, core::CAS_HEALTH_CACHE_TTL_MS)
        {
            return cached;
        }
        let timeout = Duration::from_millis(core::CAS_HEALTH_PROBE_TIMEOUT_MS);
        let probed = probe_cas_peers_bounded(&peers_cfg.peers, timeout);
        if let Ok(mut guard) = self.state.lock() {
            guard.update_cas_health_cache(probed.clone(), now_mono);
        }
        probed
    }
}

/// Probe one configured Tailscale Mantle CAS peer's `GET /v1/cas/health`
/// endpoint with strict connect/read/write timeouts and response byte bounds.
#[must_use]
pub(crate) fn probe_cas_peer_health(
    peer: &core::MantleCasPeer,
    timeout: Duration,
) -> core::CasPeerHealth {
    let Some((host, port, path)) = core::parse_cas_http_endpoint(&peer.cache_endpoint) else {
        return core::parse_cas_health_response(
            peer,
            None,
            &[],
            Some("cas_health_invalid_endpoint"),
        );
    };
    let Ok(mut addrs) = (host.as_str(), port).to_socket_addrs() else {
        return core::parse_cas_health_response(
            peer,
            None,
            &[],
            Some("cas_health_resolve_failed"),
        );
    };
    let Some(addr) = addrs.next() else {
        return core::parse_cas_health_response(
            peer,
            None,
            &[],
            Some("cas_health_resolve_empty"),
        );
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, timeout) else {
        return core::parse_cas_health_response(
            peer,
            None,
            &[],
            Some("cas_health_connect_failed"),
        );
    };
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nUser-Agent: kiln-web-service\r\nConnection: close\r\n\r\n"
    );
    if stream.write_all(request.as_bytes()).is_err() {
        return core::parse_cas_health_response(peer, None, &[], Some("cas_health_write_failed"));
    }
    let max_raw = core::MAX_CAS_HEALTH_RESPONSE_BYTES.saturating_add(1024);
    let mut raw = Vec::new();
    let read_result = stream
        .take(u64::try_from(max_raw).unwrap_or(u64::MAX))
        .read_to_end(&mut raw);
    if read_result.is_err() && raw.is_empty() {
        return core::parse_cas_health_response(peer, None, &[], Some("cas_health_read_failed"));
    }
    let Some((status_code, body)) = core::parse_http_status_and_body(&raw) else {
        return core::parse_cas_health_response(
            peer,
            None,
            &[],
            Some("cas_health_invalid_http_response"),
        );
    };
    core::parse_cas_health_response(peer, Some(status_code), body, None)
}

/// Probe all configured CAS peers concurrently in bounded time (`<= timeout`)
/// so offline peers cannot stall `/api/mantle/status`.
#[must_use]
pub(crate) fn probe_cas_peers_bounded(
    peers: &[core::MantleCasPeer],
    timeout: Duration,
) -> Vec<core::CasPeerHealth> {
    let bounded = peers.get(..peers.len().min(core::MAX_CAS_PEERS)).unwrap_or(&[]);
    std::thread::scope(|scope| {
        let handles: Vec<_> = bounded
            .iter()
            .map(|peer| scope.spawn(move || probe_cas_peer_health(peer, timeout)))
            .collect();
        handles
            .into_iter()
            .zip(bounded.iter())
            .map(|(handle, peer)| {
                handle.join().unwrap_or_else(|_| {
                    core::parse_cas_health_response(
                        peer,
                        None,
                        &[],
                        Some("cas_health_probe_panicked"),
                    )
                })
            })
            .collect()
    })
}

fn fetch_fleet_machines_json(fleet: Option<&crate::fleet::Client>) -> Option<serde_json::Value> {
    fleet.and_then(|client| {
        client
            .call("GET", "/v1/machines", None)
            .ok()
            .filter(|reply| (200..300).contains(&reply.status))
            .and_then(|reply| serde_json::from_slice(&reply.body).ok())
    })
}

/// HTTP handler for `GET /api/mantle/status`.
pub(crate) fn status_response(
    request: &crate::server::wire::framing::Request,
    service: &MantleService,
    fleet: Option<&crate::fleet::Client>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    if principal.role == crate::engine::Role::Worker {
        return crate::server::wire::framing::error_response(403, "mantle_status_forbidden");
    }
    if request.method != "GET" || !request.body.is_empty() {
        return crate::server::wire::framing::error_response(405, "mantle_status_read_only");
    }
    let snapshot = service.status_snapshot(fleet);
    encode_status_response(&snapshot)
}

/// HTTP handler for `POST /api/mantle/canary` (operator-only).
pub(crate) fn canary_response(
    request: &crate::server::wire::framing::Request,
    service: &MantleService,
    fleet: Option<&crate::fleet::Client>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    if principal.role != crate::engine::Role::Operator {
        return crate::server::wire::framing::error_response(403, "mantle_canary_operator_required");
    }
    if request.method != "POST" {
        return crate::server::wire::framing::error_response(405, "mantle_canary_post_only");
    }
    match service.run_canary(fleet) {
        Ok(snapshot) => encode_status_response(&snapshot),
        Err((status, code)) => crate::server::wire::framing::error_response(status, code),
    }
}

/// HTTP handler for `POST /api/mantle/build` (operator-only, allowlisted projects only).
pub(crate) fn build_response(
    request: &crate::server::wire::framing::Request,
    service: &MantleService,
    fleet: Option<&crate::fleet::Client>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    if principal.role != crate::engine::Role::Operator {
        return crate::server::wire::framing::error_response(403, "mantle_build_operator_required");
    }
    if request.method != "POST" {
        return crate::server::wire::framing::error_response(405, "mantle_build_post_only");
    }
    let project = match core::parse_build_request_json(&request.body) {
        Ok(project) => project,
        Err(code) => return crate::server::wire::framing::error_response(400, code),
    };
    match service.run_project_build(&project, fleet) {
        Ok(snapshot) => encode_status_response(&snapshot),
        Err((status, code)) => crate::server::wire::framing::error_response(status, code),
    }
}

/// HTTP handler for `GET /api/mantle/diff` (returns cache-miss diff between recent Mantle builds).
pub(crate) fn diff_response(
    request: &crate::server::wire::framing::Request,
    service: &MantleService,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    if principal.role == crate::engine::Role::Worker {
        return crate::server::wire::framing::error_response(403, "mantle_diff_forbidden");
    }
    if request.method != "GET" || !request.body.is_empty() {
        return crate::server::wire::framing::error_response(405, "mantle_diff_read_only");
    }
    let diff = service.latest_diff();
    match serde_json::to_vec(&diff) {
        Ok(body) => crate::engine::ApiResponse {
            status: 200,
            content_type: "application/json",
            body,
            download_name: None,
            headers: vec![("Cache-Control", "no-store".to_owned())],
        },
        Err(_) => crate::server::wire::framing::error_response(500, "mantle_diff_encode_failed"),
    }
}

fn load_project_configs(cfg: &HostMantleConfig) -> Vec<core::MantleProjectConfig> {
    cfg.projects_file
        .as_deref()
        .and_then(|path| read_bounded_file(Path::new(path), core::MAX_CONFIG_FILE_BYTES))
        .and_then(|bytes| core::parse_project_configs_json(&bytes).ok())
        .unwrap_or_default()
}

fn is_safe_absolute_file(path: &Path) -> bool {
    path.is_absolute()
        && !path
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
        && path.is_file()
}

fn resolve_project_plan_path(
    entry: &core::MantleProjectConfig,
    fallback_canary_plan: &str,
) -> Option<PathBuf> {
    if let Some(plan) = entry.plan.as_deref() {
        let candidate = PathBuf::from(plan);
        if is_safe_absolute_file(&candidate) {
            return Some(candidate);
        }
    }
    if let Some(repo_path) = entry.path.as_deref() {
        let root = Path::new(repo_path);
        if root.is_absolute()
            && !root
                .components()
                .any(|component| matches!(component, std::path::Component::ParentDir))
        {
            for rel in ["config/mantle-canary.ncl", "mantle.ncl"] {
                let candidate = root.join(rel);
                if is_safe_absolute_file(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }
    let fallback = PathBuf::from(fallback_canary_plan);
    is_safe_absolute_file(&fallback).then_some(fallback)
}

fn encode_status_response(snapshot: &core::MantleStatus) -> crate::engine::ApiResponse {
    match serde_json::to_vec(snapshot) {
        Ok(body) => crate::engine::ApiResponse {
            status: 200,
            content_type: "application/json",
            body,
            download_name: None,
            headers: vec![("Cache-Control", "no-store".to_owned())],
        },
        Err(_) => crate::server::wire::framing::error_response(500, "mantle_status_encode_failed"),
    }
}

struct HostMantleConfig {
    mantle_bin: Option<PathBuf>,
    bwrap_bin: Option<PathBuf>,
    store_dir: String,
    state_dir: String,
    store_prefix: String,
    rust_cache_socket: String,
    builders_file: Option<String>,
    cas_peers_file: String,
    projects_file: Option<String>,
    canary_plan: String,
}

impl HostMantleConfig {
    fn from_host_env() -> Self {
        let path_var = crate::host::env_var("PATH");
        let mantle_bin = crate::host::env_var(core::ENV_MANTLE_BIN)
            .filter(|value| !value.trim().is_empty())
            .map(PathBuf::from)
            .filter(|path| is_executable_file(path))
            .or_else(|| find_executable("mantle", path_var.as_deref()));
        let bwrap_bin = crate::host::env_var(core::ENV_BWRAP_BIN)
            .filter(|value| !value.trim().is_empty())
            .map(PathBuf::from)
            .filter(|path| is_executable_file(path))
            .or_else(|| find_executable("bwrap", path_var.as_deref()));
        let store_dir = non_empty_env(core::ENV_STORE_DIR)
            .unwrap_or_else(|| core::DEFAULT_STORE_DIR.to_owned());
        let state_dir = non_empty_env(core::ENV_STATE_DIR)
            .unwrap_or_else(|| core::DEFAULT_STATE_DIR.to_owned());
        let store_prefix = non_empty_env(core::ENV_STORE_PREFIX)
            .unwrap_or_else(|| core::DEFAULT_STORE_PREFIX.to_owned());
        let rust_cache_socket = non_empty_env(core::ENV_RUST_CACHE_SOCKET)
            .unwrap_or_else(|| core::DEFAULT_RUST_CACHE_SOCKET.to_owned());
        let builders_file = non_empty_env(core::ENV_BUILDERS_FILE);
        let cas_peers_file = non_empty_env(core::ENV_CAS_PEERS_FILE)
            .unwrap_or_else(|| core::DEFAULT_CAS_PEERS_FILE.to_owned());
        let projects_file = non_empty_env(core::ENV_PROJECTS_FILE);
        let canary_plan = non_empty_env(core::ENV_CANARY_PLAN)
            .unwrap_or_else(|| core::DEFAULT_CANARY_PLAN.to_owned());
        Self {
            mantle_bin,
            bwrap_bin,
            store_dir,
            state_dir,
            store_prefix,
            rust_cache_socket,
            builders_file,
            cas_peers_file,
            projects_file,
            canary_plan,
        }
    }
}

fn read_current_system_path() -> Option<String> {
    std::fs::read_link(Path::new(CURRENT_SYSTEM_SYMLINK))
        .ok()
        .map(|target| target.display().to_string())
        .filter(|value| !value.trim().is_empty())
}

fn load_builders_and_cas_peers(
    cfg: &HostMantleConfig,
) -> (
    Vec<core::MantleBuilderEntry>,
    Option<core::MantleCasPeersConfig>,
) {
    let builders = cfg
        .builders_file
        .as_deref()
        .and_then(|path| read_bounded_file(Path::new(path), core::MAX_CONFIG_FILE_BYTES))
        .and_then(|bytes| core::parse_builders_json(&bytes).ok())
        .unwrap_or_default();
    let cas_peers = read_bounded_file(Path::new(&cfg.cas_peers_file), core::MAX_CONFIG_FILE_BYTES)
        .and_then(|bytes| core::parse_cas_peers_json(&bytes).ok());
    (builders, cas_peers)
}

fn plan_live_fleet_dispatch(
    cfg: &HostMantleConfig,
    plan_label: &str,
    plan_path: &Path,
    fleet: Option<&crate::fleet::Client>,
    local_doctor_ok: bool,
) -> Result<Option<core::MantleDispatchPlacement>, (u16, &'static str)> {
    let (builders, cas_peers) = load_builders_and_cas_peers(cfg);
    let fleet_machines = fetch_fleet_machines_json(fleet);
    let candidates = core::build_fleet_candidates(
        &builders,
        cas_peers.as_ref(),
        fleet_machines.as_ref(),
        local_doctor_ok,
    );
    if candidates.is_empty() {
        return Ok(None);
    }
    let derivation_id = domain_content_id(
        DISPATCH_DERIVATION_DOMAIN,
        &format!("{plan_label}:{}", plan_path.display()),
    )?;
    match core::plan_build_dispatch(
        derivation_id,
        PLATFORM_LINUX_X86_64,
        BTreeSet::new(),
        &candidates,
    ) {
        Ok(placement) => Ok(Some(placement)),
        Err(PlacementError::NoEligibleBuilder | PlacementError::UnsupportedSystem { .. }) => {
            if fleet_machines.is_some() {
                Err((503, "mantle_no_eligible_builder"))
            } else {
                Ok(None)
            }
        }
        Err(PlacementError::EmptyPool) => Ok(None),
        Err(
            PlacementError::TooManyCandidates { .. }
            | PlacementError::TooManyRequiredInputs { .. }
            | PlacementError::TooManyWarmInputs { .. }
            | PlacementError::TooManySupportedSystems { .. }
            | PlacementError::InvalidRequest { .. },
        ) => Err((503, "mantle_dispatch_planning_failed")),
    }
}

fn non_empty_env(key: &str) -> Option<String> {
    crate::host::env_var(key).filter(|value| !value.trim().is_empty())
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    meta.is_file() && (meta.permissions().mode() & 0o111) != 0
}

fn is_unix_socket(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_socket())
}

fn find_executable(name: &str, path_var: Option<&str>) -> Option<PathBuf> {
    if let Some(paths) = path_var {
        for dir in paths.split(':').filter(|entry| !entry.is_empty()) {
            let candidate = Path::new(dir).join(name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    for dir in DEFAULT_SYSTEM_BIN_DIRS {
        let candidate = Path::new(dir).join(name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn read_bounded_file(path: &Path, max_bytes: usize) -> Option<Vec<u8>> {
    let meta = std::fs::metadata(path).ok()?;
    let max_u64 = u64::try_from(max_bytes).ok()?;
    if !meta.is_file() || meta.len() > max_u64 {
        return None;
    }
    std::fs::read(path).ok()
}

fn run_bounded_doctor(
    mantle_bin: &Path,
    bwrap_bin: Option<&Path>,
    store_dir: &Path,
    state_dir: &Path,
) -> bool {
    let Ok(outcome_policy) = OutcomePolicy::new(vec![0], true, true) else {
        return false;
    };
    let mut environment = Vec::new();
    if let Some(bwrap) = bwrap_bin {
        environment.push((
            OsString::from("SNIX_BUILD_BWRAP"),
            bwrap.as_os_str().to_os_string(),
        ));
    }
    let request = RunRequest {
        command: CommandSpec {
            program: mantle_bin.to_path_buf(),
            args: vec![
                OsString::from("--json"),
                OsString::from("--store"),
                store_dir.as_os_str().to_os_string(),
                OsString::from("--state-dir"),
                state_dir.as_os_str().to_os_string(),
                OsString::from("doctor"),
            ],
            current_dir: PathBuf::from("/"),
            environment_mode: EnvironmentMode::Clear,
            environment,
            input: Input::Null,
        },
        limits: ExecutionLimits {
            timeout_ms: DOCTOR_TIMEOUT_MS,
            stdin_max_bytes: 1,
            stdout_max_bytes: MAX_REPORT_BYTES,
            stderr_max_bytes: MAX_STDERR_BYTES,
            poll_interval_ms: POLL_INTERVAL_MS,
            teardown_timeout_ms: TEARDOWN_TIMEOUT_MS,
        },
        termination_scope: TerminationScope::ProcessGroup,
        outcome_policy,
    };
    let Ok(output) = run_bounded(request) else {
        return false;
    };
    if !matches!(
        output.disposition,
        Disposition::Succeeded | Disposition::ExitFailed
    ) {
        return false;
    }
    core::parse_doctor_ok(&output.stdout.bytes, output.exit_code)
}

const fn default_canary_limits() -> MantleAdapterLimits {
    MantleAdapterLimits {
        max_required_products: 32,
        max_products: 64,
        max_logs: 64,
        max_metrics: 64,
        max_request_bytes: 1_048_576,
        max_result_bytes: MAX_REPORT_BYTES,
        max_stderr_bytes: MAX_STDERR_BYTES,
        max_log_bytes: MAX_LOG_BYTES,
        max_executable_bytes: MAX_EXECUTABLE_BYTES,
        max_plan_bytes: MAX_PLAN_BYTES,
        max_store_identity_bytes: MAX_STORE_IDENTITY_BYTES,
        max_in_flight: 4,
        stdin_max_bytes: 1,
        timeout_milliseconds: CANARY_TIMEOUT_MS,
        poll_interval_milliseconds: POLL_INTERVAL_MS,
        teardown_timeout_milliseconds: TEARDOWN_TIMEOUT_MS,
    }
}

fn domain_content_id(domain: &str, payload: &str) -> Result<ContentId, (u16, &'static str)> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(domain.as_bytes());
    hasher.update(&[0]);
    hasher.update(payload.as_bytes());
    ContentId::from_blake3_hex(hasher.finalize().to_hex().as_str())
        .map_err(|_| (500, "mantle_identity_invalid"))
}

fn execute_canary_build(
    mantle_bin: &Path,
    bwrap_bin: Option<&Path>,
    plan_path: &Path,
    store_path: &Path,
    state_path: &Path,
    store_prefix: &Path,
) -> Result<BuildEvaluationObservation, (u16, &'static str)> {
    std::fs::create_dir_all(store_path).map_err(|_| (503, "mantle_store_dir_unavailable"))?;
    std::fs::create_dir_all(state_path).map_err(|_| (503, "mantle_state_dir_unavailable"))?;
    let store_str = store_path
        .to_str()
        .ok_or((400, "mantle_store_path_invalid"))?;
    let prefix_str = store_prefix
        .to_str()
        .ok_or((400, "mantle_prefix_path_invalid"))?;
    let state_str = state_path
        .to_str()
        .ok_or((400, "mantle_state_path_invalid"))?;
    let identity_bytes = core::canonical_store_identity_bytes(store_str, prefix_str, state_str)
        .map_err(|code| (500, code))?;
    let store_identity_path = state_path.join(STORE_IDENTITY_FILENAME);
    std::fs::write(&store_identity_path, &identity_bytes)
        .map_err(|_| (503, "mantle_store_identity_write_failed"))?;

    let runtime = BoundedMantleRuntime;
    let limits = default_canary_limits();
    let executable_identity = runtime
        .file_identity(mantle_bin, limits.max_executable_bytes)
        .map_err(|_| (503, "mantle_executable_hash_failed"))?;
    let plan_identity = runtime
        .file_identity(plan_path, limits.max_plan_bytes)
        .map_err(|_| (503, "mantle_plan_hash_failed"))?;
    let store_identity = runtime
        .file_identity(&store_identity_path, limits.max_store_identity_bytes)
        .map_err(|_| (503, "mantle_store_identity_hash_failed"))?;

    let policy_identity = domain_content_id(
        POLICY_DOMAIN,
        &format!("{prefix_str}:{store_str}:{state_str}"),
    )?;
    let builder_identity = domain_content_id(BUILDER_DOMAIN, executable_identity.as_str())?;
    let worker_identity = domain_content_id(WORKER_DOMAIN, PROFILE_ID)?;

    let binding = MantleRuntimeBinding {
        executable_path: mantle_bin.to_path_buf(),
        executable_identity: executable_identity.clone(),
        plan_path: plan_path.to_path_buf(),
        plan_identity: plan_identity.clone(),
        policy_identity: policy_identity.clone(),
        store_prefix: store_prefix.to_path_buf(),
        store_path: store_path.to_path_buf(),
        state_path: state_path.to_path_buf(),
        store_identity_path,
        builder_identity,
        worker_identity,
        store_identity,
        bwrap_executable: bwrap_bin.map(Path::to_path_buf),
    };
    let profile_id =
        ProviderProfileId::new(PROFILE_ID).map_err(|_| (500, "mantle_profile_id_invalid"))?;
    let profile =
        MantleProfile::operator_host(profile_id.clone(), REVISION_LABEL, binding, limits)
            .map_err(|_| (503, "mantle_profile_invalid"))?;

    let idempotency_key = domain_content_id(
        IDEMPOTENCY_DOMAIN,
        &format!("{}:{}", plan_identity.as_str(), executable_identity.as_str()),
    )?;
    let effect_plan = BuildEffectPlan {
        effect_id: EffectId::new("kiln-web-mantle-canary")
            .map_err(|_| (500, "mantle_effect_id_invalid"))?,
        attempt_id: AttemptId::new("attempt-canary-1")
            .map_err(|_| (500, "mantle_attempt_id_invalid"))?,
        idempotency_key,
        candidate_id: CandidateId::new("candidate-canary")
            .map_err(|_| (500, "mantle_candidate_id_invalid"))?,
        pipeline_revision: PipelineRevisionId::new("mantle-web-canary")
            .map_err(|_| (500, "mantle_revision_id_invalid"))?,
        plan_identity,
        policy_identity,
        provider_profile: profile_id,
        platform: Alias::new(PLATFORM_LINUX_X86_64)
            .map_err(|_| (500, "mantle_platform_invalid"))?,
        required_products: vec![
            Alias::new("out").map_err(|_| (500, "mantle_product_invalid"))?,
        ],
        constraints: None,
    };

    let mut adapter = MantleAdapter::new_operator_host(profile, runtime)
        .map_err(|_| (503, "mantle_adapter_admission_failed"))?;
    adapter
        .dispatch(&effect_plan)
        .map_err(|_| (503, "mantle_canary_dispatch_failed"))
}
