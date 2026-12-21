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

/// Maximum Lattice node stages retained per run summary.
pub const MAX_LATTICE_RUN_NODES: usize = 64;

/// Maximum AI subscription summaries included in one pulse snapshot.
pub const MAX_AI_SUBSCRIPTIONS: usize = 32;

/// Maximum local model process names retained per host.
pub const MAX_LOCAL_MODELS: usize = 16;

/// Maximum character length for swarm-news body snippets.
pub const MAX_SWARM_SNIPPET_CHARS: usize = 200;

/// Minimum host RAM (MiB) used to infer AMD Strix Halo unified GPU memory on aspen1/aspen3.
pub const STRIX_HALO_UNIFIED_MIN_MEM_MIB: u64 = 90_000;

/// Minimum GPU memory (MiB) required to mark a node ready for local LLM inference (16 GiB).
pub const INFERENCE_MIN_GPU_MEM_MIB: u64 = 16_384;

/// Minimum GPU memory (MiB) required to mark a node ready for local training/fine-tuning (48 GiB).
pub const TRAINING_MIN_GPU_MEM_MIB: u64 = 49_152;

/// Maximum host memory utilization (%) allowed for inference/training readiness.
pub const READY_MAX_MEM_USED_PCT: u8 = 80;

/// Maximum host CPU utilization (%) allowed for training readiness.
pub const READY_MAX_CPU_USED_PCT: u8 = 85;

/// Maximum GPU utilization (%) allowed for inference/training readiness.
pub const READY_MAX_GPU_UTIL_PCT: u8 = 85;

/// Host CPU utilization (%) threshold that triggers an offload advisory.
pub const OFFLOAD_SOURCE_CPU_PCT: u8 = 80;

/// Host memory utilization (%) threshold that triggers an offload advisory.
pub const OFFLOAD_SOURCE_MEM_PCT: u8 = 80;

/// Active agent count threshold on one host that triggers an offload advisory.
pub const OFFLOAD_SOURCE_AGENTS: usize = 4;

/// CPU/memory utilization (%) threshold that upgrades an offload recommendation to urgent.
pub const OFFLOAD_URGENT_PCT: u8 = 85;

/// Maximum CPU utilization (%) for a host to qualify as an offload target.
pub const OFFLOAD_TARGET_MAX_CPU_PCT: u8 = 40;

/// Maximum memory utilization (%) for a host to qualify as an offload target.
pub const OFFLOAD_TARGET_MAX_MEM_PCT: u8 = 70;

const SECONDS_TO_MS_THRESHOLD: u64 = 100_000_000_000;
const ONE_DAY_SECONDS: u64 = 86_400;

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
    #[serde(default)]
    pub ai_subscriptions: Vec<AiSubscriptionSummary>,
    #[serde(default)]
    pub compute_capacity: Vec<ComputeNodeCapacity>,
    #[serde(default)]
    pub fleet_max_gpus: u32,
    #[serde(default)]
    pub fleet_vram_total_mib: u64,
    #[serde(default)]
    pub fleet_vram_headroom_mib: u64,
    #[serde(default)]
    pub fleet_accelerators_by_kind: BTreeMap<String, u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offload_recommendation: Option<OffloadRecommendation>,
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

/// One accelerator GRES device projected from a host's `molten.compute.offer.v1` offer.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HostAcceleratorSummary {
    pub device_id: String,
    pub kind: String,
    pub label: String,
    pub vram_total_mib: u64,
    pub vram_used_mib: u64,
    pub vram_headroom_mib: u64,
    pub util_pct: u8,
    #[serde(default)]
    pub unified_memory_pool: bool,
    pub hotplug_state: String,
    pub generation_epoch: u64,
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
    #[serde(default)]
    pub gtt_used_mib: Option<u64>,
    #[serde(default)]
    pub gtt_total_mib: Option<u64>,
    #[serde(default)]
    pub has_compute_offer: bool,
    #[serde(default)]
    pub accelerator_count: u32,
    #[serde(default)]
    pub accelerators: Vec<HostAcceleratorSummary>,
    #[serde(default)]
    pub warm_model_count: u32,
    #[serde(default)]
    pub kv_cache_prefix_count: u32,
    #[serde(default)]
    pub interconnect_peers: Vec<String>,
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
    #[serde(default)]
    pub active_stage: String,
    #[serde(default)]
    pub nodes: Vec<LatticeNodeStage>,
}

/// One node execution stage parsed from `lattice runs show <id>` and workflow metadata.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LatticeNodeStage {
    pub index: u32,
    pub id: String,
    pub phase: String,
    pub status: String,
    #[serde(default)]
    pub cached: bool,
}

/// Bounded summary of one AI provider subscription account from Underclass `/monitor`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AiSubscriptionSummary {
    pub label: String,
    pub backend: String,
    #[serde(default)]
    pub plan: Option<String>,
    pub status: String,
    #[serde(default)]
    pub inflight: u32,
    #[serde(default)]
    pub sticky_sessions: u32,
    #[serde(default)]
    pub five_hour_remaining_pct: Option<u8>,
    #[serde(default)]
    pub seven_day_remaining_pct: Option<u8>,
    #[serde(default)]
    pub monthly_remaining_pct: Option<u8>,
    #[serde(default)]
    pub next_reset_ms: Option<u64>,
    #[serde(default)]
    pub month_attempts: u64,
    #[serde(default)]
    pub month_input_tokens: u64,
    #[serde(default)]
    pub month_output_tokens: u64,
}

/// Parsed Slurm node capacity merged per host from `sinfo`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlurmNodeRecord {
    pub host: String,
    pub cpus_total: u32,
    pub cpus_idle: Option<u32>,
    pub mem_total_mib: u64,
    pub gres: Option<String>,
    pub state: String,
    pub partitions: Vec<String>,
}

/// Unified compute, GPU/GTT, Slurm, and AI inference/training readiness per fleet host.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ComputeNodeCapacity {
    pub host: String,
    #[serde(default)]
    pub cpus_total: u32,
    #[serde(default)]
    pub cpus_idle: u32,
    #[serde(default)]
    pub mem_total_mib: u64,
    #[serde(default)]
    pub mem_used_pct: Option<u8>,
    #[serde(default)]
    pub cpu_used_pct: Option<u8>,
    #[serde(default)]
    pub gpu_label: Option<String>,
    #[serde(default)]
    pub gpu_util_pct: Option<u8>,
    #[serde(default)]
    pub gpu_mem_used_mib: Option<u64>,
    #[serde(default)]
    pub gpu_mem_total_mib: Option<u64>,
    #[serde(default)]
    pub vram_headroom_mib: Option<u64>,
    #[serde(default)]
    pub accelerator_count: u32,
    #[serde(default)]
    pub accelerator_kinds: Vec<String>,
    #[serde(default)]
    pub unified_memory_pool: bool,
    #[serde(default)]
    pub warm_model_count: u32,
    #[serde(default)]
    pub rdma_tb_peers: Vec<String>,
    #[serde(default)]
    pub slurm_state: String,
    #[serde(default)]
    pub slurm_partitions: Vec<String>,
    #[serde(default)]
    pub active_agents: u32,
    #[serde(default)]
    pub active_vms: u32,
    #[serde(default)]
    pub local_models_running: Vec<String>,
    #[serde(default)]
    pub inference_ready: bool,
    #[serde(default)]
    pub inference_verdict: String,
    #[serde(default)]
    pub training_ready: bool,
    #[serde(default)]
    pub training_verdict: String,
}

/// Fleet workload offload recommendation derived purely from live host pressure.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OffloadRecommendation {
    pub should_offload: bool,
    #[serde(default)]
    pub source_host: Option<String>,
    #[serde(default)]
    pub target_host: Option<String>,
    pub severity: String,
    pub summary: String,
}

/// One DRM card telemetry reading collected from `/sys/class/drm/card*/device`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DrmGpuReading {
    pub card_name: String,
    pub gpu_util_pct: Option<u8>,
    pub vram_used_mib: Option<u64>,
    pub vram_total_mib: Option<u64>,
    pub gtt_used_mib: Option<u64>,
    pub gtt_total_mib: Option<u64>,
}

