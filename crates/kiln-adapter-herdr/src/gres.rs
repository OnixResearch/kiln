//! Strongly-typed `molten.compute.offer.v1` accelerator GRES descriptors,
//! multi-factor placement scoring, RDMA/Thunderbolt multi-node spillover, and
//! hot-plug accelerator admission/eviction reconciliation.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::inventory::{AgentKind, HerdrInventory, HerdrMachine};
use crate::placement::{
    HostPressure, MAX_PRESSURE_PERMILLE, MachineLoad, Occupancy, PressurePolicy,
    UNOBSERVED_PRESSURE_FALLBACK_PERMILLE,
};

/// Canonical schema identifier for `molten.compute.offer.v1` accelerator offers.
pub const COMPUTE_OFFER_V1_SCHEMA: &str = "molten.compute.offer.v1";
/// Maximum accelerators accepted in one host compute offer.
pub const MAX_ACCELERATORS_PER_HOST: usize = 32;
/// Maximum warm Bao CAS model-weight digests accepted in one host offer.
pub const MAX_WARM_MODEL_DIGESTS: usize = 128;
/// Maximum KV-cache prefix affinity keys accepted in one host offer.
pub const MAX_KV_CACHE_PREFIXES: usize = 128;
/// Maximum RDMA/Thunderbolt peer interconnect links accepted in one host offer.
pub const MAX_PEER_LINKS: usize = 32;
/// Maximum byte length for device IDs, labels, host IDs, and KV-cache prefix keys.
pub const MAX_GRES_TOKEN_BYTES: usize = 128;
/// Minimum peer link bandwidth (Gbps) required for multi-node model spillover.
pub const MIN_SPILLOVER_BANDWIDTH_GBPS: u32 = 20;
/// Minimum peer link MTU (bytes) required for multi-node model spillover.
pub const MIN_SPILLOVER_MTU_BYTES: u32 = 1_500;
/// Maximum spillover peer hops combined with a primary host.
pub const MAX_SPILLOVER_PEERS: usize = 4;
/// Maximum exact integer VRAM bound (`2^53 - 1`, matching `kiln-ci-core` `MAX_EXACT_NUMBER`).
pub const MAX_EXACT_VRAM_MIB: u64 = 9_007_199_254_740_991;

const SCORE_BASELINE: u32 = 10_000;
const KIND_PRIMARY_BONUS: u32 = 800;
const KIND_RANK_STEP: u32 = 200;
const WARM_MODEL_LOCALITY_BONUS: u32 = 450;
const KV_CACHE_AFFINITY_BONUS: u32 = 300;
const UNIFIED_MEMORY_BONUS: u32 = 150;
const MAX_HEADROOM_BONUS: u32 = 120;
const SPILLOVER_BASE_PENALTY: u32 = 600;
const SPILLOVER_PER_PEER_PENALTY: u32 = 150;
const REFERENCE_PREFIX: &str = "blake3:";

/// Strongly-typed accelerator hardware classes advertised via `molten.compute.offer.v1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcceleratorKind {
    AmdRocmGpu,
    NvidiaCudaGpu,
    TenstorrentBlackhole,
    AmdXdnaNpu,
    AppleG14dGpu,
    AppleAmx,
    NvidiaGb10,
    AvdMediaEncoder,
}

impl AcceleratorKind {
    /// All supported accelerator kinds in canonical order.
    pub const ALL: [Self; 8] = [
        Self::AmdRocmGpu,
        Self::NvidiaCudaGpu,
        Self::TenstorrentBlackhole,
        Self::AmdXdnaNpu,
        Self::AppleG14dGpu,
        Self::AppleAmx,
        Self::NvidiaGb10,
        Self::AvdMediaEncoder,
    ];

    /// Canonical snake_case wire label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AmdRocmGpu => "amd_rocm_gpu",
            Self::NvidiaCudaGpu => "nvidia_cuda_gpu",
            Self::TenstorrentBlackhole => "tenstorrent_blackhole",
            Self::AmdXdnaNpu => "amd_xdna_npu",
            Self::AppleG14dGpu => "apple_g14d_gpu",
            Self::AppleAmx => "apple_amx",
            Self::NvidiaGb10 => "nvidia_gb10",
            Self::AvdMediaEncoder => "avd_media_encoder",
        }
    }

    /// Parse a canonical snake_case accelerator kind label.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        Self::ALL
            .into_iter()
            .find(|kind| kind.as_str().eq_ignore_ascii_case(trimmed))
    }

    /// Whether this accelerator counts toward compute GPU/AI-accelerator GRES totals
    /// (GPUs, Blackhole P150a, GB10, XDNA NPU, AMX).
    #[must_use]
    pub const fn is_compute_accelerator(self) -> bool {
        !matches!(self, Self::AvdMediaEncoder)
    }

    /// Whether this accelerator is a dedicated neural/matrix coprocessor (NPU/AMX).
    #[must_use]
    pub const fn is_npu_or_matrix(self) -> bool {
        matches!(self, Self::AmdXdnaNpu | Self::AppleAmx)
    }
}

/// Hot-plug lifecycle state for removable/PCIe/USB4 accelerators (e.g., USB4 RTX 5080 eGPU).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotplugState {
    Attached,
    Detaching,
    Detached,
    Faulted,
}

impl HotplugState {
    /// Only `Attached` accelerators may admit new workloads.
    #[must_use]
    pub const fn is_schedulable(self) -> bool {
        matches!(self, Self::Attached)
    }
}

/// Peer-to-peer fabric transport connecting fleet hosts for model spillover.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterconnectKind {
    Thunderbolt,
    Rdma,
    RoceV2,
    InfiniBand,
    Ethernet,
}

