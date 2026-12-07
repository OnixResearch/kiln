//! Live Fleet Pulse API (`GET /api/cockpit/pulse`) and SSE `event: fleet_pulse` shell.
//!
//! Pure schema types, claim/host/receipt parsers, and truncation caps live in [`core`].
//! This shell performs only bounded, fail-closed reads against `kiln-fleet`, `/proc`,
//! `/sys/class/drm`, `/run/current-system`, persisted deploy/ship receipt directories,
//! persisted Lattice run directories, and optional TTL-cached `swarm-news`.

pub mod core;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::{Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, UNIX_EPOCH};

use bounded_exec::{
    CommandSpec, Disposition, EnvironmentMode, ExecutionLimits, Input, OutcomePolicy, RunRequest,
    TerminationScope, run as run_bounded,
};

/// HTTP route for live fleet pulse snapshots.
pub const PULSE_ROUTE: &str = "/api/cockpit/pulse";

/// HTTP route for live cockpit telemetry SSE events.
pub const EVENTS_ROUTE: &str = "/api/cockpit/events";

/// SSE event name emitted on `GET /api/cockpit/events`.
pub const PULSE_SSE_EVENT: &str = "fleet_pulse";

const CURRENT_SYSTEM_SYMLINK: &str = "/run/current-system";
const ETC_HOSTNAME_PATH: &str = "/etc/hostname";
const PROC_ROOT: &str = "/proc";
const DRM_SYSFS_ROOT: &str = "/sys/class/drm";
const RELATIVE_DEPLOY_RECEIPT_DIR: &str = ".local/state/kiln-deploy/receipts";
const RELATIVE_WORKFLOWS_DIR: &str = "workflows";
const DEFAULT_UNDERCLASS_MONITOR_SOCK: &str = "/run/underclass/monitor.sock";
const DEFAULT_SWARM_NEWS_GROUP: &str = "bots.announce";
const DEFAULT_SYSTEM_BIN_DIRS: &[&str] = &["/run/current-system/sw/bin", "/usr/bin", "/bin"];

const MAX_HOSTNAME_BYTES: usize = 256;
const MAX_COMM_BYTES: usize = 128;
const MAX_CMDLINE_BYTES: usize = 512;
const MAX_SYSFS_METRIC_BYTES: usize = 64;
const MAX_PROC_ENTRIES: usize = 8_192;
const MAX_DRM_CARDS: usize = 16;
const MAX_RECEIPT_FILES_SCANNED: usize = 128;
const MAX_LATTICE_FILES_SCANNED: usize = 64;
const MAX_RECEIPT_FILE_BYTES: usize = 64 * 1024;
const MAX_WORKFLOW_NCL_BYTES: usize = 64 * 1024;
const MAX_SWARM_NEWS_BYTES: usize = 256 * 1024;
const MAX_SWARM_NEWS_STDERR_BYTES: usize = 16 * 1024;
const SWARM_NEWS_TIMEOUT_MS: u64 = 1_500;
const SWARM_NEWS_POLL_MS: u64 = 10;
const SWARM_NEWS_TEARDOWN_MS: u64 = 500;
const SWARM_NEWS_CACHE_TTL_MS: u64 = 15_000;
const MAX_LATTICE_OUTPUT_BYTES: usize = 512 * 1024;
const MAX_LATTICE_STDERR_BYTES: usize = 16 * 1024;
const LATTICE_TIMEOUT_MS: u64 = 1_500;
const LATTICE_POLL_MS: u64 = 10;
const LATTICE_TEARDOWN_MS: u64 = 500;
const LATTICE_CACHE_TTL_MS: u64 = 30_000;
const MAX_UNDERCLASS_BYTES: usize = 256 * 1024;
const UNDERCLASS_TIMEOUT_MS: u64 = 1_000;
const UNDERCLASS_CACHE_TTL_MS: u64 = 15_000;
const MAX_SLURM_OUTPUT_BYTES: usize = 128 * 1024;
const MAX_SLURM_STDERR_BYTES: usize = 16 * 1024;
const SLURM_TIMEOUT_MS: u64 = 1_500;
const SLURM_POLL_MS: u64 = 10;
const SLURM_TEARDOWN_MS: u64 = 500;
const SLURM_CACHE_TTL_MS: u64 = 15_000;

