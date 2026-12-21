//! Strongly-typed `molten.compute.offer.v1` accelerator GRES parser, validator,
//! Inventory v2 projection, and fleet capacity summarizer.

use std::collections::{BTreeMap, BTreeSet};

use kiln_ci_core::inventory::{
    ComputeDevice, FactMeta, FactRef, Health, InventoryFragment, InventoryKind, MAX_EXACT_NUMBER,
    MAX_INVENTORY_ITEMS, MAX_PUBLIC_TEXT, MAX_REQUIREMENTS, ResourcePool, SourceObservation,
    public_token,
};
use serde::{Deserialize, Serialize};

use super::{MAX_COMPUTE_OBSERVATION_BYTES, OFFER_SCHEMA};

/// Maximum accelerators accepted in one `molten.compute.offer.v1` host offer.
pub const MAX_ACCELERATORS_PER_HOST: usize = 32;
/// Maximum warm Bao CAS model-weight digests accepted per offer.
pub const MAX_WARM_MODEL_DIGESTS: usize = 128;
/// Maximum KV-cache prefix affinity keys accepted per offer.
pub const MAX_KV_CACHE_PREFIXES: usize = 128;
/// Maximum peer interconnect links accepted per offer.
pub const MAX_PEER_LINKS: usize = 32;
/// Maximum byte length for GRES identifiers and tokens.
pub const MAX_GRES_TOKEN_BYTES: usize = 128;
/// Maximum utilization permille (`100.0%`).
pub const MAX_UTIL_PERMILLE: u16 = 1_000;
/// Minimum peer link bandwidth (Gbps) for RDMA/TB model spillover.
pub const MIN_SPILLOVER_BANDWIDTH_GBPS: u32 = 20;
/// Minimum peer link MTU (bytes) for RDMA/TB model spillover.
pub const MIN_SPILLOVER_MTU_BYTES: u32 = 1_500;

const REFERENCE_PREFIX: &str = "blake3:";

/// Strongly-typed accelerator hardware classes in `molten.compute.offer.v1`.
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
    /// All supported accelerator kinds.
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

    /// Human-readable display label for fleet telemetry surfaces.
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::AmdRocmGpu => "AMD ROCm GPU",
            Self::NvidiaCudaGpu => "NVIDIA CUDA GPU",
            Self::TenstorrentBlackhole => "Tenstorrent Blackhole",
            Self::AmdXdnaNpu => "AMD XDNA NPU",
            Self::AppleG14dGpu => "Apple G14D GPU",
            Self::AppleAmx => "Apple AMX",
            Self::NvidiaGb10 => "NVIDIA GB10",
            Self::AvdMediaEncoder => "AVD Media Encoder",
        }
    }

    /// Whether this accelerator counts toward compute GPU/AI-accelerator fleet totals.
    #[must_use]
    pub const fn is_compute_accelerator(self) -> bool {
        !matches!(self, Self::AvdMediaEncoder)
    }
}

/// Classify an [`AcceleratorKind`] from legacy producer `CompatibilityDto` backend/architecture hints.
#[must_use]
pub fn classify_accelerator_kind(
    backend: Option<&str>,
    architecture: Option<&str>,
    topology: Option<&str>,
) -> Option<AcceleratorKind> {
    let joined = [backend, architecture, topology]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    if joined.is_empty() {
        return None;
    }
    if joined.contains("blackhole") || joined.contains("p150a") || joined.contains("tenstorrent") {
        Some(AcceleratorKind::TenstorrentBlackhole)
    } else if joined.contains("gb10") {
        Some(AcceleratorKind::NvidiaGb10)
    } else if joined.contains("xdna") || joined.contains("npu") {
        Some(AcceleratorKind::AmdXdnaNpu)
    } else if joined.contains("g14d") || joined.contains("apple-gpu") || joined.contains("metal") {
        Some(AcceleratorKind::AppleG14dGpu)
    } else if joined.contains("amx") {
        Some(AcceleratorKind::AppleAmx)
    } else if joined.contains("avd") || joined.contains("media-enc") {
        Some(AcceleratorKind::AvdMediaEncoder)
    } else if joined.contains("rocm") || joined.contains("hip") || joined.contains("gfx1151") {
        Some(AcceleratorKind::AmdRocmGpu)
    } else if joined.contains("cuda") || joined.contains("nvidia") {
        Some(AcceleratorKind::NvidiaCudaGpu)
    } else {
        None
    }
}