impl InterconnectKind {
    /// Whether this fabric supports low-latency multi-node model spillover.
    #[must_use]
    pub const fn supports_model_spillover(self) -> bool {
        matches!(
            self,
            Self::Thunderbolt | Self::Rdma | Self::RoceV2 | Self::InfiniBand
        )
    }
}

/// Directed peer interconnect link advertised in a host's `molten.compute.offer.v1`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterconnectLink {
    pub peer_host: String,
    pub transport: InterconnectKind,
    pub mtu_bytes: u32,
    pub bandwidth_gbps: u32,
    pub healthy: bool,
}

impl InterconnectLink {
    /// Validate link bounds fail-closed.
    ///
    /// # Errors
    /// Returns a diagnostic when host identifier, MTU, or bandwidth is invalid.
    pub fn validate(&self) -> Result<(), &'static str> {
        if !kiln_types::bounded_text(&self.peer_host, MAX_GRES_TOKEN_BYTES) {
            return Err("invalid interconnect peer_host");
        }
        if self.mtu_bytes < 576 || self.mtu_bytes > 65_535 {
            return Err("interconnect mtu_bytes out of bounds");
        }
        if self.bandwidth_gbps == 0 || self.bandwidth_gbps > 10_000 {
            return Err("interconnect bandwidth_gbps out of bounds");
        }
        Ok(())
    }

    /// Whether this link is healthy and meets multi-node spillover fabric thresholds.
    #[must_use]
    pub const fn is_spillover_eligible(&self) -> bool {
        self.healthy
            && self.transport.supports_model_spillover()
            && self.bandwidth_gbps >= MIN_SPILLOVER_BANDWIDTH_GBPS
            && self.mtu_bytes >= MIN_SPILLOVER_MTU_BYTES
    }
}

/// One accelerator device advertised in a host's `molten.compute.offer.v1`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcceleratorGresDescriptor {
    pub device_id: String,
    pub kind: AcceleratorKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub vram_total_mib: u64,
    pub vram_used_mib: u64,
    pub compute_util_permille: u16,
    #[serde(default)]
    pub unified_memory_pool: bool,
    pub hotplug_state: HotplugState,
    pub generation_epoch: u64,
}

impl AcceleratorGresDescriptor {
    /// Validate accelerator bounds fail-closed.
    ///
    /// # Errors
    /// Returns a diagnostic if any field violates structural or numeric bounds.
    pub fn validate(&self) -> Result<(), &'static str> {
        if !kiln_types::bounded_text(&self.device_id, MAX_GRES_TOKEN_BYTES) {
            return Err("invalid accelerator device_id");
        }
        if self
            .label
            .as_deref()
            .is_some_and(|l| !kiln_types::bounded_text(l, MAX_GRES_TOKEN_BYTES))
        {
            return Err("invalid accelerator label");
        }
        if self.vram_total_mib > MAX_EXACT_VRAM_MIB || self.vram_used_mib > MAX_EXACT_VRAM_MIB {
            return Err("accelerator vram exceeds MAX_EXACT_VRAM_MIB");
        }
        if self.vram_used_mib > self.vram_total_mib {
            return Err("accelerator vram_used_mib exceeds vram_total_mib");
        }
        if self.compute_util_permille > MAX_PRESSURE_PERMILLE {
            return Err("accelerator compute_util_permille exceeds 1000");
        }
        if self.generation_epoch == 0 {
            return Err("accelerator generation_epoch must be greater than zero");
        }
        Ok(())
    }

    /// Whether this device can admit new workloads right now.
    #[must_use]
    pub const fn is_schedulable(&self) -> bool {
        self.hotplug_state.is_schedulable()
    }

    /// Available VRAM headroom in MiB (`0` when not `Attached`).
    #[must_use]
    pub const fn vram_headroom_mib(&self) -> u64 {
        if self.is_schedulable() {
            self.vram_total_mib.saturating_sub(self.vram_used_mib)
        } else {
            0
        }
    }

    /// Memory utilization in permille (`0..=1000`), computed in `u128` to avoid
    /// intermediate multiplication saturation on large VRAM totals.
    #[must_use]
    pub fn vram_pressure_permille(&self) -> u16 {
        if self.vram_total_mib == 0 {
            return 0;
        }
        let scaled = (u128::from(self.vram_used_mib) * u128::from(MAX_PRESSURE_PERMILLE))
            / u128::from(self.vram_total_mib);
        u16::try_from(scaled.min(u128::from(MAX_PRESSURE_PERMILLE)))
            .unwrap_or(MAX_PRESSURE_PERMILLE)
    }

    /// Effective accelerator pressure (`max(compute_util_permille, vram_pressure_permille)`).
    #[must_use]
    pub fn effective_pressure_permille(&self) -> u16 {
        self.compute_util_permille
            .max(self.vram_pressure_permille())
    }
}

/// Host-level `molten.compute.offer.v1` accelerator GRES offer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComputeOfferV1 {
    pub schema: String,
    pub host_id: String,
    pub revision: u64,
    pub topology_generation: u64,
    pub observed_at_ms: u64,
    #[serde(default)]
    pub accelerators: Vec<AcceleratorGresDescriptor>,
    #[serde(default)]
    pub warm_model_digests: BTreeSet<String>,
    #[serde(default)]
    pub kv_cache_prefixes: BTreeSet<String>,
    #[serde(default)]
    pub peer_links: Vec<InterconnectLink>,
}