/// Local host observations gathered by the imperative shell before pure merging.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalHostTelemetry {
    pub hostname: Option<String>,
    pub active_vms: u32,
    pub gpu_util_pct: Option<u8>,
    pub vram_used_mib: Option<u64>,
    pub vram_total_mib: Option<u64>,
    pub gtt_used_mib: Option<u64>,
    pub gtt_total_mib: Option<u64>,
    pub local_models_running: Vec<String>,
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
    pub ai_subscriptions: Vec<AiSubscriptionSummary>,
    pub slurm_nodes: Vec<SlurmNodeRecord>,
}

/// Assemble a canonical, bounded [`FleetPulseSnapshot`] from live fleet JSON and local telemetry.
#[must_use]
pub fn build_pulse_snapshot(inputs: PulseInputs<'_>) -> FleetPulseSnapshot {
    let active_agents = inputs.claims_json.map_or_else(Vec::new, |val| {
        parse_active_agents(val, inputs.observed_at_ms)
    });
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

    let mut ai_subscriptions = inputs.ai_subscriptions;
    for sub in &mut ai_subscriptions {
        sub.label = sanitize_subscription_label(&sub.label, &sub.backend);
    }
    if ai_subscriptions.len() > MAX_AI_SUBSCRIPTIONS {
        ai_subscriptions.truncate(MAX_AI_SUBSCRIPTIONS);
    }

    let compute_capacity = build_compute_capacity(&hosts, &inputs.slurm_nodes, inputs.local);
    let (fleet_max_gpus, fleet_vram_total_mib, fleet_vram_headroom_mib, fleet_accelerators_by_kind) =
        aggregate_fleet_accelerators(&hosts, &compute_capacity);
    let offload_recommendation = if hosts.is_empty() {
        None
    } else {
        Some(compute_offload_recommendation(&hosts))
    };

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
        ai_subscriptions,
        compute_capacity,
        fleet_max_gpus,
        fleet_vram_total_mib,
        fleet_vram_headroom_mib,
        fleet_accelerators_by_kind,
        offload_recommendation,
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
    agents.sort_by(|a, b| {
        b.fence
            .cmp(&a.fence)
            .then_with(|| a.claim_id.cmp(&b.claim_id))
    });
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
            serde_json::Value::Bool(_) | serde_json::Value::Number(_) | serde_json::Value::Array(_),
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
    let touched_sample = touched_list.into_iter().take(MAX_TOUCHED_SAMPLE).collect();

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
        .map_or(0, |expires_ms| {
            expires_ms.saturating_sub(observed_at_ms) / 1_000
        });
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
            if let Some(extras) = item
                .get("extra_scopes")
                .and_then(serde_json::Value::as_array)
            {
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
            gtt_used_mib: local.gtt_used_mib,
            gtt_total_mib: local.gtt_total_mib,
            has_compute_offer: false,
            accelerator_count: u32::from(
                local.vram_total_mib.is_some()
                    || local.gtt_total_mib.is_some()
                    || local.gpu_util_pct.is_some(),
            ),
            accelerators: Vec::new(),
            warm_model_count: 0,
            kv_cache_prefix_count: 0,
            interconnect_peers: Vec::new(),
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
    let parsed_offer = entry
        .pointer("/pressure/compute_offer")
        .or_else(|| entry.get("compute_offer"))
        .and_then(|val| {
            kiln_adapter_lattice::compute_inventory::gres::parse_compute_offer_v1_value(val).ok()
        });
    let offer_gpu_pct = parsed_offer
        .as_ref()
        .and_then(|offer| offer.derived_gpu_permille())
        .and_then(|permille| u8::try_from((u64::from(permille) / 10).min(100)).ok());

    let projected = project_host_offer_telemetry(parsed_offer.as_ref());

    let is_local = local
        .hostname
        .as_deref()
        .is_some_and(|local_name| local_name.eq_ignore_ascii_case(&host));
    let gpu_util_pct = if is_local {
        offer_gpu_pct.or(local.gpu_util_pct).or(remote_gpu_pct)
    } else {
        offer_gpu_pct.or(remote_gpu_pct)
    };
    let vram_used_mib =
        projected
            .vram_used_mib
            .or(if is_local { local.vram_used_mib } else { None });
    let vram_total_mib =
        projected
            .vram_total_mib
            .or(if is_local { local.vram_total_mib } else { None });
    let gtt_used_mib = projected
        .gtt_used_mib
        .or(if is_local { local.gtt_used_mib } else { None });
    let gtt_total_mib =
        projected
            .gtt_total_mib
            .or(if is_local { local.gtt_total_mib } else { None });
    let has_compute_offer = parsed_offer.is_some();
    let accelerator_count = if has_compute_offer {
        projected.accelerator_count
    } else {
        u32::from(vram_total_mib.is_some() || gtt_total_mib.is_some() || gpu_util_pct.is_some())
    };
    let accelerators = projected.accelerators;
    let warm_model_count = projected.warm_model_count;
    let kv_cache_prefix_count = projected.kv_cache_prefix_count;
    let interconnect_peers = projected.interconnect_peers;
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
        gtt_used_mib,
        gtt_total_mib,
        has_compute_offer,
        accelerator_count,
        accelerators,
        warm_model_count,
        kv_cache_prefix_count,
        interconnect_peers,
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
    let duration_ms = val.get("duration_ms").and_then(serde_json::Value::as_u64);
    let finished_at = val
        .get("finished_at")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let active_stage = val
        .get("active_stage")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(
            || fallback_active_stage_from_verdict(&verdict),
            str::to_owned,
        );
    let nodes: Vec<LatticeNodeStage> = val
        .get("nodes")
        .and_then(|n| serde_json::from_value::<Vec<LatticeNodeStage>>(n.clone()).ok())
        .map(|mut list| {
            if list.len() > MAX_LATTICE_RUN_NODES {
                list.truncate(MAX_LATTICE_RUN_NODES);
            }
            list
        })
        .unwrap_or_default();

    Some(LatticeRunSummary {
        run_id,
        workflow,
        verdict,
        nodes_passed,
        nodes_total,
        observed_at_ms,
        duration_ms,
        finished_at,
        active_stage,
        nodes,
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
    apply_lattice_run_show_details(run, output, &BTreeMap::new());
}

/// Enrich a [`LatticeRunSummary`] in-place using `lattice runs show <id>` output and
/// optional workflow node titles parsed from `workflows/<workflow>.ncl`.
pub fn apply_lattice_run_show_details(
    run: &mut LatticeRunSummary,
    output: &str,
    node_titles: &BTreeMap<u32, String>,
) {
    if let Some((nodes_passed, nodes_total, finished_epoch_ms)) =
        parse_lattice_run_show_summary(output)
    {
        run.nodes_passed = u32::try_from(nodes_passed).unwrap_or(u32::MAX);
        run.nodes_total = u32::try_from(nodes_total).unwrap_or(u32::MAX);
        if let Some(finished_ms) = finished_epoch_ms {
            if run.observed_at_ms == 0 {
                run.observed_at_ms = finished_ms;
            }
            run.finished_at = format_epoch_ms_rfc3339_utc(finished_ms);
        }
    }

    let nodes = parse_lattice_run_show_nodes(output, node_titles);
    if !nodes.is_empty() {
        run.active_stage = compute_active_stage(&nodes);
        if run.nodes_total == 0 {
            run.nodes_total = u32::try_from(nodes.len()).unwrap_or(u32::MAX);
            let passed = nodes
                .iter()
                .filter(|n| is_node_status_completed(&n.status))
                .count();
            run.nodes_passed = u32::try_from(passed).unwrap_or(u32::MAX);
        }
        run.nodes = nodes;
    } else if run.active_stage.is_empty() {
        run.active_stage = fallback_active_stage_from_verdict(&run.verdict);
    }
}

/// Validate a workflow name before reading `workflows/<workflow>.ncl` (rejects path traversal).
#[must_use]
pub fn is_safe_workflow_filename(name: &str) -> bool {
    let trimmed = name.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 128
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Parse top-level node `{ id = <idx>, label = "<title>", ... }` definitions from a Lattice
/// Nickel workflow file (`workflows/<workflow>.ncl`), ignoring nested port labels.
#[must_use]
pub fn parse_workflow_ncl_node_titles(ncl_text: &str) -> BTreeMap<u32, String> {
    let mut titles = BTreeMap::new();
    let mut in_nodes_array = false;
    for raw_line in ncl_text.lines() {
        let line = raw_line.trim();
        if !in_nodes_array {
            if line.starts_with("nodes")
                && let Some((_, rest)) = line.split_once('=')
                && rest.trim_start().starts_with('[')
            {
                in_nodes_array = true;
            }
            continue;
        }
        if line.starts_with("],") || line == "]" || line.starts_with("edges") {
            break;
        }
        // Only inspect the node header before `input_ports` / `output_ports` so port labels
        // (`{ id = 0, label = "stdin" }`) never shadow the node's own title.
        let header = line
            .split_once("input_ports")
            .map_or(line, |(before, _)| before);
        let header = header
            .split_once("output_ports")
            .map_or(header, |(before, _)| before);
        if let Some((idx, label)) = parse_ncl_node_header(header) {
            titles.insert(idx, label);
            if titles.len() >= MAX_LATTICE_RUN_NODES {
                break;
            }
        }
    }
    titles
}

fn parse_ncl_node_header(header: &str) -> Option<(u32, String)> {
    let (_, after_id) = header.split_once("id")?;
    let after_id = after_id.trim_start().strip_prefix('=')?.trim_start();
    let id_digits: String = after_id.chars().take_while(char::is_ascii_digit).collect();
    let node_id = id_digits.parse::<u32>().ok()?;

    let (_, after_label) = after_id.split_once("label")?;
    let after_label = after_label.trim_start().strip_prefix('=')?.trim_start();
    let after_quote = after_label.strip_prefix('"')?;
    let mut label = String::new();
    let mut escaped = false;
    for ch in after_quote.chars() {
        if escaped {
            match ch {
                '"' => label.push('"'),
                '\\' => label.push('\\'),
                'n' => label.push(' '),
                't' => label.push(' '),
                other => label.push(other),
            }
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            let trimmed = label.trim();
            if trimmed.is_empty() {
                return None;
            }
            return Some((node_id, trimmed.to_owned()));
        } else {
            label.push(ch);
        }
    }
    None
}

/// Classify a Lattice node title into a canonical pipeline phase:
/// `"plan"`, `"build"`, `"test"`, `"review"`, `"patch_gate"`, `"deploy"`, or `"other"`.
#[must_use]
pub fn classify_lattice_node_phase(title: &str) -> &'static str {
    let lower = title.to_ascii_lowercase();
    if lower.contains("patch_gate")
        || lower.contains("patch-gate")
        || lower.contains("patchgate")
        || lower.contains("verdict")
        || lower.starts_with("gate ")
        || lower.contains(" gate ")
        || lower.contains("approval")
        || lower.contains("condition")
    {
        return "patch_gate";
    }
    if lower.contains("deploy")
        || lower.contains("hot-ship")
        || lower.contains("ship")
        || lower.contains("publish")
        || lower.contains("release")
        || lower.contains("rollout")
    {
        return "deploy";
    }
    if lower.contains("review") || lower.contains("audit") {
        return "review";
    }
    if lower.contains("build")
        || lower.contains("compile")
        || lower.contains("pack ")
        || lower.contains("bundle")
    {
        return "build";
    }
    if lower.contains("test")
        || lower.contains("verif")
        || lower.contains("suite")
        || lower.contains("chaos")
        || lower.contains("smoke")
        || lower.contains("bench")
        || lower.contains("reproduc")
    {
        return "test";
    }
    if lower.contains("plan")
        || lower.contains("affected")
        || lower.contains("preflight")
        || lower.contains("doctor")
        || lower.contains("workspace check")
        || lower.contains("spec")
        || lower.contains("design")
    {
        return "plan";
    }
    "other"
}

/// Parse `node <idx> status=<st> cached=<bool> ...` lines from `lattice runs show <id>`.
#[must_use]
pub fn parse_lattice_run_show_nodes(
    output: &str,
    node_titles: &BTreeMap<u32, String>,
) -> Vec<LatticeNodeStage> {
    let mut stages = Vec::new();
    for raw_line in output.lines() {
        let line = raw_line.trim();
        let Some(rest) = line.strip_prefix("node ") else {
            continue;
        };
        let mut tokens = rest.split_whitespace();
        let Some(idx_tok) = tokens.next() else {
            continue;
        };
        let Ok(index) = idx_tok.parse::<u32>() else {
            continue;
        };
        let mut status: Option<String> = None;
        let mut cached = false;
        for tok in tokens {
            let Some((key, value)) = tok.split_once('=') else {
                continue;
            };
            match key {
                "status" => {
                    let trimmed = value.trim();
                    if !trimmed.is_empty() {
                        status = Some(trimmed.to_ascii_lowercase());
                    }
                }
                "cached" => {
                    cached = value.trim().eq_ignore_ascii_case("true");
                }
                _ => {}
            }
        }
        let Some(status) = status else {
            continue;
        };
        let id = node_titles
            .get(&index)
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(|| format!("node-{index}"), str::to_owned);
        let phase = classify_lattice_node_phase(&id).to_owned();
        stages.push(LatticeNodeStage {
            index,
            id,
            phase,
            status,
            cached,
        });
    }
    stages.sort_by_key(|s| s.index);
    if stages.len() > MAX_LATTICE_RUN_NODES {
        stages.truncate(MAX_LATTICE_RUN_NODES);
    }
    stages
}

fn is_node_status_running(status: &str) -> bool {
    status.eq_ignore_ascii_case("running")
        || status.eq_ignore_ascii_case("in_progress")
        || status.eq_ignore_ascii_case("active")
}

fn is_node_status_failed(status: &str) -> bool {
    status.eq_ignore_ascii_case("failed")
        || status.eq_ignore_ascii_case("fail")
        || status.eq_ignore_ascii_case("error")
        || status.eq_ignore_ascii_case("errored")
}

fn is_node_status_completed(status: &str) -> bool {
    status.eq_ignore_ascii_case("completed")
        || status.eq_ignore_ascii_case("succeeded")
        || status.eq_ignore_ascii_case("passed")
        || status.eq_ignore_ascii_case("pass")
        || status.eq_ignore_ascii_case("ok")
        || status.eq_ignore_ascii_case("skipped")
        || status.eq_ignore_ascii_case("cached")
}

fn active_stage_for_running_phase(phase: &str) -> String {
    match phase {
        "plan" => "planning".to_owned(),
        "build" => "building".to_owned(),
        "test" => "testing".to_owned(),
        "review" => "reviewing".to_owned(),
        "patch_gate" => "patch_gate".to_owned(),
        "deploy" => "deploying".to_owned(),
        _ => "running".to_owned(),
    }
}

fn fallback_active_stage_from_verdict(verdict: &str) -> String {
    if verdict.eq_ignore_ascii_case("pass")
        || verdict.eq_ignore_ascii_case("passed")
        || verdict.eq_ignore_ascii_case("succeeded")
        || verdict.eq_ignore_ascii_case("ok")
    {
        "complete".to_owned()
    } else if verdict.eq_ignore_ascii_case("fail")
        || verdict.eq_ignore_ascii_case("failed")
        || verdict.eq_ignore_ascii_case("error")
    {
        "failed".to_owned()
    } else if verdict.eq_ignore_ascii_case("running") {
        "running".to_owned()
    } else {
        "pending".to_owned()
    }
}

/// Compute the active stage summary purely from parsed [`LatticeNodeStage`] entries.
///
/// - If any node is `"running"`, returns its active phase (e.g. `"building"`, `"reviewing"`, `"patch_gate"`).
/// - Else if any node failed, returns `"failed: <node>"`.
/// - Else if non-empty and all nodes completed, returns `"complete"`.
/// - Otherwise returns `"pending"`.
#[must_use]
pub fn compute_active_stage(nodes: &[LatticeNodeStage]) -> String {
    if let Some(running) = nodes.iter().find(|n| is_node_status_running(&n.status)) {
        return active_stage_for_running_phase(&running.phase);
    }
    if let Some(failed) = nodes.iter().find(|n| is_node_status_failed(&n.status)) {
        return format!("failed: {}", failed.id);
    }
    if !nodes.is_empty() && nodes.iter().all(|n| is_node_status_completed(&n.status)) {
        return "complete".to_owned();
    }
    "pending".to_owned()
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
    let active_stage = fallback_active_stage_from_verdict(&verdict);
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
            active_stage,
            nodes: Vec::new(),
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
            .then_with(|| {
                match (
                    parse_numeric_run_id(&b.run_id),
                    parse_numeric_run_id(&a.run_id),
                ) {
                    (Some(b_num), Some(a_num)) => b_num.cmp(&a_num),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => b.run_id.cmp(&a.run_id),
                }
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

/// Classify a `/proc/<pid>/comm` process name as a known local LLM serving process.
#[must_use]
pub fn classify_local_model_process(comm: &str) -> Option<&'static str> {
    let lower = comm.trim().to_ascii_lowercase();
    if lower == "llama-server" || lower.starts_with("llama-server") {
        Some("llama-server")
    } else if lower == "llamacpp" || lower == "llama-cli" || lower == "llama.cpp" {
        Some("llamacpp")
    } else if lower == "ollama" || lower.starts_with("ollama") {
        Some("ollama")
    } else if lower == "vllm" || lower.starts_with("vllm") {
        Some("vllm")
    } else {
        None
    }
}

/// Inspect a `/proc/<pid>/cmdline` NUL-delimited byte slice for known local LLM servers
/// (for example `python3 -m vllm.entrypoints.openai.api_server`).
#[must_use]
pub fn classify_local_model_cmdline(cmdline: &[u8]) -> Option<&'static str> {
    let text = String::from_utf8_lossy(cmdline).to_ascii_lowercase();
    for arg in text.split('\0').filter(|s| !s.is_empty()) {
        if arg.contains("llama-server") {
            return Some("llama-server");
        }
        if arg.contains("llamacpp") || arg.contains("llama.cpp") {
            return Some("llamacpp");
        }
        if arg == "ollama" || arg.ends_with("/ollama") {
            return Some("ollama");
        }
        if arg == "vllm" || arg.ends_with("/vllm") || arg.starts_with("vllm.") {
            return Some("vllm");
        }
    }
    None
}

/// Select the primary DRM GPU from card readings, preferring the GPU with the largest
/// `vram_total_mib` (falling back to `gtt_total_mib`) so discrete GPUs win over integrated GPUs,
/// with deterministic tie-breaking by highest `gpu_util_pct` and then `card_name` ascending.
///
/// Candidates with no telemetry metrics at all are ignored.
#[must_use]
pub fn select_primary_drm_gpu(candidates: &[DrmGpuReading]) -> Option<DrmGpuReading> {
    candidates
        .iter()
        .filter(|c| {
            c.gpu_util_pct.is_some()
                || c.vram_used_mib.is_some()
                || c.vram_total_mib.is_some()
                || c.gtt_used_mib.is_some()
                || c.gtt_total_mib.is_some()
        })
        .max_by(|a, b| {
            a.vram_total_mib
                .unwrap_or(0)
                .cmp(&b.vram_total_mib.unwrap_or(0))
                .then_with(|| a.vram_total_mib.is_some().cmp(&b.vram_total_mib.is_some()))
                .then_with(|| {
                    a.gtt_total_mib
                        .unwrap_or(0)
                        .cmp(&b.gtt_total_mib.unwrap_or(0))
                })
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

/// Extract the body of a raw HTTP/1.x 2xx response (used for Unix-socket `/monitor` responses).
#[must_use]
pub fn extract_http_response_body(raw: &[u8]) -> Option<&[u8]> {
    let (header_bytes, body_bytes) =
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            (raw.get(..pos)?, raw.get(pos.saturating_add(4)..)?)
        } else {
            let pos = raw.windows(2).position(|w| w == b"\n\n")?;
            (raw.get(..pos)?, raw.get(pos.saturating_add(2)..)?)
        };
    let header_text = std::str::from_utf8(header_bytes).ok()?;
    let status_line = header_text.lines().next()?.trim();
    if !status_line.starts_with("HTTP/") {
        return None;
    }
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())?;
    if !(200..300).contains(&status_code) {
        return None;
    }
    Some(body_bytes)
}

/// Sanitize an AI subscription account label so raw `oc_sk_<hex>` API key prefixes are never
/// exposed, replacing them with `(key ...<last4>)` (and defaulting bare keys to
/// `opencode-go (key ...<last4>)`).
#[must_use]
pub fn sanitize_subscription_label(raw: &str, backend: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return backend.trim().to_owned();
    }
    let mut current = trimmed.to_owned();
    let mut masked_any = false;
    while let Some(pos) = find_ascii_case_insensitive(&current, "oc_sk_") {
        masked_any = true;
        let prefix = current.get(..pos).unwrap_or("");
        let after = current.get(pos..).unwrap_or("");
        let token_len = after
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
            .count();
        let token = after.get(..token_len).unwrap_or("");
        let rest = after.get(token_len..).unwrap_or("");
        let secret_part = token.get(6..).unwrap_or("");
        let last4 = if secret_part.len() > 4 {
            secret_part
                .get(secret_part.len().saturating_sub(4)..)
                .unwrap_or("****")
        } else {
            "****"
        };
        let replacement = format!("(key ...{last4})");
        let mut next = String::with_capacity(prefix.len() + replacement.len() + rest.len() + 2);
        next.push_str(prefix);
        if !prefix.is_empty() && !prefix.ends_with(char::is_whitespace) {
            next.push(' ');
        }
        next.push_str(&replacement);
        if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
            next.push(' ');
        }
        next.push_str(rest);
        current = next;
    }
    let collapsed = collapse_whitespace(&current);
    if masked_any && collapsed.starts_with("(key ") {
        let provider = backend.trim();
        let provider = if provider.is_empty() {
            "opencode-go"
        } else {
            provider
        };
        format!("{provider} {collapsed}")
    } else {
        collapsed
    }
}

fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    let hay_bytes = haystack.as_bytes();
    let needle_bytes = needle.as_bytes();
    hay_bytes
        .windows(needle_bytes.len())
        .position(|window| window.eq_ignore_ascii_case(needle_bytes))
}

fn rounded_pct_f64_to_u8(val: f64) -> Option<u8> {
    if !val.is_finite() {
        return None;
    }
    let clamped = val.round().clamp(0.0, 100.0);
    for candidate in 0_u8..=100_u8 {
        if (f64::from(candidate) - clamped).abs() < 0.5 {
            return Some(candidate);
        }
    }
    Some(100)
}

fn utilization_to_remaining_pct(utilization: f64) -> Option<u8> {
    if !utilization.is_finite() {
        return None;
    }
    let used_pct = rounded_pct_f64_to_u8(utilization * 100.0)?;
    Some(100_u8.saturating_sub(used_pct))
}

fn used_percent_to_remaining_pct(used_percent: f64) -> Option<u8> {
    let used_pct = rounded_pct_f64_to_u8(used_percent)?;
    Some(100_u8.saturating_sub(used_pct))
}

const fn normalize_epoch_to_ms(raw: u64) -> Option<u64> {
    if raw == 0 {
        None
    } else if raw < SECONDS_TO_MS_THRESHOLD {
        Some(raw.saturating_mul(1_000))
    } else {
        Some(raw)
    }
}

/// Parse Underclass `/monitor` JSON payload into bounded, key-redacted
/// [`AiSubscriptionSummary`] records. Malformed payloads return an empty vec (fail-closed).
#[must_use]
pub fn parse_underclass_monitor_json(
    bytes: &[u8],
    observed_at_ms: u64,
) -> Vec<AiSubscriptionSummary> {
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return Vec::new();
    };
    let Some(accounts) = val.get("accounts").and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    let reference_now_ms = if observed_at_ms > 0 {
        observed_at_ms
    } else {
        val.get("now_ms")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
    };

    let mut out = Vec::new();
    for acc in accounts {
        if let Some(summary) = parse_one_underclass_account(acc, reference_now_ms) {
            out.push(summary);
            if out.len() >= MAX_AI_SUBSCRIPTIONS {
                break;
            }
        }
    }
    out
}

fn parse_one_underclass_account(
    acc: &serde_json::Value,
    reference_now_ms: u64,
) -> Option<AiSubscriptionSummary> {
    if !acc.is_object() {
        return None;
    }
    let backend = acc
        .get("backend")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown")
        .to_owned();
    let raw_label = acc
        .get("label")
        .and_then(serde_json::Value::as_str)
        .or_else(|| acc.get("id").and_then(serde_json::Value::as_str))
        .unwrap_or(&backend);
    let label = sanitize_subscription_label(raw_label, &backend);
    let plan = acc
        .get("plan")
        .and_then(serde_json::Value::as_str)
        .or_else(|| {
            acc.pointer("/observation/plan")
                .and_then(serde_json::Value::as_str)
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let inflight = acc
        .get("inflight")
        .and_then(serde_json::Value::as_u64)
        .map_or(0, |v| u32::try_from(v).unwrap_or(u32::MAX));
    let sticky_sessions = acc
        .get("sticky_sessions")
        .and_then(serde_json::Value::as_u64)
        .map_or(0, |v| u32::try_from(v).unwrap_or(u32::MAX));

    let month_attempts = acc
        .pointer("/month/attempts")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let month_input_tokens = acc
        .pointer("/month/input_tokens")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let month_output_tokens = acc
        .pointer("/month/output_tokens")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);

    let mut five_hour_remaining_pct = acc
        .pointer("/observation/five_hour/utilization")
        .and_then(serde_json::Value::as_f64)
        .and_then(utilization_to_remaining_pct);
    let mut seven_day_remaining_pct = acc
        .pointer("/observation/seven_day/utilization")
        .and_then(serde_json::Value::as_f64)
        .and_then(utilization_to_remaining_pct);
    let monthly_remaining_pct = acc
        .pointer("/observation/monthly/utilization")
        .and_then(serde_json::Value::as_f64)
        .and_then(utilization_to_remaining_pct);

    for window_ptr in [
        "/quota/rate_limit/primary_window",
        "/quota/rate_limit/secondary_window",
    ] {
        if let Some(win) = acc.pointer(window_ptr) {
            let window_secs = win
                .get("limit_window_seconds")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let rem = win
                .get("used_percent")
                .and_then(serde_json::Value::as_f64)
                .and_then(used_percent_to_remaining_pct);
            if window_secs >= ONE_DAY_SECONDS {
                if seven_day_remaining_pct.is_none() {
                    seven_day_remaining_pct = rem;
                }
            } else if window_secs > 0 && five_hour_remaining_pct.is_none() {
                five_hour_remaining_pct = rem;
            }
        }
    }

    let mut is_limited = acc
        .pointer("/quota/rate_limit/limit_reached")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
        || acc
            .pointer("/quota/rate_limit/primary_window/limit_reached")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
        || acc
            .pointer("/quota/rate_limit/secondary_window/limit_reached")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);

    let mut reset_candidates: Vec<u64> = Vec::new();
    if let Some(obs_map) = acc
        .get("observation")
        .and_then(serde_json::Value::as_object)
    {
        for value in obs_map.values() {
            if let Some(win) = value.as_object() {
                if win.get("limited").and_then(serde_json::Value::as_bool) == Some(true)
                    || win
                        .get("limit_reached")
                        .and_then(serde_json::Value::as_bool)
                        == Some(true)
                {
                    is_limited = true;
                }
                if let Some(ms) = win
                    .get("resets_at_ms")
                    .and_then(serde_json::Value::as_u64)
                    .and_then(normalize_epoch_to_ms)
                {
                    reset_candidates.push(ms);
                }
            }
        }
    }
    for reset_ptr in [
        "/quota/rate_limit/primary_window/reset_at",
        "/quota/rate_limit/secondary_window/reset_at",
        "/reset_at",
    ] {
        if let Some(ms) = acc
            .pointer(reset_ptr)
            .and_then(serde_json::Value::as_u64)
            .and_then(normalize_epoch_to_ms)
        {
            reset_candidates.push(ms);
        }
    }

    let next_reset_ms = reset_candidates
        .into_iter()
        .filter(|&ts| ts > reference_now_ms)
        .min();

    let status = if is_limited {
        "limited".to_owned()
    } else {
        acc.get("status")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("unknown")
            .to_owned()
    };

    Some(AiSubscriptionSummary {
        label,
        backend,
        plan,
        status,
        inflight,
        sticky_sessions,
        five_hour_remaining_pct,
        seven_day_remaining_pct,
        monthly_remaining_pct,
        next_reset_ms,
        month_attempts,
        month_input_tokens,
        month_output_tokens,
    })
}

/// Parse bounded `sinfo -h -o "%N|%P|%c|%m|%G|%T"` or `sinfo -N -h -o "%N|%P|%C|%m|%G|%T"`
/// output into deduplicated, per-host [`SlurmNodeRecord`] entries sorted by host name.
#[must_use]
pub fn parse_sinfo_output(text: &str) -> Vec<SlurmNodeRecord> {
    let mut by_host: BTreeMap<String, SlurmNodeRecord> = BTreeMap::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split('|');
        let Some(nodes_expr) = parts.next().map(str::trim) else {
            continue;
        };
        let Some(partition_raw) = parts.next().map(str::trim) else {
            continue;
        };
        let Some(cpus_raw) = parts.next().map(str::trim) else {
            continue;
        };
        let Some(mem_raw) = parts.next().map(str::trim) else {
            continue;
        };
        let Some(gres_raw) = parts.next().map(str::trim) else {
            continue;
        };
        let Some(state_raw) = parts.next().map(str::trim) else {
            continue;
        };
        if nodes_expr.is_empty() || state_raw.is_empty() {
            continue;
        }
        let Some((cpus_total, cpus_idle)) = parse_sinfo_cpus(cpus_raw) else {
            continue;
        };
        let Ok(mem_total_mib) = mem_raw.trim_end_matches('+').parse::<u64>() else {
            continue;
        };
        let partition = partition_raw.trim_end_matches('*').trim();
        let gres = if gres_raw.is_empty() || gres_raw == "(null)" || gres_raw == "N/A" {
            None
        } else {
            Some(gres_raw.to_owned())
        };
        let state = state_raw.trim_end_matches('*').to_ascii_lowercase();

        for host in expand_slurm_hostlist(nodes_expr) {
            if by_host.len() >= MAX_PULSE_HOSTS && !by_host.contains_key(&host) {
                continue;
            }
            let entry = by_host
                .entry(host.clone())
                .or_insert_with(|| SlurmNodeRecord {
                    host,
                    cpus_total,
                    cpus_idle,
                    mem_total_mib,
                    gres: gres.clone(),
                    state: state.clone(),
                    partitions: Vec::new(),
                });
            entry.cpus_total = entry.cpus_total.max(cpus_total);
            if let Some(idle) = cpus_idle {
                entry.cpus_idle = Some(entry.cpus_idle.map_or(idle, |prev| prev.min(idle)));
            }
            entry.mem_total_mib = entry.mem_total_mib.max(mem_total_mib);
            if entry.gres.is_none() && gres.is_some() {
                entry.gres.clone_from(&gres);
            }
            if slurm_state_severity(&state) > slurm_state_severity(&entry.state) {
                entry.state.clone_from(&state);
            }
            if !partition.is_empty() && !entry.partitions.iter().any(|p| p == partition) {
                entry.partitions.push(partition.to_owned());
                entry.partitions.sort();
            }
        }
    }
    by_host.into_values().collect()
}

