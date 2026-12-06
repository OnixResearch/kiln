//! Pure functional core for `kiln.fleet-pulse.v1` live fleet telemetry projection.
//!
//! All parsing, claim-to-agent projection, host telemetry merging, receipt sorting,
//! and truncation bounds live here with zero filesystem, network, env, or clock I/O.

use std::collections::{BTreeMap, BTreeSet};

/// Canonical schema tag for `GET /api/cockpit/pulse` and SSE `event: fleet_pulse`.
pub const FLEET_PULSE_SCHEMA: &str = "kiln.fleet-pulse.v1";

/// Schema tag for NixOS host deployment receipts (`onix-deploy`).
pub const DEPLOY_RECEIPT_SCHEMA: &str = "kiln.deploy-receipt.v1";

/// Schema tag for Mantle service bundle ship receipts (`kiln ship`).
pub const SHIP_RECEIPT_SCHEMA: &str = "kiln.ship-receipt.v1";

/// Maximum active agent summaries included in one pulse snapshot.
pub const MAX_ACTIVE_AGENTS: usize = 64;

/// Maximum touched file path samples retained per active agent.
pub const MAX_TOUCHED_SAMPLE: usize = 5;

/// Maximum host pulse summaries included in one pulse snapshot.
pub const MAX_PULSE_HOSTS: usize = 32;

/// Maximum swarm-news announcements included in one pulse snapshot.
pub const MAX_SWARM_NEWS: usize = 20;

/// Maximum deploy/ship receipts included in one pulse snapshot.
pub const MAX_DEPLOY_RECEIPTS: usize = 12;

/// Maximum Lattice run summaries included in one pulse snapshot.
pub const MAX_LATTICE_RUNS: usize = 12;

/// Maximum character length for swarm-news body snippets.
pub const MAX_SWARM_SNIPPET_CHARS: usize = 200;

/// Canonical live fleet pulse snapshot (`schema: "kiln.fleet-pulse.v1"`).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FleetPulseSnapshot {
    pub schema: String,
    pub observed_at_ms: u64,
    #[serde(default)]
    pub total_sessions: u32,
    #[serde(default)]
    pub cas_peers_online: u32,
    #[serde(default)]
    pub cas_peers_total: u32,
    pub active_agents: Vec<ActiveAgentSummary>,
    pub hosts: Vec<HostPulseSummary>,
    pub swarm_news: Vec<SwarmNewsSummary>,
    pub deploy_receipts: Vec<DeployReceiptSummary>,
    pub lattice_runs: Vec<LatticeRunSummary>,
}

/// One active coding agent derived from a live `kiln-fleet` `/v1/claims` lease.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ActiveAgentSummary {
    pub claim_id: String,
    pub host: String,
    pub tool: String,
    pub session: String,
    pub target: String,
    pub primary_path: String,
    pub extra_scope_count: usize,
    pub touched_count: usize,
    pub touched_sample: Vec<String>,
    pub purpose: String,
    pub fence: u64,
    pub expires_in_secs: u64,
    pub renew_count: u64,
}

/// Merged live telemetry for one fleet host.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HostPulseSummary {
    pub host: String,
    pub health: String,
    pub ready: bool,
    pub draining: bool,
    pub active_agents: usize,
    pub sessions: u64,
    pub cpu_pct: Option<u8>,
    pub mem_pct: Option<u8>,
    pub gpu_util_pct: Option<u8>,
    pub vram_used_mib: Option<u64>,
    pub vram_total_mib: Option<u64>,
    pub active_vms: u32,
    pub cas_http_online: bool,
    pub current_system_gen: Option<String>,
    pub smoke_passed: bool,
    pub config_synced: bool,
}

/// Bounded summary of one `swarm-news` article.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SwarmNewsSummary {
    pub article_num: u64,
    pub group: String,
    pub author: String,
    pub subject: String,
    pub posted_at: String,
    pub snippet: String,
}

/// Persisted deployment or service-ship receipt (`kiln.deploy-receipt.v1` or `kiln.ship-receipt.v1`).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DeployReceiptSummary {
    pub schema: String,
    pub host: String,
    pub service: Option<String>,
    pub timestamp_utc: String,
    pub timestamp_ms: u64,
    pub git_commit: Option<String>,
    pub fence: Option<u64>,
    pub smoke_passed: bool,
    pub target_gen: Option<String>,
    pub receipt_digest: String,
}

/// Bounded summary of one persisted Lattice workflow run.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LatticeRunSummary {
    pub run_id: String,
    pub workflow: String,
    pub verdict: String,
    pub nodes_passed: u32,
    pub nodes_total: u32,
    pub observed_at_ms: u64,
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
}

/// One DRM card telemetry reading collected from `/sys/class/drm/card*/device`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DrmGpuReading {
    pub card_name: String,
    pub gpu_util_pct: Option<u8>,
    pub vram_used_mib: Option<u64>,
    pub vram_total_mib: Option<u64>,
}