impl ComputeOfferV1 {
    /// Validate the entire `molten.compute.offer.v1` document fail-closed.
    ///
    /// # Errors
    /// Returns a diagnostic if schema, bounds, digests, device IDs, or links are invalid.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.schema != COMPUTE_OFFER_V1_SCHEMA {
            return Err("unsupported compute offer schema");
        }
        if !kiln_types::bounded_text(&self.host_id, MAX_GRES_TOKEN_BYTES) {
            return Err("invalid compute offer host_id");
        }
        if self.revision == 0 || self.topology_generation == 0 {
            return Err("compute offer revision and topology_generation must be non-zero");
        }
        if self.accelerators.len() > MAX_ACCELERATORS_PER_HOST {
            return Err("compute offer exceeds max accelerators per host");
        }
        if self.warm_model_digests.len() > MAX_WARM_MODEL_DIGESTS {
            return Err("compute offer exceeds max warm model digests");
        }
        if self.kv_cache_prefixes.len() > MAX_KV_CACHE_PREFIXES {
            return Err("compute offer exceeds max kv_cache_prefixes");
        }
        if self.peer_links.len() > MAX_PEER_LINKS {
            return Err("compute offer exceeds max peer links");
        }

        let mut seen_devices = BTreeSet::new();
        for accel in &self.accelerators {
            accel.validate()?;
            if !seen_devices.insert(accel.device_id.as_str()) {
                return Err("duplicate accelerator device_id in compute offer");
            }
        }
        for digest in &self.warm_model_digests {
            if !is_valid_bao_digest(digest) {
                return Err("invalid Bao CAS model digest in compute offer");
            }
        }
        for prefix in &self.kv_cache_prefixes {
            if !kiln_types::bounded_text(prefix, MAX_GRES_TOKEN_BYTES) {
                return Err("invalid kv_cache_prefix token in compute offer");
            }
        }
        for link in &self.peer_links {
            link.validate()?;
            if link.peer_host == self.host_id {
                return Err("interconnect peer_host must not reference self");
            }
        }
        Ok(())
    }

    /// Derive backward-compatible scalar `gpu_permille` (`0..=1000`) from attached
    /// compute accelerators in this offer (`None` when no attached compute accelerators exist).
    #[must_use]
    pub fn derived_gpu_permille(&self) -> Option<u16> {
        self.accelerators
            .iter()
            .filter(|accel| accel.is_schedulable() && accel.kind.is_compute_accelerator())
            .map(AcceleratorGresDescriptor::effective_pressure_permille)
            .max()
    }

    /// Count of attached accelerators of any kind.
    #[must_use]
    pub fn attached_accelerator_count(&self) -> u32 {
        let count = self
            .accelerators
            .iter()
            .filter(|accel| accel.is_schedulable())
            .count();
        u32::try_from(count).unwrap_or(u32::MAX)
    }

    /// Count of attached compute accelerators (GPUs, Blackhole P150a, GB10, XDNA NPU, AMX).
    #[must_use]
    pub fn attached_compute_gpu_count(&self) -> u32 {
        let count = self
            .accelerators
            .iter()
            .filter(|accel| accel.is_schedulable() && accel.kind.is_compute_accelerator())
            .count();
        u32::try_from(count).unwrap_or(u32::MAX)
    }

    /// Total VRAM (MiB) across attached accelerators.
    #[must_use]
    pub fn attached_vram_total_mib(&self) -> u64 {
        self.accelerators
            .iter()
            .filter(|accel| accel.is_schedulable())
            .fold(0_u64, |acc, accel| acc.saturating_add(accel.vram_total_mib))
    }

    /// Used VRAM (MiB) across attached accelerators.
    #[must_use]
    pub fn attached_vram_used_mib(&self) -> u64 {
        self.accelerators
            .iter()
            .filter(|accel| accel.is_schedulable())
            .fold(0_u64, |acc, accel| acc.saturating_add(accel.vram_used_mib))
    }

    /// Free VRAM headroom (MiB) across attached accelerators.
    #[must_use]
    pub fn attached_vram_headroom_mib(&self) -> u64 {
        self.accelerators
            .iter()
            .filter(|accel| accel.is_schedulable())
            .fold(0_u64, |acc, accel| {
                acc.saturating_add(accel.vram_headroom_mib())
            })
    }

    /// Whether this host already holds a warm Bao CAS digest for `digest`.
    #[must_use]
    pub fn has_warm_model(&self, digest: &str) -> bool {
        let needle = normalize_bao_digest(digest);
        if !kiln_types::is_valid_lowercase_blake3_hex(needle) {
            return false;
        }
        self.warm_model_digests
            .iter()
            .any(|candidate| normalize_bao_digest(candidate) == needle)
    }

    /// Whether this host already holds a warm KV-cache prefix matching `prefix`.
    #[must_use]
    pub fn has_kv_cache_prefix(&self, prefix: &str) -> bool {
        let trimmed = prefix.trim();
        !trimmed.is_empty() && self.kv_cache_prefixes.contains(trimmed)
    }

    /// Look up one accelerator descriptor by `device_id`.
    #[must_use]
    pub fn accelerator(&self, device_id: &str) -> Option<&AcceleratorGresDescriptor> {
        self.accelerators
            .iter()
            .find(|accel| accel.device_id == device_id)
    }
}

/// Validate a Bao CAS model-weight digest (`<64-lowercase-hex>` or `blake3:<64-lowercase-hex>`).
#[must_use]
pub fn is_valid_bao_digest(value: &str) -> bool {
    kiln_types::is_valid_lowercase_blake3_hex(normalize_bao_digest(value))
}

/// Strip an optional `blake3:` prefix from a digest string.
#[must_use]
pub fn normalize_bao_digest(value: &str) -> &str {
    value.strip_prefix(REFERENCE_PREFIX).unwrap_or(value)
}

/// High-level workload execution profile guiding accelerator class preference.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkloadProfile {
    #[default]
    GeneralAgent,
    LlmInference,
    LlmTraining,
    AudioEmbedding,
    MediaTranscode,
}