fn parse_sinfo_cpus(raw: &str) -> Option<(u32, Option<u32>)> {
    if raw.contains('/') {
        let mut parts = raw.split('/');
        let _alloc = parts.next()?.parse::<u32>().ok()?;
        let idle = parts.next()?.parse::<u32>().ok()?;
        let _other = parts.next()?.parse::<u32>().ok()?;
        let total = parts.next()?.parse::<u32>().ok()?;
        Some((total, Some(idle)))
    } else {
        let total = raw.trim_end_matches('+').parse::<u32>().ok()?;
        Some((total, None))
    }
}

fn slurm_state_severity(state: &str) -> u8 {
    if state.contains("down") || state.contains("fail") || state.contains("offline") {
        4
    } else if state.contains("drain") {
        3
    } else if state.contains("alloc") || state.contains("comp") {
        2
    } else if state.contains("mix") {
        1
    } else {
        0
    }
}

/// Expand a Slurm hostlist expression (e.g. `aspen[1,3],britton-desktop` or `node[01-03]`)
/// bounded to [`MAX_PULSE_HOSTS`] entries.
#[must_use]
pub fn expand_slurm_hostlist(spec: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut token = String::new();
    let mut bracket_depth: usize = 0;

    for ch in spec.chars() {
        match ch {
            '[' => {
                bracket_depth = bracket_depth.saturating_add(1);
                token.push(ch);
            }
            ']' => {
                bracket_depth = bracket_depth.saturating_sub(1);
                token.push(ch);
            }
            ',' if bracket_depth == 0 => {
                push_expanded_host_token(&token, &mut out);
                token.clear();
                if out.len() >= MAX_PULSE_HOSTS {
                    return out;
                }
            }
            _ => token.push(ch),
        }
    }
    if !token.is_empty() && out.len() < MAX_PULSE_HOSTS {
        push_expanded_host_token(&token, &mut out);
    }
    out
}