/// Hot-plug lifecycle state of one accelerator device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotplugState {
    Attached,
    Detaching,
    Detached,
    Faulted,
}

impl HotplugState {
    /// Canonical snake_case wire label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Attached => "attached",
            Self::Detaching => "detaching",
            Self::Detached => "detached",
            Self::Faulted => "faulted",
        }
    }

    /// Only `Attached` accelerators are schedulable.
    #[must_use]
    pub const fn is_schedulable(self) -> bool {
        matches!(self, Self::Attached)
    }
}

/// Peer interconnect transport for multi-node model spillover.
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
    /// Whether this link transport supports low-latency multi-node spillover.
    #[must_use]
    pub const fn supports_model_spillover(self) -> bool {
        matches!(
            self,
            Self::Thunderbolt | Self::Rdma | Self::RoceV2 | Self::InfiniBand
        )
    }
}

/// Directed peer interconnect link in `molten.compute.offer.v1`.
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
    /// Returns a diagnostic code when link bounds fail validation.
    pub fn validate(&self) -> Result<(), &'static str> {
        if !kiln_types::bounded_text(&self.peer_host, MAX_GRES_TOKEN_BYTES) {
            return Err("compute_offer_peer_host_invalid");
        }
        if self.mtu_bytes < 576 || self.mtu_bytes > 65_535 {
            return Err("compute_offer_mtu_invalid");
        }
        if self.bandwidth_gbps == 0 || self.bandwidth_gbps > 10_000 {
            return Err("compute_offer_bandwidth_invalid");
        }
        Ok(())
    }

    /// Whether this link qualifies for high-speed RDMA/Thunderbolt model spillover.
    #[must_use]
    pub const fn is_spillover_eligible(&self) -> bool {
        self.healthy
            && self.transport.supports_model_spillover()
            && self.bandwidth_gbps >= MIN_SPILLOVER_BANDWIDTH_GBPS
            && self.mtu_bytes >= MIN_SPILLOVER_MTU_BYTES
    }
}

/// One accelerator descriptor in `molten.compute.offer.v1`.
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
    /// Validate descriptor bounds fail-closed.
    ///
    /// # Errors
    /// Returns a diagnostic code when any field violates invariants.
    pub fn validate(&self) -> Result<(), &'static str> {
        if !kiln_types::bounded_text(&self.device_id, MAX_GRES_TOKEN_BYTES) {
            return Err("compute_offer_device_id_invalid");
        }
        if self
            .label
            .as_deref()
            .is_some_and(|l| !kiln_types::bounded_text(l, MAX_GRES_TOKEN_BYTES))
        {
            return Err("compute_offer_device_label_invalid");
        }
        if self.vram_total_mib > MAX_EXACT_NUMBER || self.vram_used_mib > MAX_EXACT_NUMBER {
            return Err("compute_offer_vram_bounds_invalid");
        }
        if self.vram_used_mib > self.vram_total_mib {
            return Err("compute_offer_vram_bounds_invalid");
        }
        if self.compute_util_permille > MAX_UTIL_PERMILLE {
            return Err("compute_offer_util_out_of_range");
        }
        if self.generation_epoch == 0 {
            return Err("compute_offer_epoch_zero");
        }
        Ok(())
    }

    /// Whether this accelerator is currently attached and schedulable.
    #[must_use]
    pub const fn is_schedulable(&self) -> bool {
        self.hotplug_state.is_schedulable()
    }

    /// Available VRAM headroom in MiB (`0` when not attached).
    #[must_use]
    pub const fn vram_headroom_mib(&self) -> u64 {
        if self.is_schedulable() {
            self.vram_total_mib.saturating_sub(self.vram_used_mib)
        } else {
            0
        }
    }

    /// Memory utilization permille (`0..=1000`), computed in `u128` to avoid
    /// intermediate multiplication saturation on large VRAM totals.
    #[must_use]
    pub fn vram_pressure_permille(&self) -> u16 {
        if self.vram_total_mib == 0 {
            return 0;
        }
        let scaled = (u128::from(self.vram_used_mib) * u128::from(MAX_UTIL_PERMILLE))
            / u128::from(self.vram_total_mib);
        u16::try_from(scaled.min(u128::from(MAX_UTIL_PERMILLE))).unwrap_or(MAX_UTIL_PERMILLE)
    }

    /// Effective accelerator utilization permille (`0..=1000`).
    #[must_use]
    pub fn effective_pressure_permille(&self) -> u16 {
        self.compute_util_permille
            .max(self.vram_pressure_permille())
    }
}