impl WorkloadProfile {
    /// Default preferred accelerator class ranking for this workload profile.
    #[must_use]
    pub const fn default_preferred_kinds(self) -> &'static [AcceleratorKind] {
        match self {
            Self::GeneralAgent => &[],
            Self::LlmInference => &[
                AcceleratorKind::TenstorrentBlackhole,
                AcceleratorKind::NvidiaGb10,
                AcceleratorKind::NvidiaCudaGpu,
                AcceleratorKind::AmdRocmGpu,
                AcceleratorKind::AppleG14dGpu,
                AcceleratorKind::AppleAmx,
            ],
            Self::LlmTraining => &[
                AcceleratorKind::AmdRocmGpu,
                AcceleratorKind::NvidiaCudaGpu,
                AcceleratorKind::TenstorrentBlackhole,
                AcceleratorKind::NvidiaGb10,
                AcceleratorKind::AppleG14dGpu,
            ],
            Self::AudioEmbedding => &[
                AcceleratorKind::AmdXdnaNpu,
                AcceleratorKind::AppleAmx,
                AcceleratorKind::AmdRocmGpu,
                AcceleratorKind::NvidiaCudaGpu,
                AcceleratorKind::AppleG14dGpu,
            ],
            Self::MediaTranscode => &[
                AcceleratorKind::AvdMediaEncoder,
                AcceleratorKind::NvidiaCudaGpu,
                AcceleratorKind::AmdRocmGpu,
                AcceleratorKind::AppleG14dGpu,
            ],
        }
    }
}

/// Accelerator GRES placement requirement for one workload or attempt.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkloadGresRequirement {
    #[serde(default)]
    pub profile: WorkloadProfile,
    #[serde(default)]
    pub preferred_kinds: Vec<AcceleratorKind>,
    #[serde(default)]
    pub require_preferred_kind: bool,
    #[serde(default)]
    pub min_vram_mib: u64,
    #[serde(default)]
    pub prefer_unified_memory: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_weight_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kv_cache_prefix: Option<String>,
    #[serde(default)]
    pub allow_multi_node_spillover: bool,
}

impl WorkloadGresRequirement {
    /// Whether this requirement needs an attached accelerator GRES device.
    #[must_use]
    pub fn requires_accelerator(&self) -> bool {
        self.profile != WorkloadProfile::GeneralAgent
            || !self.preferred_kinds.is_empty()
            || self.min_vram_mib > 0
            || self.model_weight_digest.is_some()
            || self.kv_cache_prefix.is_some()
    }

    /// Effective accelerator kind ranking (explicit preferences, else profile defaults).
    #[must_use]
    pub fn effective_preferred_kinds(&self) -> &[AcceleratorKind] {
        if self.preferred_kinds.is_empty() {
            self.profile.default_preferred_kinds()
        } else {
            &self.preferred_kinds
        }
    }
}

/// Deterministic accelerator-aware placement decision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GresPlacementDecision {
    pub machine: String,
    pub kind: AgentKind,
    pub slot: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accelerator_device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accelerator_kind: Option<AcceleratorKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accelerator_epoch: Option<u64>,
    #[serde(default)]
    pub spillover_peers: Vec<String>,
    pub warm_model_hit: bool,
    pub kv_cache_hit: bool,
    pub score: u32,
}

/// Inputs for [`place_with_gres`].
#[derive(Clone, Copy, Debug)]
pub struct GresPlacementInput<'a> {
    pub inventory: &'a HerdrInventory,
    pub occupancy: &'a Occupancy,
    pub kind_preferences: &'a [AgentKind],
    pub requirement: &'a WorkloadGresRequirement,
    pub now_ms: u64,
    pub policy: &'a PressurePolicy,
    /// Optional fleet-wide pressure map used when resolving RDMA/TB spillover peers
    /// even if `occupancy` was narrowed to a repository checkout subset.
    pub fleet_pressure: Option<&'a BTreeMap<String, HostPressure>>,
}

/// Active workload lease bound to a specific accelerator device and hot-plug epoch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveAcceleratorLease {
    pub lease_id: String,
    pub host_id: String,
    pub device_id: String,
    pub kind: AcceleratorKind,
    pub generation_epoch: u64,
    pub requirement: WorkloadGresRequirement,
}

/// Reason why an active accelerator lease must be gracefully evicted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotplugEvictionReason {
    DeviceDetaching,
    DeviceDetached,
    DeviceFaulted,
    KindChanged,
    EpochChanged,
    DeviceMissingFromOffer,
}

/// Deterministic state transition produced by [`reconcile_hotplug_offers`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "transition", rename_all = "snake_case")]
pub enum HotplugTransition {
    Admitted {
        host_id: String,
        device_id: String,
        kind: AcceleratorKind,
        generation_epoch: u64,
        vram_total_mib: u64,
    },
    EpochAdvanced {
        host_id: String,
        device_id: String,
        kind: AcceleratorKind,
        previous_epoch: u64,
        new_epoch: u64,
    },
    EvictLease {
        lease_id: String,
        from_host: String,
        device_id: String,
        reason: HotplugEvictionReason,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replacement: Option<GresPlacementDecision>,
    },
}

/// Inputs for [`reconcile_hotplug_offers`].
#[derive(Clone, Copy, Debug)]
pub struct HotplugReconcileInput<'a> {
    pub previous_offers: &'a BTreeMap<String, ComputeOfferV1>,
    pub current_offers: &'a BTreeMap<String, ComputeOfferV1>,
    pub active_leases: &'a [ActiveAcceleratorLease],
    pub inventory: &'a HerdrInventory,
    pub occupancy: &'a Occupancy,
    pub kind_preferences: &'a [AgentKind],
    pub now_ms: u64,
    pub policy: &'a PressurePolicy,
}