fn push_expanded_host_token(raw_token: &str, out: &mut Vec<String>) {
    let trimmed = raw_token.trim();
    if trimmed.is_empty() || out.len() >= MAX_PULSE_HOSTS {
        return;
    }
    let Some((prefix, rest)) = trimmed.split_once('[') else {
        out.push(trimmed.to_owned());
        return;
    };
    let Some((inside, suffix)) = rest.split_once(']') else {
        out.push(trimmed.to_owned());
        return;
    };
    for part in inside.split(',') {
        let piece = part.trim();
        if piece.is_empty() {
            continue;
        }
        if let Some((start_s, end_s)) = piece.split_once('-')
            && let (Ok(start), Ok(end)) =
                (start_s.trim().parse::<u32>(), end_s.trim().parse::<u32>())
            && start <= end
        {
            let width = if start_s.trim().starts_with('0') {
                start_s.trim().len()
            } else {
                0
            };
            for num in start..=end {
                if out.len() >= MAX_PULSE_HOSTS {
                    return;
                }
                if width > 0 {
                    out.push(format!("{prefix}{num:0width$}{suffix}"));
                } else {
                    out.push(format!("{prefix}{num}{suffix}"));
                }
            }
        } else {
            if out.len() >= MAX_PULSE_HOSTS {
                return;
            }
            out.push(format!("{prefix}{piece}{suffix}"));
        }
    }
}