#[derive(Debug, Default)]
struct SwarmNewsCache {
    fetched_mono_ms: Option<u64>,
    items: Vec<core::SwarmNewsSummary>,
}

static SWARM_NEWS_CACHE: OnceLock<Mutex<SwarmNewsCache>> = OnceLock::new();

#[derive(Debug, Default)]
struct LatticeRunsCache {
    fetched_mono_ms: Option<u64>,
    items: Vec<core::LatticeRunSummary>,
}

static LATTICE_RUNS_CACHE: OnceLock<Mutex<LatticeRunsCache>> = OnceLock::new();

#[derive(Debug, Default)]
struct UnderclassCache {
    fetched_mono_ms: Option<u64>,
    items: Vec<core::AiSubscriptionSummary>,
}

static UNDERCLASS_CACHE: OnceLock<Mutex<UnderclassCache>> = OnceLock::new();

#[derive(Debug, Default)]
struct SlurmNodesCache {
    fetched_mono_ms: Option<u64>,
    items: Vec<core::SlurmNodeRecord>,
}

static SLURM_NODES_CACHE: OnceLock<Mutex<SlurmNodesCache>> = OnceLock::new();

/// HTTP handler for `GET /api/cockpit/pulse`.
pub(crate) fn pulse_response(
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    if principal.role == crate::engine::Role::Worker {
        return crate::server::dispatch::bridge::denied(
            request,
            context,
            Some(principal),
            403,
            "cockpit_pulse_forbidden",
        );
    }
    if request.method != "GET" || !request.body.is_empty() {
        return crate::server::wire::framing::error_response(405, "cockpit_pulse_get_only");
    }
    let mantle = context.mantle.status_snapshot(context.fleet);
    let snapshot = collect_pulse_snapshot(context.fleet, &mantle, crate::host::wall_ms());
    encode_pulse_response(&snapshot)
}

/// Collect one live [`core::FleetPulseSnapshot`] from `kiln-fleet`, Mantle CAS peer health,
/// local host sysfs/procfs telemetry, persisted deploy/ship receipts, Lattice runs, and
/// optional TTL-cached `swarm-news`.
#[must_use]
pub(crate) fn collect_pulse_snapshot(
    fleet: Option<&crate::fleet::Client>,
    mantle: &crate::mantle::core::MantleStatus,
    observed_at_ms: u64,
) -> core::FleetPulseSnapshot {
    let claims_json = fetch_fleet_json(fleet, "/v1/claims");
    let machines_json = fetch_fleet_json(fleet, "/v1/machines");
    let cas_online_by_host = cas_online_map_from_mantle(mantle);
    let local = read_local_host_telemetry();
    let swarm_news = collect_swarm_news_cached();
    let deploy_receipts = collect_deploy_receipts();
    let lattice_runs = collect_lattice_runs();
    let ai_subscriptions = collect_ai_subscriptions_cached(observed_at_ms);
    let slurm_nodes = collect_slurm_nodes_cached();

    core::build_pulse_snapshot(core::PulseInputs {
        observed_at_ms,
        claims_json: claims_json.as_ref(),
        machines_json: machines_json.as_ref(),
        cas_online_by_host: &cas_online_by_host,
        local: &local,
        swarm_news,
        deploy_receipts,
        lattice_runs,
        ai_subscriptions,
        slurm_nodes,
    })
}

fn encode_pulse_response(snapshot: &core::FleetPulseSnapshot) -> crate::engine::ApiResponse {
    match serde_json::to_vec(snapshot) {
        Ok(body) => crate::engine::ApiResponse {
            status: 200,
            content_type: "application/json",
            body,
            download_name: None,
            headers: vec![("Cache-Control", "no-store".to_owned())],
        },
        Err(_) => crate::server::wire::framing::error_response(500, "cockpit_pulse_encode_failed"),
    }
}

fn fetch_fleet_json(fleet: Option<&crate::fleet::Client>, path: &str) -> Option<serde_json::Value> {
    fleet.and_then(|client| {
        client
            .call("GET", path, None)
            .ok()
            .filter(|reply| (200..300).contains(&reply.status))
            .and_then(|reply| serde_json::from_slice(&reply.body).ok())
    })
}