/// Aggregated live accelerator capacity across a set of fleet offers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetGresSummary {
    /// Total live attached compute GPUs/accelerators across the fleet (replaces hardcoded 0).
    pub fleet_max_gpus: u32,
    /// Total live attached accelerators of all kinds (including media encoders).
    pub attached_accelerators: u32,
    /// Total VRAM (MiB) across attached accelerators.
    pub total_vram_mib: u64,
    /// Used VRAM (MiB) across attached accelerators.
    pub used_vram_mib: u64,
    /// Available VRAM headroom (MiB) across attached accelerators.
    pub headroom_vram_mib: u64,
    /// Attached accelerator counts broken down by [`AcceleratorKind`].
    pub by_kind: BTreeMap<AcceleratorKind, u32>,
    /// Count of non-attached (detaching/detached/faulted) hot-plug accelerators observed.
    pub hotplug_detached: u32,
    /// Count of healthy Thunderbolt/RDMA spillover peer links observed across offers.
    pub rdma_tb_links: u32,
}

/// Summarize live accelerator capacity across valid `molten.compute.offer.v1` offers.
///
/// Invalid offers are ignored fail-closed.
#[must_use]
pub fn summarize_fleet_gres<'a>(
    offers: impl IntoIterator<Item = &'a ComputeOfferV1>,
) -> FleetGresSummary {
    let mut summary = FleetGresSummary::default();
    for offer in offers {
        if offer.validate().is_err() {
            continue;
        }
        for accel in &offer.accelerators {
            if accel.is_schedulable() {
                summary.attached_accelerators = summary.attached_accelerators.saturating_add(1);
                if accel.kind.is_compute_accelerator() {
                    summary.fleet_max_gpus = summary.fleet_max_gpus.saturating_add(1);
                }
                summary.total_vram_mib =
                    summary.total_vram_mib.saturating_add(accel.vram_total_mib);
                summary.used_vram_mib = summary.used_vram_mib.saturating_add(accel.vram_used_mib);
                summary.headroom_vram_mib = summary
                    .headroom_vram_mib
                    .saturating_add(accel.vram_headroom_mib());
                let entry = summary.by_kind.entry(accel.kind).or_insert(0);
                *entry = entry.saturating_add(1);
            } else {
                summary.hotplug_detached = summary.hotplug_detached.saturating_add(1);
            }
        }
        for link in &offer.peer_links {
            if link.is_spillover_eligible() {
                summary.rdma_tb_links = summary.rdma_tb_links.saturating_add(1);
            }
        }
    }
    summary
}

/// Choose a machine, agent slot, and accelerator GRES binding deterministically using
/// `molten.compute.offer.v1` offers, VRAM headroom, Bao CAS model-weight locality,
/// KV-cache prefix affinity, NPU/accelerator class matching, and optional RDMA/TB spillover.
#[must_use]
pub fn place_with_gres(input: &GresPlacementInput<'_>) -> Option<GresPlacementDecision> {
    if input.policy.validate().is_err() {
        return None;
    }
    let any_fresh = input
        .occupancy
        .pressure
        .values()
        .any(|reading| reading.is_fresh(input.now_ms, input.policy.stale_after_ms));
    let peer_pressure_map = input.fleet_pressure.unwrap_or(&input.occupancy.pressure);

    input
        .inventory
        .machines
        .iter()
        .filter_map(|machine| {
            score_machine_gres(machine, input, peer_pressure_map, any_fresh)
                .map(|(decision, total_agents)| (decision.score, total_agents, decision))
        })
        .min_by(|left, right| {
            (left.0, left.1, left.2.machine.as_str()).cmp(&(
                right.0,
                right.1,
                right.2.machine.as_str(),
            ))
        })
        .map(|(_, _, decision)| decision)
}