/// Merge [`HostPulseSummary`], Slurm [`SlurmNodeRecord`], and local host telemetry into
/// [`ComputeNodeCapacity`] records with inference and training readiness verdicts.
#[must_use]
pub fn build_compute_capacity(
    hosts: &[HostPulseSummary],
    slurm_nodes: &[SlurmNodeRecord],
    local: &LocalHostTelemetry,
) -> Vec<ComputeNodeCapacity> {
    let host_map: BTreeMap<&str, &HostPulseSummary> =
        hosts.iter().map(|h| (h.host.as_str(), h)).collect();
    let slurm_map: BTreeMap<&str, &SlurmNodeRecord> =
        slurm_nodes.iter().map(|s| (s.host.as_str(), s)).collect();

    let mut all_names: BTreeSet<&str> = BTreeSet::new();
    for h in hosts {
        all_names.insert(h.host.as_str());
    }
    for s in slurm_nodes {
        all_names.insert(s.host.as_str());
    }

    let mut out = Vec::new();
    for host_name in all_names.into_iter().take(MAX_PULSE_HOSTS) {
        let host_pulse = host_map.get(host_name).copied();
        let slurm = slurm_map.get(host_name).copied();
        let is_local = local
            .hostname
            .as_deref()
            .is_some_and(|local_name| local_name.eq_ignore_ascii_case(host_name));

        let cpus_total = slurm.map_or(0, |s| s.cpus_total);
        let mem_total_mib = slurm.map_or(0, |s| s.mem_total_mib);
        let mem_used_pct = host_pulse.and_then(|h| h.mem_pct);
        let cpu_used_pct = host_pulse.and_then(|h| h.cpu_pct);
        let gpu_util_pct = host_pulse.and_then(|h| h.gpu_util_pct);
        let slurm_state = slurm.map_or_else(|| "unregistered".to_owned(), |s| s.state.clone());
        let slurm_partitions = slurm.map_or_else(Vec::new, |s| s.partitions.clone());
        let slurm_available = is_slurm_state_available(&slurm_state);

        let cpus_idle = match slurm.and_then(|s| s.cpus_idle) {
            Some(idle) => idle.min(cpus_total),
            None if cpus_total == 0 || !slurm_available => 0,
            None => match cpu_used_pct {
                Some(pct) => {
                    let free_pct = u64::from(100_u8.saturating_sub(pct.min(100)));
                    let est = u64::from(cpus_total).saturating_mul(free_pct) / 100;
                    u32::try_from(est).unwrap_or(cpus_total)
                }
                None => cpus_total,
            },
        };

        let (gpu_label, gpu_mem_used_mib, gpu_mem_total_mib) =
            resolve_gpu_memory_tier(host_name, host_pulse, slurm, mem_total_mib, mem_used_pct);

        let has_authoritative_offer =
            host_pulse.is_some_and(|h| h.has_compute_offer || !h.accelerators.is_empty());
        let attached_accels: Vec<&HostAcceleratorSummary> = host_pulse.map_or_else(Vec::new, |h| {
            h.accelerators
                .iter()
                .filter(|a| a.hotplug_state == "attached")
                .collect()
        });
        let accelerator_count = if has_authoritative_offer {
            let compute_count = attached_accels
                .iter()
                .filter(|a| a.kind != "avd_media_encoder")
                .count();
            u32::try_from(compute_count).unwrap_or(u32::MAX)
        } else if let Some(slurm_gpus) = slurm
            .and_then(|s| s.gres.as_deref())
            .and_then(parse_slurm_gres_gpu_count)
        {
            slurm_gpus
        } else if let Some(h) = host_pulse
            && h.accelerator_count > 0
        {
            h.accelerator_count
        } else {
            u32::from(gpu_mem_total_mib.is_some())
        };
        let accelerator_kinds: Vec<String> = {
            let mut kinds = BTreeSet::new();
            for accel in &attached_accels {
                kinds.insert(accel.kind.clone());
            }
            kinds.into_iter().collect()
        };
        let unified_memory_pool = if has_authoritative_offer {
            attached_accels.iter().any(|a| a.unified_memory_pool)
        } else {
            host_pulse.is_some_and(|h| h.gtt_total_mib.is_some())
                || (is_strix_halo_host(host_name)
                    && mem_total_mib >= STRIX_HALO_UNIFIED_MIN_MEM_MIB)
        };
        let warm_model_count = host_pulse.map_or(0, |h| h.warm_model_count);
        let rdma_tb_peers = host_pulse.map_or_else(Vec::new, |h| h.interconnect_peers.clone());

        let active_agents =
            host_pulse.map_or(0, |h| u32::try_from(h.active_agents).unwrap_or(u32::MAX));
        let active_vms = host_pulse.map_or(0, |h| h.active_vms);
        let local_models_running = if is_local {
            local
                .local_models_running
                .iter()
                .take(MAX_LOCAL_MODELS)
                .cloned()
                .collect()
        } else {
            Vec::new()
        };

        let host_healthy = host_pulse.is_none_or(|h| h.ready && !h.draining);
        let gpu_mem_free_mib = match (gpu_mem_total_mib, gpu_mem_used_mib) {
            (Some(total), Some(used)) => Some(total.saturating_sub(used)),
            (Some(total), None) => Some(total),
            _ => None,
        };

        let (inference_ready, inference_verdict) = evaluate_inference_readiness(
            host_healthy,
            slurm_available,
            gpu_mem_total_mib,
            gpu_mem_free_mib,
            mem_used_pct,
            gpu_util_pct,
            &local_models_running,
        );
        let (training_ready, training_verdict) = evaluate_training_readiness(
            host_healthy,
            slurm_available,
            gpu_mem_total_mib,
            gpu_mem_free_mib,
            mem_used_pct,
            cpu_used_pct,
            gpu_util_pct,
        );

        out.push(ComputeNodeCapacity {
            host: host_name.to_owned(),
            cpus_total,
            cpus_idle,
            mem_total_mib,
            mem_used_pct,
            cpu_used_pct,
            gpu_label,
            gpu_util_pct,
            gpu_mem_used_mib,
            gpu_mem_total_mib,
            vram_headroom_mib: gpu_mem_free_mib,
            accelerator_count,
            accelerator_kinds,
            unified_memory_pool,
            warm_model_count,
            rdma_tb_peers,
            slurm_state,
            slurm_partitions,
            active_agents,
            active_vms,
            local_models_running,
            inference_ready,
            inference_verdict,
            training_ready,
            training_verdict,
        });
    }
    out
}