fn cas_online_map_from_mantle(
    mantle: &crate::mantle::core::MantleStatus,
) -> BTreeMap<String, bool> {
    let mut map = BTreeMap::new();
    for peer in &mantle.cas_peer_health {
        map.insert(peer.host.clone(), peer.healthy);
    }
    for builder in &mantle.builder_pool {
        map.entry(builder.host.clone()).or_insert(builder.online);
    }
    map
}

fn read_local_host_telemetry() -> core::LocalHostTelemetry {
    let hostname = read_local_hostname();
    let (active_vms, local_models_running) = scan_local_proc_telemetry(Path::new(PROC_ROOT));
    let drm = read_local_drm_gpu_telemetry(Path::new(DRM_SYSFS_ROOT));
    let current_system_gen = read_current_system_gen(Path::new(CURRENT_SYSTEM_SYMLINK));
    core::LocalHostTelemetry {
        hostname,
        active_vms,
        gpu_util_pct: drm.as_ref().and_then(|d| d.gpu_util_pct),
        vram_used_mib: drm.as_ref().and_then(|d| d.vram_used_mib),
        vram_total_mib: drm.as_ref().and_then(|d| d.vram_total_mib),
        gtt_used_mib: drm.as_ref().and_then(|d| d.gtt_used_mib),
        gtt_total_mib: drm.as_ref().and_then(|d| d.gtt_total_mib),
        local_models_running,
        current_system_gen,
    }
}

fn read_local_hostname() -> Option<String> {
    if let Some(env_host) = crate::host::env_var("KILN_LOCAL_HOST") {
        let trimmed = env_host.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    let bytes = read_bounded_file(Path::new(ETC_HOSTNAME_PATH), MAX_HOSTNAME_BYTES)?;
    let text = std::str::from_utf8(&bytes).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn read_current_system_gen(symlink_path: &Path) -> Option<String> {
    let target = std::fs::read_link(symlink_path).ok()?;
    core::path_basename(&target.to_string_lossy())
}

pub(crate) fn scan_local_proc_telemetry(proc_root: &Path) -> (u32, Vec<String>) {
    let Ok(entries) = std::fs::read_dir(proc_root) else {
        return (0, Vec::new());
    };
    let mut vm_count: u32 = 0;
    let mut models: BTreeSet<&'static str> = BTreeSet::new();
    for entry in entries.take(MAX_PROC_ENTRIES).flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.is_empty() || !name_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let pid_dir = entry.path();
        let comm_path = pid_dir.join("comm");
        let Some(bytes) = read_bounded_file(&comm_path, MAX_COMM_BYTES) else {
            continue;
        };
        let Ok(comm) = std::str::from_utf8(&bytes) else {
            continue;
        };
        if core::is_vmm_process_name(comm) {
            vm_count = vm_count.saturating_add(1);
        }
        if let Some(model_kind) = core::classify_local_model_process(comm) {
            if models.len() < core::MAX_LOCAL_MODELS {
                models.insert(model_kind);
            }
        } else if comm.trim().to_ascii_lowercase().starts_with("python")
            && models.len() < core::MAX_LOCAL_MODELS
            && let Some(cmdline_bytes) =
                read_bounded_file(&pid_dir.join("cmdline"), MAX_CMDLINE_BYTES)
            && let Some(model_kind) = core::classify_local_model_cmdline(&cmdline_bytes)
        {
            models.insert(model_kind);
        }
    }
    let local_models = models.into_iter().map(str::to_owned).collect();
    (vm_count, local_models)
}

pub(crate) fn read_local_drm_gpu_telemetry(drm_root: &Path) -> Option<core::DrmGpuReading> {
    let Ok(entries) = std::fs::read_dir(drm_root) else {
        return None;
    };
    let mut card_dirs: Vec<(String, PathBuf)> = entries
        .take(MAX_DRM_CARDS.saturating_mul(4))
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let name_str = name.to_str()?;
            if name_str.starts_with("card")
                && !name_str.contains('-')
                && name_str.strip_prefix("card").is_some_and(|rest| {
                    !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
                })
            {
                Some((name_str.to_owned(), entry.path()))
            } else {
                None
            }
        })
        .collect();
    card_dirs.sort_by(|a, b| a.0.cmp(&b.0));

    let mut readings = Vec::new();
    for (card_name, card_dir) in card_dirs.into_iter().take(MAX_DRM_CARDS) {
        let device_dir = card_dir.join("device");
        if !device_dir.is_dir() {
            continue;
        }
        let gpu_util_pct = read_sysfs_u64(&device_dir.join("gpu_busy_percent"))
            .and_then(|v| u8::try_from(v.min(100)).ok());
        let vram_used_mib =
            read_sysfs_u64(&device_dir.join("mem_info_vram_used")).map(core::bytes_to_mib);
        let vram_total_mib =
            read_sysfs_u64(&device_dir.join("mem_info_vram_total")).map(core::bytes_to_mib);
        let gtt_used_mib =
            read_sysfs_u64(&device_dir.join("mem_info_gtt_used")).map(core::bytes_to_mib);
        let gtt_total_mib =
            read_sysfs_u64(&device_dir.join("mem_info_gtt_total")).map(core::bytes_to_mib);
        if gpu_util_pct.is_some()
            || vram_used_mib.is_some()
            || vram_total_mib.is_some()
            || gtt_used_mib.is_some()
            || gtt_total_mib.is_some()
        {
            readings.push(core::DrmGpuReading {
                card_name,
                gpu_util_pct,
                vram_used_mib,
                vram_total_mib,
                gtt_used_mib,
                gtt_total_mib,
            });
        }
    }
    core::select_primary_drm_gpu(&readings)
}