/// Reconcile previous vs current `molten.compute.offer.v1` offers to auto-admit
/// newly hot-plugged accelerators and gracefully evict/re-place active leases on
/// disconnected, detaching, faulted, kind-changed, or epoch-changed devices
/// (e.g. USB4 RTX 5080).
///
/// Enforces strict monotonicity: stale offers with regressed `revision`,
/// `topology_generation`, or per-device `generation_epoch` cannot re-admit
/// previously detached devices. Multi-lease evictions account for both slot
/// occupancy and VRAM headroom after each replacement to prevent double-booking.
#[must_use]
pub fn reconcile_hotplug_offers(input: &HotplugReconcileInput<'_>) -> Vec<HotplugTransition> {
    let mut transitions = Vec::new();
    let effective_offers =
        build_monotonic_effective_offers(input.previous_offers, input.current_offers);

    // 1. Detect hot-plug admissions and generation epoch advances on monotonic offers.
    for (host_id, current) in &effective_offers {
        let previous = input.previous_offers.get(host_id);
        for accel in &current.accelerators {
            if !accel.is_schedulable() {
                continue;
            }
            let prev_accel = previous.and_then(|offer| offer.accelerator(&accel.device_id));
            match prev_accel {
                None => {
                    transitions.push(HotplugTransition::Admitted {
                        host_id: host_id.clone(),
                        device_id: accel.device_id.clone(),
                        kind: accel.kind,
                        generation_epoch: accel.generation_epoch,
                        vram_total_mib: accel.vram_total_mib,
                    });
                }
                Some(prev) if !prev.is_schedulable() => {
                    transitions.push(HotplugTransition::Admitted {
                        host_id: host_id.clone(),
                        device_id: accel.device_id.clone(),
                        kind: accel.kind,
                        generation_epoch: accel.generation_epoch,
                        vram_total_mib: accel.vram_total_mib,
                    });
                }
                Some(prev) if accel.generation_epoch > prev.generation_epoch => {
                    transitions.push(HotplugTransition::EpochAdvanced {
                        host_id: host_id.clone(),
                        device_id: accel.device_id.clone(),
                        kind: accel.kind,
                        previous_epoch: prev.generation_epoch,
                        new_epoch: accel.generation_epoch,
                    });
                }
                Some(_) => {}
            }
        }
    }

    // 2. Build an updated occupancy view reflecting monotonic `effective_offers`.
    let mut updated_occupancy = occupancy_with_current_offers(input.occupancy, &effective_offers);

    // 3. Evict any active lease whose bound accelerator is no longer attached at its kind/epoch,
    //    committing each replacement's slot & VRAM charge into `updated_occupancy` to prevent
    //    double-booking across concurrent evictions.
    for lease in input.active_leases {
        let eviction_reason = classify_lease_eviction(lease, &effective_offers);
        if let Some(reason) = eviction_reason {
            let replacement = place_with_gres(&GresPlacementInput {
                inventory: input.inventory,
                occupancy: &updated_occupancy,
                kind_preferences: input.kind_preferences,
                requirement: &lease.requirement,
                now_ms: input.now_ms,
                policy: input.policy,
                fleet_pressure: Some(&updated_occupancy.pressure),
            });
            if let Some(decision) = &replacement {
                commit_replacement_to_occupancy(
                    &mut updated_occupancy,
                    decision,
                    &lease.requirement,
                );
            }
            transitions.push(HotplugTransition::EvictLease {
                lease_id: lease.lease_id.clone(),
                from_host: lease.host_id.clone(),
                device_id: lease.device_id.clone(),
                reason,
                replacement,
            });
        }
    }

    transitions
}

fn build_monotonic_effective_offers(
    previous_offers: &BTreeMap<String, ComputeOfferV1>,
    current_offers: &BTreeMap<String, ComputeOfferV1>,
) -> BTreeMap<String, ComputeOfferV1> {
    let mut effective = BTreeMap::new();
    for (host_id, curr) in current_offers {
        if curr.validate().is_err() {
            continue;
        }
        let Some(prev) = previous_offers
            .get(host_id)
            .filter(|prev| prev.validate().is_ok())
        else {
            effective.insert(host_id.clone(), curr.clone());
            continue;
        };
        if curr.revision < prev.revision || curr.topology_generation < prev.topology_generation {
            effective.insert(host_id.clone(), prev.clone());
            continue;
        }
        let mut merged = curr.clone();
        for accel in &mut merged.accelerators {
            if let Some(prev_accel) = prev.accelerator(&accel.device_id)
                && accel.generation_epoch < prev_accel.generation_epoch
            {
                *accel = prev_accel.clone();
            }
        }
        effective.insert(host_id.clone(), merged);
    }
    effective
}

fn occupancy_with_current_offers(
    base: &Occupancy,
    effective_offers: &BTreeMap<String, ComputeOfferV1>,
) -> Occupancy {
    let mut updated = base.clone();
    for (host_id, reading) in &mut updated.pressure {
        if let Some(offer) = effective_offers.get(host_id) {
            if offer.validate().is_ok() {
                reading.gpu_permille = offer.derived_gpu_permille();
                reading.compute_offer = Some(offer.clone());
            } else {
                reading.gpu_permille = None;
                reading.compute_offer = None;
            }
        } else {
            reading.gpu_permille = None;
            reading.compute_offer = None;
        }
    }
    updated
}

fn commit_replacement_to_occupancy(
    occupancy: &mut Occupancy,
    decision: &GresPlacementDecision,
    requirement: &WorkloadGresRequirement,
) {
    if let Some(MachineLoad::Available(counts)) = occupancy.machines.get_mut(&decision.machine) {
        let used = counts.entry(decision.kind).or_insert(0);
        *used = used.saturating_add(1);
    }
    let mut remaining_vram = requirement.min_vram_mib;
    if let Some(device_id) = &decision.accelerator_device_id
        && let Some(reading) = occupancy.pressure.get_mut(&decision.machine)
        && let Some(offer) = reading.compute_offer.as_mut()
    {
        if let Some(accel) = offer
            .accelerators
            .iter_mut()
            .find(|a| a.device_id == *device_id)
        {
            let charge = remaining_vram.min(accel.vram_headroom_mib());
            accel.vram_used_mib = accel
                .vram_used_mib
                .saturating_add(charge)
                .min(accel.vram_total_mib);
            remaining_vram = remaining_vram.saturating_sub(charge);
        }
        reading.gpu_permille = offer.derived_gpu_permille();
    }
    if remaining_vram > 0 {
        let preferred_kinds = requirement.effective_preferred_kinds();
        for peer_host in &decision.spillover_peers {
            if remaining_vram == 0 {
                break;
            }
            if let Some(reading) = occupancy.pressure.get_mut(peer_host)
                && let Some(offer) = reading.compute_offer.as_mut()
            {
                if let Some(peer_accel) = offer
                    .accelerators
                    .iter_mut()
                    .filter(|a| {
                        a.is_schedulable()
                            && (!requirement.require_preferred_kind
                                || preferred_kinds.contains(&a.kind))
                    })
                    .max_by_key(|a| a.vram_headroom_mib())
                {
                    let charge = remaining_vram.min(peer_accel.vram_headroom_mib());
                    peer_accel.vram_used_mib = peer_accel
                        .vram_used_mib
                        .saturating_add(charge)
                        .min(peer_accel.vram_total_mib);
                    remaining_vram = remaining_vram.saturating_sub(charge);
                }
                reading.gpu_permille = offer.derived_gpu_permille();
            }
        }
    }
}