fn is_slurm_state_available(state: &str) -> bool {
    let lower = state.to_ascii_lowercase();
    !lower.contains("down")
        && !lower.contains("drain")
        && !lower.contains("offline")
        && !lower.contains("fail")
}

fn is_strix_halo_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("aspen1") || host.eq_ignore_ascii_case("aspen3")
}

fn resolve_gpu_memory_tier(
    host_name: &str,
    host_pulse: Option<&HostPulseSummary>,
    slurm: Option<&SlurmNodeRecord>,
    mem_total_mib: u64,
    mem_used_pct: Option<u8>,
) -> (Option<String>, Option<u64>, Option<u64>) {
    let slurm_gres = slurm.and_then(|s| s.gres.clone());

    if let Some(pulse) = host_pulse
        && (pulse.has_compute_offer || !pulse.accelerators.is_empty())
    {
        let attached: Vec<&HostAcceleratorSummary> = pulse
            .accelerators
            .iter()
            .filter(|a| a.hotplug_state == "attached" && a.kind != "avd_media_encoder")
            .collect();
        if !attached.is_empty() {
            let total_mib = attached
                .iter()
                .fold(0_u64, |acc, a| acc.saturating_add(a.vram_total_mib));
            let used_mib = attached
                .iter()
                .fold(0_u64, |acc, a| acc.saturating_add(a.vram_used_mib));
            let label = format_attached_accelerators_label(&attached, total_mib);
            return (Some(label), Some(used_mib), Some(total_mib));
        }
        return (
            Some("No attached accelerators".to_owned()),
            Some(0),
            Some(0),
        );
    }

    let vram_total = host_pulse.and_then(|h| h.vram_total_mib);
    let vram_used = host_pulse.and_then(|h| h.vram_used_mib);
    let gtt_total = host_pulse.and_then(|h| h.gtt_total_mib);
    let gtt_used = host_pulse.and_then(|h| h.gtt_used_mib);

    // If local GTT > VRAM, report GTT as the effective GPU memory pool (AMD APU / unified GTT).
    if let Some(gtt_tot) = gtt_total
        && gtt_tot > vram_total.unwrap_or(0)
    {
        let label =
            slurm_gres.or_else(|| Some(format!("AMD Unified GTT ({} GiB)", gtt_tot / 1024)));
        return (label, gtt_used, Some(gtt_tot));
    }
    if let Some(vram_tot) = vram_total {
        let label =
            slurm_gres.or_else(|| Some(format!("Discrete GPU ({} GiB VRAM)", vram_tot / 1024)));
        return (label, vram_used, Some(vram_tot));
    }
    if is_strix_halo_host(host_name) && mem_total_mib >= STRIX_HALO_UNIFIED_MIN_MEM_MIB {
        let est_used =
            mem_used_pct.map(|pct| mem_total_mib.saturating_mul(u64::from(pct.min(100))) / 100);
        let label = slurm_gres.or_else(|| {
            Some(format!(
                "AMD Strix Halo Unified (~{} GiB)",
                mem_total_mib / 1024
            ))
        });
        return (label, est_used, Some(mem_total_mib));
    }
    (slurm_gres, None, None)
}