/// Local host observations gathered by the imperative shell before pure merging.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalHostTelemetry {
    pub hostname: Option<String>,
    pub active_vms: u32,
    pub gpu_util_pct: Option<u8>,
    pub vram_used_mib: Option<u64>,
    pub vram_total_mib: Option<u64>,
    pub current_system_gen: Option<String>,
}

/// One raw receipt file read by the shell for pure parsing and sorting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawReceiptInput {
    pub filename: String,
    pub mtime_ms: u64,
    pub bytes: Vec<u8>,
}

/// All pure inputs needed to assemble one [`FleetPulseSnapshot`].
#[derive(Clone, Debug)]
pub struct PulseInputs<'a> {
    pub observed_at_ms: u64,
    pub claims_json: Option<&'a serde_json::Value>,
    pub machines_json: Option<&'a serde_json::Value>,
    pub cas_online_by_host: &'a BTreeMap<String, bool>,
    pub local: &'a LocalHostTelemetry,
    pub swarm_news: Vec<SwarmNewsSummary>,
    pub deploy_receipts: Vec<DeployReceiptSummary>,
    pub lattice_runs: Vec<LatticeRunSummary>,
}

/// Assemble a canonical, bounded [`FleetPulseSnapshot`] from live fleet JSON and local telemetry.
#[must_use]
pub fn build_pulse_snapshot(inputs: PulseInputs<'_>) -> FleetPulseSnapshot {
    let active_agents = inputs
        .claims_json
        .map_or_else(Vec::new, |val| parse_active_agents(val, inputs.observed_at_ms));
    let mut deploy_receipts = inputs.deploy_receipts;
    sort_and_cap_deploy_receipts(&mut deploy_receipts);

    let hosts = merge_host_summaries(
        inputs.machines_json,
        inputs.claims_json,
        &active_agents,
        inputs.cas_online_by_host,
        &deploy_receipts,
        inputs.local,
    );

    let mut swarm_news = inputs.swarm_news;
    for item in &mut swarm_news {
        item.author = sanitize_swarm_author(&item.author);
    }
    if swarm_news.len() > MAX_SWARM_NEWS {
        swarm_news.truncate(MAX_SWARM_NEWS);
    }

    let mut lattice_runs = inputs.lattice_runs;
    sort_and_cap_lattice_runs(&mut lattice_runs);

    let total_sessions = hosts.iter().fold(0_u32, |acc, host| {
        acc.saturating_add(u32::try_from(host.sessions).unwrap_or(u32::MAX))
    });
    let cas_peers_total = u32::try_from(inputs.cas_online_by_host.len()).unwrap_or(u32::MAX);
    let cas_peers_online = u32::try_from(
        inputs
            .cas_online_by_host
            .values()
            .filter(|&&online| online)
            .count(),
    )
    .unwrap_or(u32::MAX);

    FleetPulseSnapshot {
        schema: FLEET_PULSE_SCHEMA.to_owned(),
        observed_at_ms: inputs.observed_at_ms,
        total_sessions,
        cas_peers_online,
        cas_peers_total,
        active_agents,
        hosts,
        swarm_news,
        deploy_receipts,
        lattice_runs,
    }
}

/// Parse live `kiln-fleet` `/v1/claims` JSON into bounded [`ActiveAgentSummary`] records.
#[must_use]
pub fn parse_active_agents(
    claims_json: &serde_json::Value,
    observed_at_ms: u64,
) -> Vec<ActiveAgentSummary> {
    let Some(rows) = claims_json
        .get("claims")
        .and_then(serde_json::Value::as_array)
        .or_else(|| claims_json.as_array())
    else {
        return Vec::new();
    };

    let mut agents = Vec::new();
    for item in rows {
        if !is_claim_open(item) {
            continue;
        }
        if let Some(summary) = parse_one_claim(item, observed_at_ms) {
            agents.push(summary);
        }
    }
    agents.sort_by(|a, b| b.fence.cmp(&a.fence).then_with(|| a.claim_id.cmp(&b.claim_id)));
    if agents.len() > MAX_ACTIVE_AGENTS {
        agents.truncate(MAX_ACTIVE_AGENTS);
    }
    agents
}

fn is_claim_open(item: &serde_json::Value) -> bool {
    match item.get("state") {
        None | Some(serde_json::Value::Null) => true,
        Some(serde_json::Value::String(state)) => state.eq_ignore_ascii_case("open"),
        Some(serde_json::Value::Object(map)) => map.contains_key("open"),
        Some(
            serde_json::Value::Bool(_)
            | serde_json::Value::Number(_)
            | serde_json::Value::Array(_),
        ) => false,
    }
}