fn read_sysfs_u64(path: &Path) -> Option<u64> {
    let bytes = read_bounded_file(path, MAX_SYSFS_METRIC_BYTES)?;
    let text = std::str::from_utf8(&bytes).ok()?;
    core::parse_sysfs_u64(text)
}

fn collect_deploy_receipts() -> Vec<core::DeployReceiptSummary> {
    let dir = resolve_deploy_receipt_dir();
    scan_deploy_receipt_dir(&dir)
}

pub(crate) fn scan_deploy_receipt_dir(dir: &Path) -> Vec<core::DeployReceiptSummary> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut raw_inputs = Vec::new();
    for entry in entries.take(MAX_RECEIPT_FILES_SCANNED).flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let Some(bytes) = read_bounded_file(&path, MAX_RECEIPT_FILE_BYTES) else {
            continue;
        };
        let mtime_ms = file_mtime_ms(&path);
        let filename = entry.file_name().to_string_lossy().into_owned();
        raw_inputs.push(core::RawReceiptInput {
            filename,
            mtime_ms,
            bytes,
        });
    }
    core::parse_and_sort_deploy_receipts(&raw_inputs)
}

fn non_empty_env_path(key: &str) -> Option<PathBuf> {
    crate::host::env_var(key).and_then(|value| {
        let trimmed = value.trim();
        (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
    })
}

fn resolve_deploy_receipt_dir() -> PathBuf {
    if let Some(dir) = non_empty_env_path("KILN_DEPLOY_RECEIPTS_DIR")
        .or_else(|| non_empty_env_path("KILN_DEPLOY_RECEIPT_DIR"))
    {
        return dir;
    }
    if let Some(xdg_state) = non_empty_env_path("XDG_STATE_HOME") {
        let candidate = xdg_state.join("kiln-deploy/receipts");
        if candidate.is_dir() {
            return candidate;
        }
    }
    if let Some(home) = non_empty_env_path("HOME") {
        let candidate = home.join(RELATIVE_DEPLOY_RECEIPT_DIR);
        if candidate.is_dir() {
            return candidate;
        }
        return candidate;
    }
    PathBuf::from(RELATIVE_DEPLOY_RECEIPT_DIR)
}

fn collect_lattice_runs() -> Vec<core::LatticeRunSummary> {
    if let Some(dir) = resolve_lattice_runs_dir() {
        let scanned = scan_lattice_runs_dir(&dir);
        if !scanned.is_empty() {
            return scanned;
        }
    }
    collect_lattice_runs_cli_cached()
}

fn collect_lattice_runs_cli_cached() -> Vec<core::LatticeRunSummary> {
    if crate::host::env_var("KILN_LATTICE_DISABLE").as_deref() == Some("1") {
        return Vec::new();
    }
    let now_mono = crate::host::mono_ms();
    let cache = LATTICE_RUNS_CACHE.get_or_init(|| Mutex::new(LatticeRunsCache::default()));
    if let Ok(guard) = cache.lock()
        && let Some(fetched_at) = guard.fetched_mono_ms
        && now_mono.saturating_sub(fetched_at) < LATTICE_CACHE_TTL_MS
    {
        return guard.items.clone();
    }
    let fresh = fetch_lattice_runs_cli_bounded();
    if let Ok(mut guard) = cache.lock() {
        guard.fetched_mono_ms = Some(now_mono);
        guard.items.clone_from(&fresh);
    }
    fresh
}

fn fetch_lattice_runs_cli_bounded() -> Vec<core::LatticeRunSummary> {
    let Some(bin) = find_lattice_executable() else {
        return Vec::new();
    };
    run_lattice_runs_list_cli(&bin)
}

fn find_lattice_executable() -> Option<PathBuf> {
    for env_key in ["LATTICE_BIN", "KILN_LATTICE_BIN"] {
        if let Some(path) = non_empty_env_path(env_key)
            && path.is_file()
        {
            return Some(path);
        }
    }
    if let Some(found) = find_executable("lattice") {
        return Some(found);
    }
    if let Some(home) = non_empty_env_path("HOME") {
        let candidate = home.join(".local/bin/lattice");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn run_lattice_runs_list_cli(bin: &Path) -> Vec<core::LatticeRunSummary> {
    let Ok(outcome_policy) = OutcomePolicy::new(vec![0], true, true) else {
        return Vec::new();
    };
    let request = RunRequest {
        command: CommandSpec {
            program: bin.to_path_buf(),
            args: vec![OsString::from("runs"), OsString::from("list")],
            current_dir: PathBuf::from("/"),
            environment_mode: EnvironmentMode::Inherit,
            environment: Vec::new(),
            input: Input::Null,
        },
        limits: ExecutionLimits {
            timeout_ms: LATTICE_TIMEOUT_MS,
            stdin_max_bytes: 1,
            stdout_max_bytes: MAX_LATTICE_OUTPUT_BYTES,
            stderr_max_bytes: MAX_LATTICE_STDERR_BYTES,
            poll_interval_ms: LATTICE_POLL_MS,
            teardown_timeout_ms: LATTICE_TEARDOWN_MS,
        },
        termination_scope: TerminationScope::ProcessGroup,
        outcome_policy,
    };
    let Ok(output) = run_bounded(request) else {
        return Vec::new();
    };
    if !matches!(
        output.disposition,
        Disposition::Succeeded | Disposition::OutputLimitExceeded(_)
    ) || output.exit_code != Some(0)
    {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&output.stdout.bytes);
    let mut runs = core::parse_lattice_runs_list_output(&text);
    let mut titles_cache: BTreeMap<String, BTreeMap<u32, String>> = BTreeMap::new();
    for run in &mut runs {
        if let Some(show_text) = run_lattice_run_show_cli(bin, &run.run_id) {
            let titles = titles_cache
                .entry(run.workflow.clone())
                .or_insert_with(|| load_workflow_node_titles(&run.workflow));
            core::apply_lattice_run_show_details(run, &show_text, titles);
        }
    }
    runs
}

fn load_workflow_node_titles(workflow: &str) -> BTreeMap<u32, String> {
    if !core::is_safe_workflow_filename(workflow) {
        return BTreeMap::new();
    }
    let filename = format!("{}.ncl", workflow.trim());
    for dir in resolve_workflow_dirs() {
        let candidate = dir.join(&filename);
        if let Some(bytes) = read_bounded_file(&candidate, MAX_WORKFLOW_NCL_BYTES)
            && let Ok(text) = std::str::from_utf8(&bytes)
        {
            let titles = core::parse_workflow_ncl_node_titles(text);
            if !titles.is_empty() {
                return titles;
            }
        }
    }
    BTreeMap::new()
}

fn resolve_workflow_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(configured) = non_empty_env_path("KILN_WORKFLOWS_DIR") {
        dirs.push(configured);
    }
    dirs.push(PathBuf::from(RELATIVE_WORKFLOWS_DIR));
    if let Some(workspace_root) = non_empty_env_path("KILN_WORKSPACE_ROOT") {
        dirs.push(workspace_root.join(RELATIVE_WORKFLOWS_DIR));
    }
    if let Some(xdg_data) = non_empty_env_path("XDG_DATA_HOME") {
        dirs.push(xdg_data.join("kiln/workflows"));
    }
    if let Some(home) = non_empty_env_path("HOME") {
        dirs.push(home.join(".local/share/kiln/workflows"));
    }
    dirs
}

fn collect_ai_subscriptions_cached(observed_at_ms: u64) -> Vec<core::AiSubscriptionSummary> {
    if crate::host::env_var("KILN_UNDERCLASS_DISABLE").as_deref() == Some("1") {
        return Vec::new();
    }
    let now_mono = crate::host::mono_ms();
    let cache = UNDERCLASS_CACHE.get_or_init(|| Mutex::new(UnderclassCache::default()));
    if let Ok(guard) = cache.lock()
        && let Some(fetched_at) = guard.fetched_mono_ms
        && now_mono.saturating_sub(fetched_at) < UNDERCLASS_CACHE_TTL_MS
    {
        return guard.items.clone();
    }
    let sock_path = resolve_underclass_sock_path();
    let fresh = fetch_underclass_monitor_unix(&sock_path, observed_at_ms);
    if let Ok(mut guard) = cache.lock() {
        guard.fetched_mono_ms = Some(now_mono);
        guard.items.clone_from(&fresh);
    }
    fresh
}

fn resolve_underclass_sock_path() -> PathBuf {
    if let Some(configured) = crate::host::env_var("KILN_UNDERCLASS_MONITOR_SOCK") {
        let trimmed = configured.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    PathBuf::from(DEFAULT_UNDERCLASS_MONITOR_SOCK)
}

pub(crate) fn fetch_underclass_monitor_unix(
    sock_path: &Path,
    observed_at_ms: u64,
) -> Vec<core::AiSubscriptionSummary> {
    let Ok(mut stream) = UnixStream::connect(sock_path) else {
        return Vec::new();
    };
    let timeout = Duration::from_millis(UNDERCLASS_TIMEOUT_MS);
    if stream.set_read_timeout(Some(timeout)).is_err()
        || stream.set_write_timeout(Some(timeout)).is_err()
    {
        return Vec::new();
    }
    if stream
        .write_all(b"GET /monitor HTTP/1.0\r\nHost: localhost\r\n\r\n")
        .is_err()
    {
        return Vec::new();
    }
    let mut raw = Vec::new();
    let mut limited = stream.take(MAX_UNDERCLASS_BYTES as u64);
    if limited.read_to_end(&mut raw).is_err() {
        return Vec::new();
    }
    let Some(body) = core::extract_http_response_body(&raw) else {
        return Vec::new();
    };
    core::parse_underclass_monitor_json(body, observed_at_ms)
}

fn collect_slurm_nodes_cached() -> Vec<core::SlurmNodeRecord> {
    if crate::host::env_var("KILN_SLURM_DISABLE").as_deref() == Some("1") {
        return Vec::new();
    }
    let now_mono = crate::host::mono_ms();
    let cache = SLURM_NODES_CACHE.get_or_init(|| Mutex::new(SlurmNodesCache::default()));
    if let Ok(guard) = cache.lock()
        && let Some(fetched_at) = guard.fetched_mono_ms
        && now_mono.saturating_sub(fetched_at) < SLURM_CACHE_TTL_MS
    {
        return guard.items.clone();
    }
    let fresh = fetch_slurm_nodes_bounded();
    if let Ok(mut guard) = cache.lock() {
        guard.fetched_mono_ms = Some(now_mono);
        guard.items.clone_from(&fresh);
    }
    fresh
}

fn fetch_slurm_nodes_bounded() -> Vec<core::SlurmNodeRecord> {
    let Some(bin) = find_executable("sinfo") else {
        return Vec::new();
    };
    run_sinfo_cli(&bin)
}

fn run_sinfo_cli(bin: &Path) -> Vec<core::SlurmNodeRecord> {
    let Ok(outcome_policy) = OutcomePolicy::new(vec![0], true, true) else {
        return Vec::new();
    };
    let request = RunRequest {
        command: CommandSpec {
            program: bin.to_path_buf(),
            args: vec![
                OsString::from("-N"),
                OsString::from("-h"),
                OsString::from("-o"),
                OsString::from("%N|%P|%C|%m|%G|%T"),
            ],
            current_dir: PathBuf::from("/"),
            environment_mode: EnvironmentMode::Inherit,
            environment: Vec::new(),
            input: Input::Null,
        },
        limits: ExecutionLimits {
            timeout_ms: SLURM_TIMEOUT_MS,
            stdin_max_bytes: 1,
            stdout_max_bytes: MAX_SLURM_OUTPUT_BYTES,
            stderr_max_bytes: MAX_SLURM_STDERR_BYTES,
            poll_interval_ms: SLURM_POLL_MS,
            teardown_timeout_ms: SLURM_TEARDOWN_MS,
        },
        termination_scope: TerminationScope::ProcessGroup,
        outcome_policy,
    };
    let Ok(output) = run_bounded(request) else {
        return Vec::new();
    };
    if !matches!(
        output.disposition,
        Disposition::Succeeded | Disposition::OutputLimitExceeded(_)
    ) || output.exit_code != Some(0)
    {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&output.stdout.bytes);
    core::parse_sinfo_output(&text)
}

fn run_lattice_run_show_cli(bin: &Path, run_id: &str) -> Option<String> {
    let outcome_policy = OutcomePolicy::new(vec![0], true, true).ok()?;
    let request = RunRequest {
        command: CommandSpec {
            program: bin.to_path_buf(),
            args: vec![
                OsString::from("runs"),
                OsString::from("show"),
                OsString::from(run_id),
            ],
            current_dir: PathBuf::from("/"),
            environment_mode: EnvironmentMode::Inherit,
            environment: Vec::new(),
            input: Input::Null,
        },
        limits: ExecutionLimits {
            timeout_ms: LATTICE_TIMEOUT_MS,
            stdin_max_bytes: 1,
            stdout_max_bytes: MAX_LATTICE_OUTPUT_BYTES,
            stderr_max_bytes: MAX_LATTICE_STDERR_BYTES,
            poll_interval_ms: LATTICE_POLL_MS,
            teardown_timeout_ms: LATTICE_TEARDOWN_MS,
        },
        termination_scope: TerminationScope::ProcessGroup,
        outcome_policy,
    };
    let output = run_bounded(request).ok()?;
    if !matches!(
        output.disposition,
        Disposition::Succeeded | Disposition::OutputLimitExceeded(_)
    ) || output.exit_code != Some(0)
    {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout.bytes).into_owned())
}

pub(crate) fn scan_lattice_runs_dir(dir: &Path) -> Vec<core::LatticeRunSummary> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut runs = Vec::new();
    for entry in entries.take(MAX_LATTICE_FILES_SCANNED).flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let Some(bytes) = read_bounded_file(&path, MAX_RECEIPT_FILE_BYTES) else {
            continue;
        };
        let mtime_ms = file_mtime_ms(&path);
        if let Some(run) = core::parse_lattice_run_json(&bytes, mtime_ms) {
            runs.push(run);
        }
    }
    core::sort_and_cap_lattice_runs(&mut runs);
    runs
}