#[derive(Default)]
struct ProjectedOfferTelemetry {
    accelerators: Vec<HostAcceleratorSummary>,
    accelerator_count: u32,
    vram_used_mib: Option<u64>,
    vram_total_mib: Option<u64>,
    gtt_used_mib: Option<u64>,
    gtt_total_mib: Option<u64>,
    warm_model_count: u32,
    kv_cache_prefix_count: u32,
    interconnect_peers: Vec<String>,
}

fn project_host_offer_telemetry(
    offer: Option<&kiln_adapter_lattice::compute_inventory::gres::ComputeOfferV1>,
) -> ProjectedOfferTelemetry {
    let Some(offer) = offer else {
        return ProjectedOfferTelemetry::default();
    };

    let mut summaries = Vec::with_capacity(offer.accelerators.len());
    let mut compute_count: u32 = 0;
    let mut discrete_total: u64 = 0;
    let mut discrete_used: u64 = 0;
    let mut has_discrete = false;
    let mut unified_total: u64 = 0;
    let mut unified_used: u64 = 0;
    let mut has_unified = false;

    for accel in &offer.accelerators {
        let util_pct = u8::try_from((u64::from(accel.effective_pressure_permille()) / 10).min(100))
            .unwrap_or(100);
        let label = accel
            .label
            .clone()
            .unwrap_or_else(|| accel.kind.display_name().to_owned());
        summaries.push(HostAcceleratorSummary {
            device_id: accel.device_id.clone(),
            kind: accel.kind.as_str().to_owned(),
            label,
            vram_total_mib: accel.vram_total_mib,
            vram_used_mib: accel.vram_used_mib,
            vram_headroom_mib: accel.vram_headroom_mib(),
            util_pct,
            unified_memory_pool: accel.unified_memory_pool,
            hotplug_state: accel.hotplug_state.as_str().to_owned(),
            generation_epoch: accel.generation_epoch,
        });
        if accel.is_schedulable() && accel.kind.is_compute_accelerator() {
            compute_count = compute_count.saturating_add(1);
            if accel.unified_memory_pool {
                has_unified = true;
                unified_total = unified_total.saturating_add(accel.vram_total_mib);
                unified_used = unified_used.saturating_add(accel.vram_used_mib);
            } else {
                has_discrete = true;
                discrete_total = discrete_total.saturating_add(accel.vram_total_mib);
                discrete_used = discrete_used.saturating_add(accel.vram_used_mib);
            }
        }
    }

    let mut peers: Vec<String> = offer
        .peer_links
        .iter()
        .filter(|link| link.is_spillover_eligible())
        .map(|link| link.peer_host.clone())
        .collect();
    peers.sort();
    peers.dedup();

    let warm_model_count = u32::try_from(offer.warm_model_digests.len()).unwrap_or(u32::MAX);
    let kv_prefix_count = u32::try_from(offer.kv_cache_prefixes.len()).unwrap_or(u32::MAX);

    ProjectedOfferTelemetry {
        accelerators: summaries,
        accelerator_count: compute_count,
        vram_used_mib: has_discrete.then_some(discrete_used),
        vram_total_mib: has_discrete.then_some(discrete_total),
        gtt_used_mib: has_unified.then_some(unified_used),
        gtt_total_mib: has_unified.then_some(unified_total),
        warm_model_count,
        kv_cache_prefix_count: kv_prefix_count,
        interconnect_peers: peers,
    }
}

fn format_attached_accelerators_label(
    attached: &[&HostAcceleratorSummary],
    total_mib: u64,
) -> String {
    let mut counts: BTreeMap<&str, u32> = BTreeMap::new();
    for accel in attached {
        let entry = counts.entry(accel.label.as_str()).or_insert(0);
        *entry = entry.saturating_add(1);
    }
    let parts: Vec<String> = counts
        .into_iter()
        .map(|(label, count)| {
            if count > 1 {
                format!("{count}x {label}")
            } else {
                label.to_owned()
            }
        })
        .collect();
    let unified = attached.iter().any(|a| a.unified_memory_pool);
    let pool_suffix = if unified { " Unified" } else { "" };
    format!(
        "{} ({} GiB{pool_suffix})",
        parts.join(" + "),
        total_mib / 1024
    )
}

fn parse_slurm_gres_gpu_count(raw: &str) -> Option<u32> {
    let mut total: u32 = 0;
    for item in raw.split(',') {
        let trimmed = item.trim();
        let lower = trimmed.to_ascii_lowercase();
        if !lower.starts_with("gpu:") {
            continue;
        }
        let without_parens = trimmed.split('(').next().unwrap_or(trimmed).trim();
        let count_segment = without_parens.rsplit(':').next()?.trim();
        if let Ok(n) = count_segment.parse::<u32>() {
            total = total.saturating_add(n);
        }
    }
    (total > 0).then_some(total)
}