fn classify_lease_eviction(
    lease: &ActiveAcceleratorLease,
    effective_offers: &BTreeMap<String, ComputeOfferV1>,
) -> Option<HotplugEvictionReason> {
    let Some(offer) = effective_offers.get(&lease.host_id) else {
        return Some(HotplugEvictionReason::DeviceMissingFromOffer);
    };
    if offer.validate().is_err() {
        return Some(HotplugEvictionReason::DeviceMissingFromOffer);
    }
    let Some(accel) = offer.accelerator(&lease.device_id) else {
        return Some(HotplugEvictionReason::DeviceMissingFromOffer);
    };
    match accel.hotplug_state {
        HotplugState::Detaching => Some(HotplugEvictionReason::DeviceDetaching),
        HotplugState::Detached => Some(HotplugEvictionReason::DeviceDetached),
        HotplugState::Faulted => Some(HotplugEvictionReason::DeviceFaulted),
        HotplugState::Attached if accel.kind != lease.kind => {
            Some(HotplugEvictionReason::KindChanged)
        }
        HotplugState::Attached if accel.generation_epoch != lease.generation_epoch => {
            Some(HotplugEvictionReason::EpochChanged)
        }
        HotplugState::Attached => None,
    }
}

fn first_free_slot(
    machine: &HerdrMachine,
    counts: &BTreeMap<AgentKind, u32>,
    kind_preferences: &[AgentKind],
) -> Option<(AgentKind, u32)> {
    let used = |kind: AgentKind| counts.get(&kind).copied().unwrap_or(0);
    kind_preferences
        .iter()
        .map(|kind| (*kind, used(*kind)))
        .find(|(kind, used)| *used < machine.slots(*kind))
}

fn total_agent_count(counts: &BTreeMap<AgentKind, u32>) -> u32 {
    counts
        .values()
        .fold(0_u32, |sum, count| sum.saturating_add(*count))
}

fn score_machine_gres(
    machine: &HerdrMachine,
    input: &GresPlacementInput<'_>,
    peer_pressure_map: &BTreeMap<String, HostPressure>,
    any_fresh: bool,
) -> Option<(GresPlacementDecision, u32)> {
    let Some(MachineLoad::Available(counts)) = input.occupancy.machines.get(&machine.label) else {
        return None;
    };
    let (kind, slot) = first_free_slot(machine, counts, input.kind_preferences)?;

    let reading = input.occupancy.pressure.get(&machine.label);
    let pressure_score = match reading {
        Some(sample) => {
            if sample.validate().is_err() {
                return None;
            }
            if sample.is_fresh(input.now_ms, input.policy.stale_after_ms) {
                if sample.exceeds_ceiling(input.policy) {
                    return None;
                }
                sample.composite_score_permille()
            } else if input.policy.require_fresh_pressure {
                return None;
            } else if any_fresh {
                UNOBSERVED_PRESSURE_FALLBACK_PERMILLE
            } else {
                0
            }
        }
        None => {
            if input.policy.require_fresh_pressure {
                return None;
            }
            if any_fresh {
                UNOBSERVED_PRESSURE_FALLBACK_PERMILLE
            } else {
                0
            }
        }
    };

    let total_agents = total_agent_count(counts);
    let total_slots = machine
        .agents
        .iter()
        .map(|entry| entry.slots)
        .fold(0_u32, u32::saturating_add)
        .max(1);
    let slot_permille = total_agents.saturating_mul(u32::from(MAX_PRESSURE_PERMILLE)) / total_slots;
    let host_base_score = SCORE_BASELINE
        .saturating_add(slot_permille)
        .saturating_add(pressure_score);

    if !input.requirement.requires_accelerator() {
        return Some((
            GresPlacementDecision {
                machine: machine.label.clone(),
                kind,
                slot,
                accelerator_device_id: None,
                accelerator_kind: None,
                accelerator_epoch: None,
                spillover_peers: Vec::new(),
                warm_model_hit: false,
                kv_cache_hit: false,
                score: host_base_score,
            },
            total_agents,
        ));
    }

    let offer = reading.and_then(|sample| sample.compute_offer.as_ref())?;
    if offer.validate().is_err() {
        return None;
    }

    let warm_model_hit = input
        .requirement
        .model_weight_digest
        .as_deref()
        .is_some_and(|digest| offer.has_warm_model(digest));
    let kv_cache_hit = input
        .requirement
        .kv_cache_prefix
        .as_deref()
        .is_some_and(|prefix| offer.has_kv_cache_prefix(prefix));

    let preferred_kinds = input.requirement.effective_preferred_kinds();
    let best_accel = offer
        .accelerators
        .iter()
        .filter(|accel| {
            accel.is_schedulable()
                && accel.effective_pressure_permille() <= input.policy.max_gpu_permille
                && (!input.requirement.require_preferred_kind
                    || preferred_kinds.contains(&accel.kind))
        })
        .filter_map(|accel| {
            let (spillover_peers, spillover_penalty) = evaluate_vram_fit(
                offer,
                accel,
                input.requirement,
                peer_pressure_map,
                input.now_ms,
                input.policy,
            )?;
            let accel_score = compute_accelerator_score(
                host_base_score,
                accel,
                preferred_kinds,
                input.requirement.prefer_unified_memory,
                warm_model_hit,
                kv_cache_hit,
                spillover_penalty,
            );
            Some((
                accel_score,
                std::cmp::Reverse(accel.vram_headroom_mib()),
                accel.device_id.as_str(),
                accel,
                spillover_peers,
            ))
        })
        .min_by(|left, right| (left.0, left.1, left.2).cmp(&(right.0, right.1, right.2)))?;

    let (score, _, _, accel, spillover_peers) = best_accel;
    Some((
        GresPlacementDecision {
            machine: machine.label.clone(),
            kind,
            slot,
            accelerator_device_id: Some(accel.device_id.clone()),
            accelerator_kind: Some(accel.kind),
            accelerator_epoch: Some(accel.generation_epoch),
            spillover_peers,
            warm_model_hit,
            kv_cache_hit,
            score,
        },
        total_agents,
    ))
}