fn resolve_lattice_runs_dir() -> Option<PathBuf> {
    if let Some(dir) = non_empty_env_path("KILN_LATTICE_RUNS_DIR") {
        return Some(dir);
    }
    if let Some(xdg_state) = non_empty_env_path("XDG_STATE_HOME") {
        for rel in ["lattice/runs", "kiln-lattice/runs"] {
            let candidate = xdg_state.join(rel);
            if candidate.is_dir() {
                return Some(candidate);
            }
        }
    }
    let home = non_empty_env_path("HOME")?;
    for rel in [
        ".local/state/lattice/runs",
        ".local/state/kiln-lattice/runs",
    ] {
        let candidate = home.join(rel);
        if candidate.is_dir() {
            return Some(candidate);
        }
    }
    None
}

fn collect_swarm_news_cached() -> Vec<core::SwarmNewsSummary> {
    let now_mono = crate::host::mono_ms();
    let cache = SWARM_NEWS_CACHE.get_or_init(|| Mutex::new(SwarmNewsCache::default()));
    if let Ok(guard) = cache.lock()
        && let Some(fetched_at) = guard.fetched_mono_ms
        && now_mono.saturating_sub(fetched_at) < SWARM_NEWS_CACHE_TTL_MS
    {
        return guard.items.clone();
    }
    let fresh = fetch_swarm_news_bounded();
    if let Ok(mut guard) = cache.lock() {
        guard.fetched_mono_ms = Some(now_mono);
        guard.items.clone_from(&fresh);
    }
    fresh
}