fn aggregate_fleet_accelerators(
    hosts: &[HostPulseSummary],
    compute_capacity: &[ComputeNodeCapacity],
) -> (u32, u64, u64, BTreeMap<String, u32>) {
    let mut fleet_max_gpus: u32 = 0;
    let mut fleet_vram_total_mib: u64 = 0;
    let mut fleet_vram_headroom_mib: u64 = 0;
    let mut by_kind: BTreeMap<String, u32> = BTreeMap::new();

    for node in compute_capacity {
        fleet_max_gpus = fleet_max_gpus.saturating_add(node.accelerator_count);
        if let Some(total) = node.gpu_mem_total_mib {
            fleet_vram_total_mib = fleet_vram_total_mib.saturating_add(total);
        }
        if let Some(free) = node.vram_headroom_mib {
            fleet_vram_headroom_mib = fleet_vram_headroom_mib.saturating_add(free);
        }
    }
    for host in hosts {
        for accel in &host.accelerators {
            if accel.hotplug_state == "attached" {
                let entry = by_kind.entry(accel.kind.clone()).or_insert(0);
                *entry = entry.saturating_add(1);
            }
        }
    }

    (
        fleet_max_gpus,
        fleet_vram_total_mib,
        fleet_vram_headroom_mib,
        by_kind,
    )
}

fn evaluate_inference_readiness(
    host_healthy: bool,
    slurm_available: bool,
    gpu_mem_total_mib: Option<u64>,
    gpu_mem_free_mib: Option<u64>,
    mem_used_pct: Option<u8>,
    gpu_util_pct: Option<u8>,
    local_models_running: &[String],
) -> (bool, String) {
    if !host_healthy || !slurm_available {
        return (
            false,
            "Unavailable (host/slurm draining or down)".to_owned(),
        );
    }
    let total = gpu_mem_total_mib.unwrap_or(0);
    if total < INFERENCE_MIN_GPU_MEM_MIB {
        return (false, "Insufficient GPU memory (<16 GiB)".to_owned());
    }
    if mem_used_pct.is_some_and(|m| m >= READY_MAX_MEM_USED_PCT)
        || gpu_util_pct.is_some_and(|g| g >= READY_MAX_GPU_UTIL_PCT)
    {
        return (false, "Busy (high memory or GPU utilization)".to_owned());
    }
    let free = gpu_mem_free_mib.unwrap_or(0);
    if free < INFERENCE_MIN_GPU_MEM_MIB {
        return (
            false,
            "Insufficient free GPU memory (<16 GiB free)".to_owned(),
        );
    }
    let free_gib = free / 1024;
    let tier = if free >= 65_536 {
        format!("Ready (~{free_gib} GiB free; 70B+ Q4 / 32B FP16)")
    } else {
        format!("Ready (~{free_gib} GiB free; 7B-32B local inference)")
    };
    if local_models_running.is_empty() {
        (true, tier)
    } else {
        (
            true,
            format!("{tier}; serving {}", local_models_running.join(", ")),
        )
    }
}

fn evaluate_training_readiness(
    host_healthy: bool,
    slurm_available: bool,
    gpu_mem_total_mib: Option<u64>,
    gpu_mem_free_mib: Option<u64>,
    mem_used_pct: Option<u8>,
    cpu_used_pct: Option<u8>,
    gpu_util_pct: Option<u8>,
) -> (bool, String) {
    if !host_healthy || !slurm_available {
        return (
            false,
            "Unavailable (host/slurm draining or down)".to_owned(),
        );
    }
    let total = gpu_mem_total_mib.unwrap_or(0);
    if total < TRAINING_MIN_GPU_MEM_MIB {
        return (
            false,
            "Insufficient GPU memory (<48 GiB for training)".to_owned(),
        );
    }
    if mem_used_pct.is_some_and(|m| m >= READY_MAX_MEM_USED_PCT)
        || cpu_used_pct.is_some_and(|c| c >= READY_MAX_CPU_USED_PCT)
        || gpu_util_pct.is_some_and(|g| g >= READY_MAX_GPU_UTIL_PCT)
    {
        return (
            false,
            "Host under load (offload or wait before training)".to_owned(),
        );
    }
    let free = gpu_mem_free_mib.unwrap_or(0);
    if free < TRAINING_MIN_GPU_MEM_MIB {
        return (
            false,
            "Insufficient free GPU memory (<48 GiB free)".to_owned(),
        );
    }
    let free_gib = free / 1024;
    (
        true,
        format!("Ready (~{free_gib} GiB free; LoRA/fine-tune capable)"),
    )
}

/// Compute a deterministic fleet workload offload recommendation from live host pressure.
///
/// Triggers when any host has `cpu_pct >= 80`, `mem_pct >= 80`, or `active_agents >= 4`,
/// and another healthy non-draining host has `cpu_pct <= 40` and `mem_pct <= 70`.
#[must_use]
pub fn compute_offload_recommendation(hosts: &[HostPulseSummary]) -> OffloadRecommendation {
    let source = hosts
        .iter()
        .filter(|h| {
            h.cpu_pct.is_some_and(|c| c >= OFFLOAD_SOURCE_CPU_PCT)
                || h.mem_pct.is_some_and(|m| m >= OFFLOAD_SOURCE_MEM_PCT)
                || h.active_agents >= OFFLOAD_SOURCE_AGENTS
        })
        .max_by(|a, b| {
            let a_peak = a.cpu_pct.unwrap_or(0).max(a.mem_pct.unwrap_or(0));
            let b_peak = b.cpu_pct.unwrap_or(0).max(b.mem_pct.unwrap_or(0));
            a_peak
                .cmp(&b_peak)
                .then_with(|| a.active_agents.cmp(&b.active_agents))
                .then_with(|| b.host.cmp(&a.host))
        });

    let Some(src) = source else {
        return OffloadRecommendation {
            should_offload: false,
            source_host: None,
            target_host: None,
            severity: "ok".to_owned(),
            summary: "Fleet load balanced; no offload needed".to_owned(),
        };
    };

    let target = hosts
        .iter()
        .filter(|h| {
            h.host != src.host
                && h.ready
                && !h.draining
                && h.cpu_pct.is_some_and(|c| c <= OFFLOAD_TARGET_MAX_CPU_PCT)
                && h.mem_pct.is_some_and(|m| m <= OFFLOAD_TARGET_MAX_MEM_PCT)
        })
        .min_by(|a, b| {
            let a_score = u16::from(a.cpu_pct.unwrap_or(0)) + u16::from(a.mem_pct.unwrap_or(0));
            let b_score = u16::from(b.cpu_pct.unwrap_or(0)) + u16::from(b.mem_pct.unwrap_or(0));
            a_score
                .cmp(&b_score)
                .then_with(|| a.active_agents.cmp(&b.active_agents))
                .then_with(|| a.host.cmp(&b.host))
        });

    let Some(tgt) = target else {
        return OffloadRecommendation {
            should_offload: false,
            source_host: None,
            target_host: None,
            severity: "ok".to_owned(),
            summary: format!(
                "Load elevated on {} ({}), no idle target host available",
                src.host,
                format_host_pressure_stats(src),
            ),
        };
    };

    let is_urgent = src.cpu_pct.is_some_and(|c| c >= OFFLOAD_URGENT_PCT)
        || src.mem_pct.is_some_and(|m| m >= OFFLOAD_URGENT_PCT);
    let severity = if is_urgent { "urgent" } else { "advisory" };

    OffloadRecommendation {
        should_offload: true,
        source_host: Some(src.host.clone()),
        target_host: Some(tgt.host.clone()),
        severity: severity.to_owned(),
        summary: format!(
            "Offload from {} ({}) to {} ({})",
            src.host,
            format_host_pressure_stats(src),
            tgt.host,
            format_host_pressure_stats(tgt),
        ),
    }
}

fn format_host_pressure_stats(host: &HostPulseSummary) -> String {
    let cpu = host
        .cpu_pct
        .map_or_else(|| "n/a".to_owned(), |c| format!("{c}%"));
    let mem = host
        .mem_pct
        .map_or_else(|| "n/a".to_owned(), |m| format!("{m}%"));
    format!("CPU {cpu}, MEM {mem}, {} agents", host.active_agents)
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
        && let Some((prefix_raw, inside_raw)) = without_gt.rsplit_once('<')
    {
        let inside = inside_raw.trim();
        if inside.contains('@') {
            let prefix = prefix_raw.trim();
            if prefix.is_empty() { inside } else { prefix }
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