fn compute_accelerator_score(
    host_base_score: u32,
    accel: &AcceleratorGresDescriptor,
    preferred_kinds: &[AcceleratorKind],
    prefer_unified_memory: bool,
    warm_model_hit: bool,
    kv_cache_hit: bool,
    spillover_penalty: u32,
) -> u32 {
    let kind_bonus = preferred_kinds
        .iter()
        .position(|&candidate| candidate == accel.kind)
        .map_or(0_u32, |rank| {
            let rank_u32 = u32::try_from(rank).unwrap_or(u32::MAX);
            KIND_PRIMARY_BONUS.saturating_sub(rank_u32.saturating_mul(KIND_RANK_STEP))
        });
    let headroom_gib = u32::try_from(accel.vram_headroom_mib() / 1_024).unwrap_or(u32::MAX);
    let headroom_bonus = headroom_gib.min(MAX_HEADROOM_BONUS);
    let unified_bonus = if prefer_unified_memory && accel.unified_memory_pool {
        UNIFIED_MEMORY_BONUS
    } else {
        0
    };
    let warm_bonus = if warm_model_hit {
        WARM_MODEL_LOCALITY_BONUS
    } else {
        0
    };
    let kv_bonus = if kv_cache_hit {
        KV_CACHE_AFFINITY_BONUS
    } else {
        0
    };
    let accel_pressure_penalty = u32::from(accel.effective_pressure_permille()) / 2;

    host_base_score
        .saturating_add(accel_pressure_penalty)
        .saturating_add(spillover_penalty)
        .saturating_sub(kind_bonus)
        .saturating_sub(headroom_bonus)
        .saturating_sub(unified_bonus)
        .saturating_sub(warm_bonus)
        .saturating_sub(kv_bonus)
}

fn evaluate_vram_fit(
    primary_offer: &ComputeOfferV1,
    primary_accel: &AcceleratorGresDescriptor,
    requirement: &WorkloadGresRequirement,
    peer_pressure_map: &BTreeMap<String, HostPressure>,
    now_ms: u64,
    policy: &PressurePolicy,
) -> Option<(Vec<String>, u32)> {
    let primary_headroom = primary_accel.vram_headroom_mib();
    if primary_headroom >= requirement.min_vram_mib {
        return Some((Vec::new(), 0));
    }
    if !requirement.allow_multi_node_spillover || primary_headroom == 0 {
        return None;
    }

    let preferred_kinds = requirement.effective_preferred_kinds();
    let mut candidate_links: Vec<&InterconnectLink> = primary_offer
        .peer_links
        .iter()
        .filter(|link| link.is_spillover_eligible())
        .collect();
    candidate_links.sort_by(|left, right| {
        right
            .bandwidth_gbps
            .cmp(&left.bandwidth_gbps)
            .then_with(|| right.mtu_bytes.cmp(&left.mtu_bytes))
            .then_with(|| left.peer_host.cmp(&right.peer_host))
    });

    let mut combined_headroom = primary_headroom;
    let mut selected_peers = Vec::new();
    let mut link_penalty = 0_u32;

    for link in candidate_links {
        if selected_peers.len() >= MAX_SPILLOVER_PEERS {
            break;
        }
        if selected_peers.iter().any(|peer| peer == &link.peer_host) {
            continue;
        }
        let Some(peer_pressure) = peer_pressure_map.get(&link.peer_host) else {
            continue;
        };
        if peer_pressure.validate().is_err() {
            continue;
        }
        let peer_fresh = peer_pressure.is_fresh(now_ms, policy.stale_after_ms);
        if policy.require_fresh_pressure && !peer_fresh {
            continue;
        }
        if peer_fresh && peer_pressure.exceeds_ceiling(policy) {
            continue;
        }
        let Some(peer_offer) = peer_pressure.compute_offer.as_ref() else {
            continue;
        };
        if peer_offer.validate().is_err() {
            continue;
        }
        let peer_headroom = peer_offer
            .accelerators
            .iter()
            .filter(|accel| {
                accel.is_schedulable()
                    && accel.effective_pressure_permille() <= policy.max_gpu_permille
                    && (!requirement.require_preferred_kind
                        || preferred_kinds.contains(&accel.kind))
            })
            .map(AcceleratorGresDescriptor::vram_headroom_mib)
            .max()
            .unwrap_or(0);
        if peer_headroom == 0 {
            continue;
        }
        combined_headroom = combined_headroom.saturating_add(peer_headroom);
        selected_peers.push(link.peer_host.clone());
        let bw_penalty = 200_u32.saturating_sub(link.bandwidth_gbps.min(200));
        link_penalty = link_penalty.saturating_add(bw_penalty);
        if combined_headroom >= requirement.min_vram_mib {
            let peer_count = u32::try_from(selected_peers.len()).unwrap_or(u32::MAX);
            let total_penalty = SPILLOVER_BASE_PENALTY
                .saturating_add(peer_count.saturating_mul(SPILLOVER_PER_PEER_PENALTY))
                .saturating_add(link_penalty);
            return Some((selected_peers, total_penalty));
        }
    }

    None
}

#[cfg(test)]
#[path = "gres_tests.rs"]
mod tests;