fn fetch_swarm_news_bounded() -> Vec<core::SwarmNewsSummary> {
    if let Some(url) = crate::host::env_var("KILN_SWARM_NEWS_URL") {
        let trimmed = url.trim();
        if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            return fetch_swarm_news_http(trimmed);
        }
    }
    if crate::host::env_var("KILN_SWARM_NEWS_DISABLE").as_deref() == Some("1") {
        return Vec::new();
    }
    let Some(bin) = find_executable("swarm-news") else {
        return Vec::new();
    };
    run_swarm_news_cli(&bin)
}

fn fetch_swarm_news_http(url: &str) -> Vec<core::SwarmNewsSummary> {
    let Ok(client) = reqwest::blocking::Client::builder()
        .timeout(Duration::from_millis(SWARM_NEWS_TIMEOUT_MS))
        .build()
    else {
        return Vec::new();
    };
    let Ok(resp) = client.get(url).send() else {
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let mut buf = Vec::new();
    let mut limited = resp.take(MAX_SWARM_NEWS_BYTES as u64);
    if limited.read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    core::parse_swarm_news_json(&buf, DEFAULT_SWARM_NEWS_GROUP)
}

fn run_swarm_news_cli(bin: &Path) -> Vec<core::SwarmNewsSummary> {
    let Ok(outcome_policy) = OutcomePolicy::new(vec![0], true, true) else {
        return Vec::new();
    };
    let request = RunRequest {
        command: CommandSpec {
            program: bin.to_path_buf(),
            args: vec![
                OsString::from("read"),
                OsString::from("--last"),
                OsString::from(core::MAX_SWARM_NEWS.to_string()),
                OsString::from(DEFAULT_SWARM_NEWS_GROUP),
            ],
            current_dir: PathBuf::from("/"),
            environment_mode: EnvironmentMode::Inherit,
            environment: Vec::new(),
            input: Input::Null,
        },
        limits: ExecutionLimits {
            timeout_ms: SWARM_NEWS_TIMEOUT_MS,
            stdin_max_bytes: 1,
            stdout_max_bytes: MAX_SWARM_NEWS_BYTES,
            stderr_max_bytes: MAX_SWARM_NEWS_STDERR_BYTES,
            poll_interval_ms: SWARM_NEWS_POLL_MS,
            teardown_timeout_ms: SWARM_NEWS_TEARDOWN_MS,
        },
        termination_scope: TerminationScope::ProcessGroup,
        outcome_policy,
    };
    let Ok(output) = run_bounded(request) else {
        return Vec::new();
    };
    if !matches!(
        output.disposition,
        Disposition::Succeeded | Disposition::OutputLimitExceeded(_)
    ) || output.exit_code != Some(0)
    {
        return Vec::new();
    }
    core::parse_swarm_news_json(&output.stdout.bytes, DEFAULT_SWARM_NEWS_GROUP)
}

fn find_executable(name: &str) -> Option<PathBuf> {
    for dir in DEFAULT_SYSTEM_BIN_DIRS {
        let candidate = Path::new(dir).join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    let path_var = crate::host::env_var_os(std::ffi::OsStr::new("PATH"))?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn read_bounded_file(path: &Path, max_bytes: usize) -> Option<Vec<u8>> {
    let file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    let mut limited = file.take(max_bytes as u64);
    limited.read_to_end(&mut buf).ok()?;
    Some(buf)
}

fn file_mtime_ms(path: &Path) -> u64 {
    std::fs::metadata(path)
        .ok()
        .and_then(|meta| meta.modified().ok())
        .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
        .and_then(|dur| u64::try_from(dur.as_millis()).ok())
        .unwrap_or(0)
}