fn parse_one_claim(item: &serde_json::Value, observed_at_ms: u64) -> Option<ActiveAgentSummary> {
    if !item.is_object() {
        return None;
    }
    let claim_id = item
        .get("identity")
        .or_else(|| item.get("claim_id"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_owned();
    let host = item
        .pointer("/holder/host")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown")
        .to_owned();
    let tool = item
        .pointer("/holder/tool")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("agent")
        .to_owned();
    let session = item
        .pointer("/holder/session")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    let target = item
        .pointer("/scope/target/repository")
        .or_else(|| item.pointer("/scope/target/machine"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("scope")
        .to_owned();
    let primary_path = match item
        .pointer("/scope/path/path")
        .or_else(|| item.pointer("/scope/path"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some("whole") | None => ".".to_owned(),
        Some(segment) => segment.to_owned(),
    };
    let extra_scope_count = item
        .get("extra_scopes")
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len);

    let touched_list: Vec<String> = item
        .get("touched")
        .or_else(|| item.get("touched_paths"))
        .and_then(serde_json::Value::as_array)
        .map_or_else(Vec::new, |arr| {
            arr.iter()
                .filter_map(|v| {
                    v.as_str()
                        .or_else(|| v.get("path").and_then(serde_json::Value::as_str))
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                })
                .collect()
        });
    let touched_count = touched_list.len();
    let touched_sample = touched_list
        .into_iter()
        .take(MAX_TOUCHED_SAMPLE)
        .collect();

    let purpose = item
        .get("purpose")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    let fence = item
        .get("fence")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let expires_in_secs = item
        .get("expires_ms")
        .and_then(serde_json::Value::as_u64)
        .map_or(0, |expires_ms| expires_ms.saturating_sub(observed_at_ms) / 1_000);
    let renew_count = item
        .get("renew_count")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);

    Some(ActiveAgentSummary {
        claim_id,
        host,
        tool,
        session,
        target,
        primary_path,
        extra_scope_count,
        touched_count,
        touched_sample,
        purpose,
        fence,
        expires_in_secs,
        renew_count,
    })
}

/// Tally active open claims per host, attributing each open claim to its `holder.host`
/// AND every machine targeted in `scope.target.machine` or `extra_scopes[*].target.machine`,
/// deduplicated per `(claim_id, host)`.
#[must_use]
pub fn count_active_agents_by_host(
    claims_json: Option<&serde_json::Value>,
    active_agents: &[ActiveAgentSummary],
) -> BTreeMap<String, usize> {
    let mut claims_by_host: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let claim_rows = claims_json.and_then(|val| {
        val.get("claims")
            .and_then(serde_json::Value::as_array)
            .or_else(|| val.as_array())
    });

    if let Some(rows) = claim_rows {
        for item in rows {
            if !is_claim_open(item) || !item.is_object() {
                continue;
            }
            let Some(claim_id) = item
                .get("identity")
                .or_else(|| item.get("claim_id"))
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if let Some(holder_host) = item
                .pointer("/holder/host")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                claims_by_host
                    .entry(holder_host.to_owned())
                    .or_default()
                    .insert(claim_id.to_owned());
            }
            if let Some(target_machine) = item
                .pointer("/scope/target/machine")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                claims_by_host
                    .entry(target_machine.to_owned())
                    .or_default()
                    .insert(claim_id.to_owned());
            }
            if let Some(extras) = item.get("extra_scopes").and_then(serde_json::Value::as_array) {
                for extra in extras {
                    if let Some(target_machine) = extra
                        .pointer("/target/machine")
                        .and_then(serde_json::Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        claims_by_host
                            .entry(target_machine.to_owned())
                            .or_default()
                            .insert(claim_id.to_owned());
                    }
                }
            }
        }
    } else {
        for agent in active_agents {
            claims_by_host
                .entry(agent.host.clone())
                .or_default()
                .insert(agent.claim_id.clone());
        }
    }

    claims_by_host
        .into_iter()
        .map(|(host, claim_ids)| (host, claim_ids.len()))
        .collect()
}

/// Merge live `/v1/machines`, open claims per host, CAS peer health, deploy receipts,
/// and local host telemetry into bounded [`HostPulseSummary`] entries.
#[must_use]
pub fn merge_host_summaries(
    machines_json: Option<&serde_json::Value>,
    claims_json: Option<&serde_json::Value>,
    active_agents: &[ActiveAgentSummary],
    cas_online_by_host: &BTreeMap<String, bool>,
    deploy_receipts: &[DeployReceiptSummary],
    local: &LocalHostTelemetry,
) -> Vec<HostPulseSummary> {
    let agent_counts = count_active_agents_by_host(claims_json, active_agents);

    let mut latest_receipt_by_host: BTreeMap<&str, &DeployReceiptSummary> = BTreeMap::new();
    for receipt in deploy_receipts {
        latest_receipt_by_host
            .entry(receipt.host.as_str())
            .or_insert(receipt);
    }

    let machine_rows = machines_json.and_then(|val| {
        val.get("machines")
            .and_then(serde_json::Value::as_array)
            .or_else(|| val.as_array())
    });

    let mut hosts = Vec::new();
    if let Some(rows) = machine_rows {
        for entry in rows {
            if let Some(summary) = build_one_host_summary(
                entry,
                &agent_counts,
                cas_online_by_host,
                &latest_receipt_by_host,
                local,
            ) {
                hosts.push(summary);
            }
        }
    } else if let Some(local_host) = local.hostname.as_deref().filter(|s| !s.is_empty()) {
        let latest = latest_receipt_by_host.get(local_host).copied();
        let ready = true;
        let smoke_passed = latest.is_none_or(|r| r.smoke_passed);
        hosts.push(HostPulseSummary {
            host: local_host.to_owned(),
            health: "available".to_owned(),
            ready,
            draining: false,
            active_agents: agent_counts.get(local_host).copied().unwrap_or(0),
            sessions: 0,
            cpu_pct: None,
            mem_pct: None,
            gpu_util_pct: local.gpu_util_pct,
            vram_used_mib: local.vram_used_mib,
            vram_total_mib: local.vram_total_mib,
            active_vms: local.active_vms,
            cas_http_online: cas_online_by_host.get(local_host).copied().unwrap_or(false),
            current_system_gen: local
                .current_system_gen
                .clone()
                .or_else(|| latest.and_then(|r| r.target_gen.as_deref().and_then(path_basename))),
            smoke_passed,
            config_synced: compute_config_synced(ready, smoke_passed),
        });
    }

    hosts.sort_by(|a, b| a.host.cmp(&b.host));
    if hosts.len() > MAX_PULSE_HOSTS {
        hosts.truncate(MAX_PULSE_HOSTS);
    }
    hosts
}

/// Pure rule for `config_synced`: `true` whenever `ready && smoke_passed` (avoiding bogus
/// `DRIFTED` alarms when `/v1/machines` reports stale/zero `observed_generation`).
#[must_use]
pub const fn compute_config_synced(ready: bool, smoke_passed: bool) -> bool {
    ready && smoke_passed
}

fn build_one_host_summary(
    entry: &serde_json::Value,
    agent_counts: &BTreeMap<String, usize>,
    cas_online_by_host: &BTreeMap<String, bool>,
    latest_receipt_by_host: &BTreeMap<&str, &DeployReceiptSummary>,
    local: &LocalHostTelemetry,
) -> Option<HostPulseSummary> {
    let host = entry
        .get("machine")
        .or_else(|| entry.get("name"))
        .or_else(|| entry.get("host"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_owned();
    let draining = entry
        .get("draining")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let health = entry
        .get("health")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown")
        .to_owned();
    let machine_state = entry
        .get("state")
        .and_then(serde_json::Value::as_str)
        .map(str::trim);
    let explicit_ready = entry.get("ready").and_then(serde_json::Value::as_bool);
    let explicit_smoke_passed = entry
        .get("smoke_passed")
        .and_then(serde_json::Value::as_bool);
    let has_error = match entry.get("error") {
        None | Some(serde_json::Value::Null) => false,
        Some(serde_json::Value::String(s)) => !s.trim().is_empty(),
        Some(serde_json::Value::Bool(b)) => *b,
        Some(
            serde_json::Value::Number(_)
            | serde_json::Value::Array(_)
            | serde_json::Value::Object(_),
        ) => true,
    };
    let health_available = health.eq_ignore_ascii_case("available")
        || health.eq_ignore_ascii_case("healthy")
        || health.eq_ignore_ascii_case("online");
    let ready = !draining && !has_error && explicit_ready != Some(false) && health_available;
    let sessions = entry
        .get("sessions")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let cpu_pct = permille_to_pct(entry.pointer("/pressure/cpu_permille"));
    let mem_pct = permille_to_pct(entry.pointer("/pressure/memory_permille"));
    let remote_gpu_pct = permille_to_pct(entry.pointer("/pressure/gpu_permille"));

    let is_local = local
        .hostname
        .as_deref()
        .is_some_and(|local_name| local_name.eq_ignore_ascii_case(&host));
    let gpu_util_pct = if is_local {
        local.gpu_util_pct.or(remote_gpu_pct)
    } else {
        remote_gpu_pct
    };
    let vram_used_mib = if is_local { local.vram_used_mib } else { None };
    let vram_total_mib = if is_local { local.vram_total_mib } else { None };
    let active_vms = if is_local { local.active_vms } else { 0 };

    let latest_receipt = latest_receipt_by_host.get(host.as_str()).copied();
    let drift_state = entry
        .pointer("/drift/state")
        .and_then(serde_json::Value::as_str)
        .map(str::trim);
    let is_drift_degraded = drift_state.is_some_and(|s| s.eq_ignore_ascii_case("degraded"));
    let is_healthy_reporting = health_available
        && machine_state.is_some_and(|s| s.eq_ignore_ascii_case("reporting"))
        && !draining
        && !has_error;
    let smoke_passed = if is_drift_degraded {
        false
    } else if let Some(explicit) = explicit_smoke_passed {
        explicit
    } else if let Some(receipt) = latest_receipt {
        receipt.smoke_passed
    } else if is_healthy_reporting {
        true
    } else {
        match drift_state {
            Some(state) => {
                state.eq_ignore_ascii_case("synced")
                    || state.eq_ignore_ascii_case("clean")
                    || state.eq_ignore_ascii_case("ok")
            }
            None => ready,
        }
    };
    let config_synced = !is_drift_degraded
        && !has_error
        && explicit_ready != Some(false)
        && explicit_smoke_passed != Some(false)
        && compute_config_synced(ready, smoke_passed);

    let current_system_gen = if is_local {
        local.current_system_gen.clone().or_else(|| {
            latest_receipt
                .and_then(|r| r.target_gen.as_deref())
                .and_then(path_basename)
        })
    } else {
        latest_receipt
            .and_then(|r| r.target_gen.as_deref())
            .and_then(path_basename)
    };

    let active_agents = agent_counts.get(host.as_str()).copied().unwrap_or(0);
    let cas_http_online = cas_online_by_host.get(&host).copied().unwrap_or(false);

    Some(HostPulseSummary {
        host,
        health,
        ready,
        draining,
        active_agents,
        sessions,
        cpu_pct,
        mem_pct,
        gpu_util_pct,
        vram_used_mib,
        vram_total_mib,
        active_vms,
        cas_http_online,
        current_system_gen,
        smoke_passed,
        config_synced,
    })
}

fn permille_to_pct(val: Option<&serde_json::Value>) -> Option<u8> {
    let raw = val.and_then(serde_json::Value::as_u64)?;
    let clamped = (raw / 10).min(100);
    u8::try_from(clamped).ok()
}

/// Extract the final path segment (basename) from a Nix store or `/run/current-system` path.
#[must_use]
pub fn path_basename(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let base = trimmed.rsplit('/').next().unwrap_or(trimmed);
    if base.is_empty() {
        None
    } else {
        Some(base.to_owned())
    }
}

/// Parse one raw receipt JSON payload (`kiln.deploy-receipt.v1` or `kiln.ship-receipt.v1`).
///
/// Malformed JSON or unrecognized schemas return `None` (fail-closed).
#[must_use]
pub fn parse_deploy_receipt(input: &RawReceiptInput) -> Option<DeployReceiptSummary> {
    let val: serde_json::Value = serde_json::from_slice(&input.bytes).ok()?;
    let schema = val.get("schema").and_then(serde_json::Value::as_str)?;
    match schema {
        DEPLOY_RECEIPT_SCHEMA => parse_nixos_deploy_receipt(&val, input.mtime_ms),
        SHIP_RECEIPT_SCHEMA => parse_ship_receipt(&val, input.mtime_ms),
        _ => None,
    }
}

fn parse_nixos_deploy_receipt(
    val: &serde_json::Value,
    fallback_mtime_ms: u64,
) -> Option<DeployReceiptSummary> {
    let host = val
        .get("host")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_owned();
    let timestamp_utc = val
        .get("timestamp_utc")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    let timestamp_ms = parse_rfc3339_ms(&timestamp_utc).unwrap_or(fallback_mtime_ms);
    let git_commit = val
        .get("git_commit")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let fence = val.get("fence").and_then(serde_json::Value::as_u64);
    let smoke_passed = val
        .get("smoke_passed")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let target_gen = val
        .get("target_gen")
        .and_then(serde_json::Value::as_str)
        .or_else(|| val.get("prev_gen").and_then(serde_json::Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let receipt_digest = val
        .get("receipt_sha256")
        .or_else(|| val.get("receipt_digest"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();

    Some(DeployReceiptSummary {
        schema: DEPLOY_RECEIPT_SCHEMA.to_owned(),
        host,
        service: None,
        timestamp_utc,
        timestamp_ms,
        git_commit,
        fence,
        smoke_passed,
        target_gen,
        receipt_digest,
    })
}

fn parse_ship_receipt(
    val: &serde_json::Value,
    fallback_mtime_ms: u64,
) -> Option<DeployReceiptSummary> {
    let host = val
        .get("host")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_owned();
    let service = val
        .get("service")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let timestamp_utc = val
        .get("timestamp_utc")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    let timestamp_ms = parse_rfc3339_ms(&timestamp_utc).unwrap_or(fallback_mtime_ms);
    let fence = val.get("fence").and_then(serde_json::Value::as_u64);
    let verdict = val
        .get("verdict")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let smoke_passed = verdict.eq_ignore_ascii_case("passed")
        || verdict.eq_ignore_ascii_case("pass")
        || verdict.eq_ignore_ascii_case("ok")
        || verdict.eq_ignore_ascii_case("succeeded");
    let target_gen = val
        .get("store_path")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let receipt_digest = val
        .get("receipt_digest")
        .or_else(|| val.get("binary_blake3"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();

    Some(DeployReceiptSummary {
        schema: SHIP_RECEIPT_SCHEMA.to_owned(),
        host,
        service,
        timestamp_utc,
        timestamp_ms,
        git_commit: None,
        fence,
        smoke_passed,
        target_gen,
        receipt_digest,
    })
}

/// Parse a batch of raw receipt files, skip malformed inputs fail-closed, sort newest-first,
/// and truncate to [`MAX_DEPLOY_RECEIPTS`].
#[must_use]
pub fn parse_and_sort_deploy_receipts(inputs: &[RawReceiptInput]) -> Vec<DeployReceiptSummary> {
    let mut receipts: Vec<DeployReceiptSummary> =
        inputs.iter().filter_map(parse_deploy_receipt).collect();
    sort_and_cap_deploy_receipts(&mut receipts);
    receipts
}

/// Sort deploy receipts newest-first (by `timestamp_ms`, then `timestamp_utc`, then `receipt_digest`)
/// and cap at [`MAX_DEPLOY_RECEIPTS`].
pub fn sort_and_cap_deploy_receipts(receipts: &mut Vec<DeployReceiptSummary>) {
    receipts.sort_by(|a, b| {
        b.timestamp_ms
            .cmp(&a.timestamp_ms)
            .then_with(|| b.timestamp_utc.cmp(&a.timestamp_utc))
            .then_with(|| b.receipt_digest.cmp(&a.receipt_digest))
    });
    if receipts.len() > MAX_DEPLOY_RECEIPTS {
        receipts.truncate(MAX_DEPLOY_RECEIPTS);
    }
}

/// Parse `swarm-news read` JSON array output into bounded [`SwarmNewsSummary`] records,
/// ordered newest-first (`number` descending).
#[must_use]
pub fn parse_swarm_news_json(bytes: &[u8], group: &str) -> Vec<SwarmNewsSummary> {
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return Vec::new();
    };
    let Some(rows) = val
        .as_array()
        .or_else(|| val.get("articles").and_then(serde_json::Value::as_array))
    else {
        return Vec::new();
    };
    let mut items: Vec<SwarmNewsSummary> = rows
        .iter()
        .filter_map(|row| {
            let article_num = row
                .get("number")
                .or_else(|| row.get("article_num"))
                .and_then(serde_json::Value::as_u64)?;
            let author = row
                .get("from")
                .or_else(|| row.get("author"))
                .and_then(serde_json::Value::as_str)
                .map_or_else(String::new, sanitize_swarm_author);
            let subject = row
                .get("subject")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_owned();
            let posted_at = row
                .get("date")
                .or_else(|| row.get("posted_at"))
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_owned();
            let body = row
                .get("body")
                .or_else(|| row.get("snippet"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let snippet = truncate_snippet(body, MAX_SWARM_SNIPPET_CHARS);
            Some(SwarmNewsSummary {
                article_num,
                group: group.to_owned(),
                author,
                subject,
                posted_at,
                snippet,
            })
        })
        .collect();
    items.sort_by_key(|item| std::cmp::Reverse(item.article_num));
    if items.len() > MAX_SWARM_NEWS {
        items.truncate(MAX_SWARM_NEWS);
    }
    items
}

/// Parse one persisted Lattice run summary/verdict JSON payload (fail-closed on malformed JSON).
#[must_use]
pub fn parse_lattice_run_json(bytes: &[u8], fallback_mtime_ms: u64) -> Option<LatticeRunSummary> {
    let val: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    if !val.is_object() {
        return None;
    }
    let run_id = val
        .get("run_id")
        .or_else(|| val.get("id"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_owned();
    let workflow = val
        .get("workflow")
        .or_else(|| val.get("name"))
        .or_else(|| val.get("dag"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("lattice")
        .to_owned();
    let verdict = val
        .get("verdict")
        .or_else(|| val.get("status"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown")
        .to_owned();
    let nodes_passed = val
        .get("nodes_passed")
        .or_else(|| val.get("passed"))
        .and_then(serde_json::Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0);
    let nodes_total = val
        .get("nodes_total")
        .or_else(|| val.get("total"))
        .and_then(serde_json::Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(nodes_passed);
    let observed_at_ms = val
        .get("observed_at_ms")
        .or_else(|| val.get("started_at_ms"))
        .and_then(serde_json::Value::as_u64)
        .or_else(|| {
            val.get("timestamp_utc")
                .and_then(serde_json::Value::as_str)
                .and_then(parse_rfc3339_ms)
        })
        .unwrap_or(fallback_mtime_ms);
    let duration_ms = val
        .get("duration_ms")
        .and_then(serde_json::Value::as_u64);
    let finished_at = val
        .get("finished_at")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    Some(LatticeRunSummary {
        run_id,
        workflow,
        verdict,
        nodes_passed,
        nodes_total,
        observed_at_ms,
        duration_ms,
        finished_at,
    })
}

/// Parse `lattice runs show <id>` CLI output for the `lifecycle` summary line:
/// `lifecycle terminal=true started_epoch_ms=... finished_epoch_ms=... nodes=10 failures=0 ...`.
///
/// Returns `Some((nodes_passed, nodes_total, finished_epoch_ms))` where
/// `nodes_passed = nodes.saturating_sub(failures)`. Returns `None` if no valid
/// `lifecycle` line with numeric `nodes` and `failures` fields is present.
#[must_use]
pub fn parse_lattice_run_show_summary(output: &str) -> Option<(u64, u64, Option<u64>)> {
    let lifecycle_line = output
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("lifecycle "))?;
    let mut nodes: Option<u64> = None;
    let mut failures: Option<u64> = None;
    let mut finished_epoch_ms: Option<u64> = None;
    for token in lifecycle_line.split_whitespace().skip(1) {
        let Some((key, value)) = token.split_once('=') else {
            continue;
        };
        match key {
            "nodes" => nodes = value.parse::<u64>().ok(),
            "failures" => failures = value.parse::<u64>().ok(),
            "finished_epoch_ms" => finished_epoch_ms = value.parse::<u64>().ok(),
            _ => {}
        }
    }
    let nodes_total = nodes?;
    let failure_count = failures?;
    let nodes_passed = nodes_total.saturating_sub(failure_count);
    Some((nodes_passed, nodes_total, finished_epoch_ms))
}

/// Format an epoch millisecond timestamp as an RFC 3339 UTC string.
#[must_use]
pub fn format_epoch_ms_rfc3339_utc(epoch_ms: u64) -> Option<String> {
    let millis = i64::try_from(epoch_ms).ok()?;
    let ts = jiff::Timestamp::from_millisecond(millis).ok()?;
    Some(ts.to_string())
}

/// Enrich a [`LatticeRunSummary`] in-place using `lattice runs show <id>` output.
///
/// Degrades cleanly (no-op) when `output` cannot be parsed.
pub fn apply_lattice_run_show_summary(run: &mut LatticeRunSummary, output: &str) {
    let Some((nodes_passed, nodes_total, finished_epoch_ms)) =
        parse_lattice_run_show_summary(output)
    else {
        return;
    };
    run.nodes_passed = u32::try_from(nodes_passed).unwrap_or(u32::MAX);
    run.nodes_total = u32::try_from(nodes_total).unwrap_or(u32::MAX);
    if let Some(finished_ms) = finished_epoch_ms {
        if run.observed_at_ms == 0 {
            run.observed_at_ms = finished_ms;
        }
        run.finished_at = format_epoch_ms_rfc3339_utc(finished_ms);
    }
}

/// Parse `lattice runs list` CLI output (`run <id> | <workflow> | <status> | ...`)
/// into [`LatticeRunSummary`] records sorted descending by numeric `run_id` and capped
/// at [`MAX_LATTICE_RUNS`]. Malformed lines are skipped fail-closed.
#[must_use]
pub fn parse_lattice_runs_list_output(text: &str) -> Vec<LatticeRunSummary> {
    let mut parsed: Vec<(u64, LatticeRunSummary)> = text
        .lines()
        .filter_map(parse_one_lattice_runs_list_line)
        .collect();
    parsed.sort_by(|(a_id, a), (b_id, b)| b_id.cmp(a_id).then_with(|| a.workflow.cmp(&b.workflow)));
    if parsed.len() > MAX_LATTICE_RUNS {
        parsed.truncate(MAX_LATTICE_RUNS);
    }
    parsed.into_iter().map(|(_, run)| run).collect()
}

fn parse_one_lattice_runs_list_line(line: &str) -> Option<(u64, LatticeRunSummary)> {
    let mut parts = line.split('|');
    let id_part = parts.next()?.trim();
    let workflow = parts.next()?.trim();
    let status = parts.next()?.trim();

    let id_str = id_part
        .strip_prefix("run ")
        .or_else(|| id_part.strip_prefix("RUN "))?
        .trim();
    let numeric_id = id_str.parse::<u64>().ok()?;
    if workflow.is_empty() || status.is_empty() {
        return None;
    }
    let verdict = normalize_lattice_status(status);
    Some((
        numeric_id,
        LatticeRunSummary {
            run_id: numeric_id.to_string(),
            workflow: workflow.to_owned(),
            verdict,
            nodes_passed: 0,
            nodes_total: 0,
            observed_at_ms: 0,
            duration_ms: None,
            finished_at: None,
        },
    ))
}

fn normalize_lattice_status(status: &str) -> String {
    if status.eq_ignore_ascii_case("succeeded")
        || status.eq_ignore_ascii_case("passed")
        || status.eq_ignore_ascii_case("pass")
        || status.eq_ignore_ascii_case("ok")
    {
        "PASS".to_owned()
    } else if status.eq_ignore_ascii_case("failed")
        || status.eq_ignore_ascii_case("fail")
        || status.eq_ignore_ascii_case("error")
        || status.eq_ignore_ascii_case("errored")
    {
        "FAIL".to_owned()
    } else {
        status.to_ascii_uppercase()
    }
}

fn parse_numeric_run_id(run_id: &str) -> Option<u64> {
    let trimmed = run_id.trim();
    trimmed
        .strip_prefix("run-")
        .unwrap_or(trimmed)
        .parse::<u64>()
        .ok()
}

/// Sort Lattice runs newest-first and cap at [`MAX_LATTICE_RUNS`].
pub fn sort_and_cap_lattice_runs(runs: &mut Vec<LatticeRunSummary>) {
    runs.sort_by(|a, b| {
        b.observed_at_ms
            .cmp(&a.observed_at_ms)
            .then_with(|| match (parse_numeric_run_id(&b.run_id), parse_numeric_run_id(&a.run_id)) {
                (Some(b_num), Some(a_num)) => b_num.cmp(&a_num),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => b.run_id.cmp(&a.run_id),
            })
            .then_with(|| b.run_id.cmp(&a.run_id))
    });
    if runs.len() > MAX_LATTICE_RUNS {
        runs.truncate(MAX_LATTICE_RUNS);
    }
}

/// Check whether a `/proc/<pid>/comm` process name represents an active KVM/VMM guest process.
#[must_use]
pub fn is_vmm_process_name(comm: &str) -> bool {
    let name = comm.trim();
    name == "cloud-hypervisor"
        || name == "chaoscontrol"
        || name.starts_with("chaoscontrol-")
        || name == "qemu"
        || name.starts_with("qemu-system")
}

/// Select the primary DRM GPU from card readings, preferring the GPU with the largest
/// `vram_total_mib` so discrete GPUs win over integrated GPUs, with deterministic tie-breaking
/// by highest `gpu_util_pct` and then `card_name` ascending.
///
/// Candidates with no telemetry metrics at all are ignored.
#[must_use]
pub fn select_primary_drm_gpu(candidates: &[DrmGpuReading]) -> Option<DrmGpuReading> {
    candidates
        .iter()
        .filter(|c| {
            c.gpu_util_pct.is_some() || c.vram_used_mib.is_some() || c.vram_total_mib.is_some()
        })
        .max_by(|a, b| {
            a.vram_total_mib
                .unwrap_or(0)
                .cmp(&b.vram_total_mib.unwrap_or(0))
                .then_with(|| a.vram_total_mib.is_some().cmp(&b.vram_total_mib.is_some()))
                .then_with(|| {
                    a.gpu_util_pct
                        .unwrap_or(0)
                        .cmp(&b.gpu_util_pct.unwrap_or(0))
                })
                .then_with(|| a.gpu_util_pct.is_some().cmp(&b.gpu_util_pct.is_some()))
                .then_with(|| b.card_name.cmp(&a.card_name))
        })
        .cloned()
}

/// Strip trailing RFC-5322 `<...@...>` angle-bracket email boilerplate from a `swarm-news`
/// author string and collapse excess whitespace.
///
/// If the input contains only an `<email@host>` token with no leading display name,
/// the angle brackets are stripped and the trimmed email address is preserved.
#[must_use]
pub fn sanitize_swarm_author(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let cleaned = if let Some(without_gt) = trimmed.strip_suffix('>')
        && let Some(lt_idx) = without_gt.rfind('<')
    {
        let inside = without_gt[lt_idx + 1..].trim();
        if inside.contains('@') {
            let prefix = without_gt[..lt_idx].trim();
            if prefix.is_empty() {
                inside
            } else {
                prefix
            }
        } else {
            trimmed
        }
    } else {
        trimmed
    };
    collapse_whitespace(cleaned)
}

fn collapse_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for (idx, part) in input.split_whitespace().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        out.push_str(part);
    }
    out
}

/// Parse an unsigned integer from a sysfs metric file (e.g. `gpu_busy_percent`, `mem_info_vram_used`).
#[must_use]
pub fn parse_sysfs_u64(raw: &str) -> Option<u64> {
    raw.trim().parse::<u64>().ok()
}

/// Convert raw VRAM bytes to whole MiB (`bytes / (1024 * 1024)`).
#[must_use]
pub const fn bytes_to_mib(bytes: u64) -> u64 {
    bytes / (1024 * 1024)
}

fn truncate_snippet(body: &str, max_chars: usize) -> String {
    let first_line = body
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let mut out = String::new();
    for ch in first_line.chars().take(max_chars) {
        out.push(ch);
    }
    out
}

fn parse_rfc3339_ms(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let ts: jiff::Timestamp = trimmed.parse().ok()?;
    let ms = ts.as_millisecond();
    u64::try_from(ms).ok()
}