/// Host-level `molten.compute.offer.v1` accelerator GRES document.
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
    /// Validate this offer fail-closed.
    ///
    /// # Errors
    /// Returns a diagnostic code when any field violates schema or safety bounds.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.schema != OFFER_SCHEMA {
            return Err("compute_offer_schema_unsupported");
        }
        if !kiln_types::bounded_text(&self.host_id, MAX_GRES_TOKEN_BYTES) {
            return Err("compute_offer_host_invalid");
        }
        if self.revision == 0 || self.topology_generation == 0 {
            return Err("compute_offer_zero_generation");
        }
        if self.accelerators.len() > MAX_ACCELERATORS_PER_HOST
            || self.warm_model_digests.len() > MAX_WARM_MODEL_DIGESTS
            || self.kv_cache_prefixes.len() > MAX_KV_CACHE_PREFIXES
            || self.peer_links.len() > MAX_PEER_LINKS
        {
            return Err("compute_offer_list_bound");
        }
        let mut seen = BTreeSet::new();
        for accel in &self.accelerators {
            accel.validate()?;
            if !seen.insert(accel.device_id.as_str()) {
                return Err("compute_offer_duplicate_device");
            }
        }
        for digest in &self.warm_model_digests {
            let stripped = digest.strip_prefix(REFERENCE_PREFIX).unwrap_or(digest);
            if !kiln_types::is_valid_lowercase_blake3_hex(stripped) {
                return Err("compute_offer_digest_invalid");
            }
        }
        for prefix in &self.kv_cache_prefixes {
            if !kiln_types::bounded_text(prefix, MAX_GRES_TOKEN_BYTES) {
                return Err("compute_offer_kv_prefix_invalid");
            }
        }
        for link in &self.peer_links {
            link.validate()?;
            if link.peer_host == self.host_id {
                return Err("compute_offer_self_link");
            }
        }
        Ok(())
    }

    /// Derive backward-compatible scalar `gpu_permille` (`0..=1000`) from attached compute devices.
    #[must_use]
    pub fn derived_gpu_permille(&self) -> Option<u16> {
        self.accelerators
            .iter()
            .filter(|a| a.is_schedulable() && a.kind.is_compute_accelerator())
            .map(AcceleratorGresDescriptor::effective_pressure_permille)
            .max()
    }
}

/// Fleet-wide summary computed purely from live `molten.compute.offer.v1` offers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetAcceleratorSummary {
    pub fleet_max_gpus: u32,
    pub attached_accelerators: u32,
    pub total_vram_mib: u64,
    pub used_vram_mib: u64,
    pub headroom_vram_mib: u64,
    pub by_kind: BTreeMap<AcceleratorKind, u32>,
    pub hotplug_detached: u32,
    pub rdma_tb_links: u32,
}

/// Parse and validate one `molten.compute.offer.v1` JSON document from bytes.
///
/// # Errors
/// Returns a diagnostic code when byte bounds, JSON syntax, or validation fail.
pub fn parse_compute_offer_v1(bytes: &[u8]) -> Result<ComputeOfferV1, &'static str> {
    if bytes.len() > MAX_COMPUTE_OBSERVATION_BYTES {
        return Err("compute_observation_byte_bound");
    }
    let offer: ComputeOfferV1 =
        serde_json::from_slice(bytes).map_err(|_| "compute_offer_malformed")?;
    offer.validate()?;
    Ok(offer)
}

/// Parse and validate one `molten.compute.offer.v1` offer from an already-parsed JSON value.
///
/// # Errors
/// Returns a diagnostic code when deserialization or structural validation fails.
pub fn parse_compute_offer_v1_value(
    value: &serde_json::Value,
) -> Result<ComputeOfferV1, &'static str> {
    let offer: ComputeOfferV1 =
        serde_json::from_value(value.clone()).map_err(|_| "compute_offer_malformed")?;
    offer.validate()?;
    Ok(offer)
}

/// Summarize live fleet accelerator totals across valid `molten.compute.offer.v1` offers.
#[must_use]
pub fn summarize_fleet_accelerators<'a>(
    offers: impl IntoIterator<Item = &'a ComputeOfferV1>,
) -> FleetAcceleratorSummary {
    let mut summary = FleetAcceleratorSummary::default();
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

/// Map validated `molten.compute.offer.v1` offers into Inventory v2 `ComputeDevice` and
/// `ResourcePool` facts with live VRAM capacity, allocatable headroom, and hot-plug health,
/// enforcing every [`kiln_ci_core::inventory::admit_snapshot`] structural invariant.
///
/// # Errors
/// Returns a diagnostic code when the offer batch exceeds inventory limits, contains
/// duplicate hosts, violates public-token/exact-number bounds, or fails validation.
pub fn map_compute_offers_to_inventory(
    source: &SourceObservation,
    offers: &[ComputeOfferV1],
) -> Result<InventoryFragment, &'static str> {
    if offers.len() > MAX_INVENTORY_ITEMS {
        return Err("compute_document_bound");
    }
    let mut fragment = InventoryFragment::new(InventoryKind::Compute, source.clone());
    let mut seen_hosts = BTreeSet::new();

    for offer in offers {
        offer.validate()?;
        if !public_token(&offer.host_id) {
            return Err("compute_identifier_not_public");
        }
        if !seen_hosts.insert(offer.host_id.as_str()) {
            return Err("compute_offer_duplicate_host");
        }
        let qualification: Vec<String> = offer
            .warm_model_digests
            .iter()
            .filter(|digest| public_token(digest))
            .take(MAX_REQUIREMENTS)
            .cloned()
            .collect();

        for accel in &offer.accelerators {
            if !public_token(&accel.device_id) {
                return Err("compute_identifier_not_public");
            }
            if fragment
                .compute
                .len()
                .saturating_add(fragment.pools.len())
                .saturating_add(2)
                > MAX_INVENTORY_ITEMS
            {
                return Err("compute_document_bound");
            }
            let fact_id = format!("{}:{}", offer.host_id, accel.device_id);
            let pool_id = format!("{}:{}:vram", offer.host_id, accel.device_id);
            if fact_id.len() > MAX_PUBLIC_TEXT
                || !public_token(&fact_id)
                || pool_id.len() > MAX_PUBLIC_TEXT
                || !public_token(&pool_id)
            {
                return Err("compute_identifier_not_public");
            }
            let health = match accel.hotplug_state {
                HotplugState::Attached => Health::Healthy,
                HotplugState::Detaching | HotplugState::Detached | HotplugState::Faulted => {
                    Health::Unavailable
                }
            };
            let pool_unit = if accel.unified_memory_pool {
                "unified-memory-mib"
            } else {
                "dedicated-memory-mib"
            };

            fragment.compute.push(ComputeDevice {
                meta: FactMeta {
                    reference: FactRef {
                        source: source.source.clone(),
                        id: fact_id,
                    },
                    observed_at_ms: source.observed_at_ms,
                    valid_until_ms: source.valid_until_ms,
                    unknown_fields: Vec::new(),
                },
                host: offer.host_id.clone(),
                device: Some(accel.device_id.clone()),
                pool: Some(pool_id.clone()),
                kind: accel.kind.as_str().to_owned(),
                health,
                sandbox: Vec::new(),
                backends: vec![accel.kind.as_str().to_owned()],
                accounting_pools: vec![FactRef {
                    source: source.source.clone(),
                    id: pool_id.clone(),
                }],
                qualification: qualification.clone(),
                shared_serving: Vec::new(),
            });

            fragment.pools.push(ResourcePool {
                meta: FactMeta {
                    reference: FactRef {
                        source: source.source.clone(),
                        id: pool_id,
                    },
                    observed_at_ms: source.observed_at_ms,
                    valid_until_ms: source.valid_until_ms,
                    unknown_fields: Vec::new(),
                },
                unit: pool_unit.to_owned(),
                capacity: Some(accel.vram_total_mib),
                allocatable: Some(accel.vram_headroom_mib()),
                reserved: Some(accel.vram_used_mib),
                allocations: Vec::new(),
                accounting_complete: accel.is_schedulable(),
            });
        }
    }

    Ok(fragment)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_source() -> SourceObservation {
        SourceObservation::complete_generation_one(
            "molten-gres",
            "aspen",
            "tenant-pilot",
            1_795_200_620_000,
            1_795_200_680_000,
        )
    }

    #[test]
    fn parses_validates_and_projects_compute_offer_v1_to_inventory() -> Result<(), String> {
        let raw = serde_json::json!({
            "schema": "molten.compute.offer.v1",
            "host_id": "britton-desktop",
            "revision": 3,
            "topology_generation": 2,
            "observed_at_ms": 1_796_600_000_000_u64,
            "accelerators": [
                {
                    "device_id": "tt-p150a-0",
                    "kind": "tenstorrent_blackhole",
                    "label": "Tenstorrent Blackhole P150a #0",
                    "vram_total_mib": 32768,
                    "vram_used_mib": 8192,
                    "compute_util_permille": 400,
                    "unified_memory_pool": false,
                    "hotplug_state": "attached",
                    "generation_epoch": 1
                },
                {
                    "device_id": "tt-p150a-1",
                    "kind": "tenstorrent_blackhole",
                    "label": "Tenstorrent Blackhole P150a #1",
                    "vram_total_mib": 32768,
                    "vram_used_mib": 0,
                    "compute_util_permille": 100,
                    "unified_memory_pool": false,
                    "hotplug_state": "attached",
                    "generation_epoch": 1
                }
            ],
            "warm_model_digests": [format!("blake3:{}", "a".repeat(64))],
            "kv_cache_prefixes": ["kiln:sys-prompt-v1"],
            "peer_links": [
                {
                    "peer_host": "aspen3",
                    "transport": "rdma",
                    "mtu_bytes": 9000,
                    "bandwidth_gbps": 100,
                    "healthy": true
                }
            ]
        });
        let bytes = serde_json::to_vec(&raw).map_err(|e| e.to_string())?;
        let offer = parse_compute_offer_v1(&bytes).map_err(str::to_owned)?;
        assert_eq!(offer.derived_gpu_permille(), Some(400));

        let summary = summarize_fleet_accelerators([&offer]);
        assert_eq!(summary.fleet_max_gpus, 2);
        assert_eq!(summary.total_vram_mib, 65_536);
        assert_eq!(summary.headroom_vram_mib, 57_344);
        assert_eq!(summary.rdma_tb_links, 1);

        let fragment =
            map_compute_offers_to_inventory(&sample_source(), &[offer]).map_err(str::to_owned)?;
        assert_eq!(fragment.compute.len(), 2);
        assert_eq!(fragment.pools.len(), 2);
        let first_pool = fragment
            .pools
            .first()
            .ok_or_else(|| "missing first pool".to_owned())?;
        assert_eq!(first_pool.capacity, Some(32_768));
        assert_eq!(first_pool.allocatable, Some(24_576));
        assert_eq!(first_pool.reserved, Some(8_192));
        assert!(first_pool.accounting_complete);

        assert_eq!(
            classify_accelerator_kind(Some("rocm"), Some("gfx1151"), None),
            Some(AcceleratorKind::AmdRocmGpu)
        );
        assert_eq!(
            classify_accelerator_kind(Some("tenstorrent"), Some("blackhole-p150a"), None),
            Some(AcceleratorKind::TenstorrentBlackhole)
        );
        assert_eq!(
            classify_accelerator_kind(Some("xdna2"), None, None),
            Some(AcceleratorKind::AmdXdnaNpu)
        );
        assert_eq!(
            classify_accelerator_kind(Some("cuda"), Some("gb10"), None),
            Some(AcceleratorKind::NvidiaGb10)
        );
        Ok(())
    }

    #[test]
    fn rejects_invalid_compute_offer_v1_fail_closed() {
        assert!(parse_compute_offer_v1(b"not json").is_err());
        let bad_unknown = br#"{"schema":"molten.compute.offer.v1","host_id":"a","revision":1,"topology_generation":1,"observed_at_ms":1,"extra":true}"#;
        assert!(parse_compute_offer_v1(bad_unknown).is_err());
        let bad_vram = serde_json::json!({
            "schema": "molten.compute.offer.v1",
            "host_id": "aspen2",
            "revision": 1,
            "topology_generation": 1,
            "observed_at_ms": 1,
            "accelerators": [{
                "device_id": "rocm0",
                "kind": "amd_rocm_gpu",
                "vram_total_mib": 1000,
                "vram_used_mib": 2000,
                "compute_util_permille": 100,
                "hotplug_state": "attached",
                "generation_epoch": 1
            }]
        });
        assert!(parse_compute_offer_v1_value(&bad_vram).is_err());
    }

    #[test]
    fn b2_and_b5_inventory_projection_passes_admit_snapshot_and_enforces_bounds()
    -> Result<(), String> {
        use kiln_ci_core::inventory::{
            INVENTORY_PROFILE, InventoryProfile, SourcePolicy, admit_snapshot, compose_snapshot,
        };

        // B2: u128 arithmetic avoids u64 multiplication saturation; MAX_EXACT_NUMBER enforced.
        let huge = AcceleratorGresDescriptor {
            device_id: "rocm0".to_owned(),
            kind: AcceleratorKind::AmdRocmGpu,
            label: None,
            vram_total_mib: u64::MAX,
            vram_used_mib: u64::MAX,
            compute_util_permille: 0,
            unified_memory_pool: false,
            hotplug_state: HotplugState::Attached,
            generation_epoch: 1,
        };
        assert_eq!(huge.vram_pressure_permille(), MAX_UTIL_PERMILLE);
        assert!(huge.validate().is_err());

        // B5: >64 warm digests are capped at MAX_REQUIREMENTS and emitted fragment passes admit_snapshot.
        let warm_digests: BTreeSet<String> = (0..70_u32)
            .map(|idx| format!("blake3:{idx:064x}"))
            .collect();
        let make_offer = |host: &str| ComputeOfferV1 {
            schema: OFFER_SCHEMA.to_owned(),
            host_id: host.to_owned(),
            revision: 1,
            topology_generation: 1,
            observed_at_ms: 1_795_200_620_000,
            accelerators: vec![
                AcceleratorGresDescriptor {
                    device_id: "rocm0".to_owned(),
                    kind: AcceleratorKind::AmdRocmGpu,
                    label: Some("Radeon 8060S".to_owned()),
                    vram_total_mib: 98_304,
                    vram_used_mib: 8_192,
                    compute_util_permille: 200,
                    unified_memory_pool: true,
                    hotplug_state: HotplugState::Attached,
                    generation_epoch: 1,
                },
                AcceleratorGresDescriptor {
                    device_id: "egpu0".to_owned(),
                    kind: AcceleratorKind::NvidiaCudaGpu,
                    label: Some("RTX 5080".to_owned()),
                    vram_total_mib: 16_384,
                    vram_used_mib: 0,
                    compute_util_permille: 0,
                    unified_memory_pool: false,
                    hotplug_state: HotplugState::Detached,
                    generation_epoch: 2,
                },
            ],
            warm_model_digests: warm_digests.clone(),
            kv_cache_prefixes: BTreeSet::from(["kiln:v1".to_owned()]),
            peer_links: Vec::new(),
        };

        let source = sample_source();
        let offer_a = make_offer("aspen1");
        let offer_b = make_offer("aspen3");
        let fragment = map_compute_offers_to_inventory(&source, &[offer_a.clone(), offer_b])
            .map_err(str::to_owned)?;
        assert_eq!(fragment.compute.len(), 4);
        assert_eq!(fragment.pools.len(), 4);
        for dev in &fragment.compute {
            assert_eq!(dev.qualification.len(), MAX_REQUIREMENTS);
        }

        let snapshot = compose_snapshot("kiln-pilot", false, vec![fragment])
            .map_err(|e| format!("compose_snapshot failed: {e}"))?;
        let profile = InventoryProfile {
            schema: INVENTORY_PROFILE.to_owned(),
            principal: "kiln-pilot".to_owned(),
            sources: vec![SourcePolicy {
                source: source.source.clone(),
                producer: source.producer.clone(),
                scope: source.scope.clone(),
                kind: InventoryKind::Compute,
                minimum_generation: 1,
            }],
            max_items: MAX_INVENTORY_ITEMS,
            max_candidates: 64,
            max_age_ms: 60_000,
            include_evidence: false,
        };
        admit_snapshot(&profile, &snapshot).map_err(|e| format!("admit_snapshot failed: {e}"))?;

        // Negative B5: duplicate host_id across offers rejected fail-closed.
        assert_eq!(
            map_compute_offers_to_inventory(&source, &[offer_a.clone(), offer_a]),
            Err("compute_offer_duplicate_host")
        );

        // Negative B5: combined fact_id/pool_id exceeding MAX_PUBLIC_TEXT (256) rejected fail-closed.
        let mut long_ids = make_offer(&"h".repeat(MAX_GRES_TOKEN_BYTES));
        if let Some(first) = long_ids.accelerators.first_mut() {
            first.device_id = "d".repeat(MAX_GRES_TOKEN_BYTES);
        }
        assert_eq!(
            map_compute_offers_to_inventory(&source, &[long_ids]),
            Err("compute_identifier_not_public")
        );

        // Negative B5: total emitted items (compute + pools) exceeding MAX_INVENTORY_ITEMS rejected.
        // 65 hosts * 32 accelerators * 2 facts = 4160 > 4096.
        let many_offers: Vec<ComputeOfferV1> = (0..65_u32)
            .map(|h| ComputeOfferV1 {
                schema: OFFER_SCHEMA.to_owned(),
                host_id: format!("node-{h}"),
                revision: 1,
                topology_generation: 1,
                observed_at_ms: 1_795_200_620_000,
                accelerators: (0..MAX_ACCELERATORS_PER_HOST)
                    .map(|d| AcceleratorGresDescriptor {
                        device_id: format!("gpu-{d}"),
                        kind: AcceleratorKind::AmdRocmGpu,
                        label: None,
                        vram_total_mib: 16_384,
                        vram_used_mib: 0,
                        compute_util_permille: 0,
                        unified_memory_pool: false,
                        hotplug_state: HotplugState::Attached,
                        generation_epoch: 1,
                    })
                    .collect(),
                warm_model_digests: BTreeSet::new(),
                kv_cache_prefixes: BTreeSet::new(),
                peer_links: Vec::new(),
            })
            .collect();
        assert_eq!(
            map_compute_offers_to_inventory(&source, &many_offers),
            Err("compute_document_bound")
        );
        Ok(())
    }
}
