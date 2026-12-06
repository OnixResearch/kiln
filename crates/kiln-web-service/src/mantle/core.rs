use std::collections::{BTreeMap, BTreeSet, VecDeque};

use super::snapshot::{
    MAX_DIFF_REASONS, MAX_RECENT_BUILDS, MantleCacheDiffSummary, MantleProvenanceChain,
    MantleReproducibilityState,
};
use kiln_adapter_mantle::{
    BuilderHealth, CacheMissCausalDiff, CausalDiffEntry, DerivationFingerprint,
    DerivationPlacementRequest, DualHostReproducibilityProof, FleetBuilderCandidate,
    FleetMantleScheduler, HostBuildAttestation, MAX_FINGERPRINT_MAP_ENTRIES,
    MAX_REPRODUCIBILITY_ATTESTATIONS, PlacementDecision, PlacementError, ReproducibilityVerdict,
};
use kiln_core::build::{
    BuildCacheKind, BuildEvaluationObservation, BuildEvaluationOutcome, RebuildCheck,
};
use kiln_core::types::ContentId;
use serde::{Deserialize, Serialize};

pub const MANTLE_STATUS_SCHEMA: &str = "kiln.mantle-status.v1";
pub const BUILDERS_FILE_SCHEMA: &str = "kiln.mantle-builders.v1";
pub const CAS_PEERS_FILE_SCHEMA: &str = "kiln.mantle-cas-peers.v1";
pub const PROJECTS_FILE_SCHEMA: &str = "kiln.mantle-projects.v1";
pub const STORE_IDENTITY_SCHEMA: &str = "kiln.mantle-store-identity.v1";

pub const DOCTOR_CACHE_TTL_MS: u64 = 30_000;
pub const CAS_HEALTH_CACHE_TTL_MS: u64 = 15_000;
pub const CAS_HEALTH_PROBE_TIMEOUT_MS: u64 = 250;
pub const CAS_HEALTH_PATH: &str = "/v1/cas/health";
pub const MAX_CAS_HEALTH_RESPONSE_BYTES: usize = 8 * 1024;
pub const MAX_CONFIG_FILE_BYTES: usize = 64 * 1024;
pub const MAX_BUILDERS: usize = 64;
pub const MAX_CAS_PEERS: usize = MAX_BUILDERS;
pub const MAX_PEER_CAPABILITIES: usize = 16;
pub const MAX_ENROLLED_PROJECTS: usize = 256;
pub const MAX_BUILD_REQUEST_BYTES: usize = 4 * 1024;
pub const MAX_PROJECT_NAME_BYTES: usize = 128;

pub const DEFAULT_STORE_DIR: &str = "/var/lib/kiln-mantle/store";
pub const DEFAULT_STATE_DIR: &str = "/var/lib/kiln-mantle/state";
pub const DEFAULT_STORE_PREFIX: &str = "/mantle/store";
pub const DEFAULT_RUST_CACHE_SOCKET: &str = "/run/mantle-rust-cache/daemon.sock";
pub const DEFAULT_CANARY_PLAN: &str = "/etc/kiln/mantle-canary.ncl";
pub const DEFAULT_CAS_PEERS_FILE: &str = "/etc/kiln/mantle-cas-peers.json";
pub const DEFAULT_BUILD_SYSTEM: &str = "x86_64-linux";

pub const ENV_MANTLE_BIN: &str = "KILN_MANTLE_BIN";
pub const ENV_BWRAP_BIN: &str = "KILN_MANTLE_BWRAP_BIN";
pub const ENV_STORE_DIR: &str = "KILN_MANTLE_STORE";
pub const ENV_STATE_DIR: &str = "KILN_MANTLE_STATE";
pub const ENV_STORE_PREFIX: &str = "KILN_MANTLE_STORE_PREFIX";
pub const ENV_RUST_CACHE_SOCKET: &str = "KILN_MANTLE_RUST_CACHE_SOCKET";
pub const ENV_BUILDERS_FILE: &str = "KILN_MANTLE_BUILDERS_FILE";
pub const ENV_CAS_PEERS_FILE: &str = "KILN_MANTLE_CAS_PEERS_FILE";
pub const ENV_PROJECTS_FILE: &str = "KILN_MANTLE_PROJECTS_FILE";
pub const ENV_CANARY_PLAN: &str = "KILN_MANTLE_CANARY_PLAN";

const DEFAULT_BUILDER_CPU_CORES: u32 = 16;
const DEFAULT_BUILDER_MEMORY_MIB: u64 = 65_536;
const DEFAULT_BUILDER_MAX_JOBS: u32 = 4;
const DEFAULT_BUILD_REQUEST_CPU_CORES: u32 = 2;
const DEFAULT_BUILD_REQUEST_MEMORY_MIB: u64 = 4_096;
const DIGEST_PREVIEW_HEX_LEN: usize = 12;
const CANONICAL_HEX64_LEN: usize = 64;

const CANDIDATE_IDENTITY_DOMAIN: &str = "kiln.mantle.candidate-identity.v1";
const INPUT_NAR_DOMAIN: &str = "kiln.mantle.input-nar.v1";
const OUTPUT_NAR_DOMAIN: &str = "kiln.mantle.output-nar.v1";
const REBUILD_VERIFIER_HOST: &str = "rebuild-verifier";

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_placement: Option<MantleDispatchPlacement>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cas_peer_health: Vec<CasPeerHealth>,
}

/// Live reachability and health telemetry for one Tailscale Mantle CAS `:7780` peer.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CasPeerHealth {
    pub host: String,
    pub address: String,
    pub cache_endpoint: String,
    pub reachable: bool,
    pub healthy: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_code: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store_prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub objects_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// One configured Mantle builder host in `builder_pool`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MantleBuilderEntry {
    pub host: String,
    pub address: String,
    pub role: String,
    pub online: bool,
}

/// One configured Tailscale Mantle CAS peer loaded from `KILN_MANTLE_CAS_PEERS_FILE`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MantleCasPeer {
    pub host: String,
    pub address: String,
    pub transport: String,
    pub cache_endpoint: String,
    pub role: String,
    pub capabilities: Vec<String>,
}

/// Parsed `/etc/kiln/mantle-cas-peers.json` (`kiln.mantle-cas-peers.v1`) document.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MantleCasPeersConfig {
    pub schema: String,
    pub transport: String,
    pub store_prefix: String,
    pub peers: Vec<MantleCasPeer>,
}

/// Recorded live fleet placement decision for a Mantle build dispatch.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MantleDispatchPlacement {
    pub selected_host: String,
    pub system: String,
    pub decision_digest: String,
    pub warm_hit_count: usize,
    pub required_input_count: usize,
    pub composite_score: u64,
    pub eligible_candidates: usize,
    pub excluded_candidates: usize,
}

/// Summary of the most recent canary or project build executed in-process.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MantleLastBuild {
    pub plan: String,
    pub outcome: String,
    pub cache: String,
    pub receipt_identity: Option<String>,
    pub nar_sha256: Option<String>,
    pub nar_size: Option<u64>,
    pub observed_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_builder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_digest: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DoctorCacheEntry {
    pub ok: bool,
    pub checked_at_mono_ms: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CasHealthCacheEntry {
    pub peers: Vec<CasPeerHealth>,
    pub checked_at_mono_ms: u64,
}

/// In-process Mantle doctor TTL cache + canary/build telemetry counters.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MantleMetricsState {
    pub doctor_cache: Option<DoctorCacheEntry>,
    pub cas_health_cache: Option<CasHealthCacheEntry>,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub last_build: Option<MantleLastBuild>,
    pub recent_builds: VecDeque<MantleLastBuild>,
    pub last_cache_diff: Option<MantleCacheDiffSummary>,
    pub last_fingerprint: Option<DerivationFingerprint>,
    pub reproducibility: MantleReproducibilityState,
    pub provenance: Option<MantleProvenanceChain>,
    pub last_placement: Option<MantleDispatchPlacement>,
    pub attestations: VecDeque<HostBuildAttestation>,
}

/// Shell-supplied context accompanying a recorded [`BuildEvaluationObservation`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObservationRecordContext<'a> {
    pub store_prefix: &'a str,
    pub host_id: &'a str,
    pub host_system_path: Option<&'a str>,
    pub placement: Option<MantleDispatchPlacement>,
}

impl Default for ObservationRecordContext<'_> {
    fn default() -> Self {
        Self {
            store_prefix: DEFAULT_STORE_PREFIX,
            host_id: "local",
            host_system_path: None,
            placement: None,
        }
    }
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

    #[must_use]
    pub fn cached_cas_peer_health(
        &self,
        now_mono_ms: u64,
        ttl_ms: u64,
    ) -> Option<Vec<CasPeerHealth>> {
        let entry = self.cas_health_cache.as_ref()?;
        if now_mono_ms.saturating_sub(entry.checked_at_mono_ms) < ttl_ms {
            Some(entry.peers.clone())
        } else {
            None
        }
    }

    pub fn update_cas_health_cache(&mut self, peers: Vec<CasPeerHealth>, checked_at_mono_ms: u64) {
        self.cas_health_cache = Some(CasHealthCacheEntry {
            peers,
            checked_at_mono_ms,
        });
    }

    pub fn record_observation(
        &mut self,
        plan: &str,
        observation: &BuildEvaluationObservation,
        observed_at_ms: u64,
    ) {
        self.record_observation_with_context(
            plan,
            observation,
            observed_at_ms,
            ObservationRecordContext::default(),
        );
    }

    pub fn record_observation_with_context(
        &mut self,
        plan: &str,
        observation: &BuildEvaluationObservation,
        observed_at_ms: u64,
        ctx: ObservationRecordContext<'_>,
    ) {
        let ObservationRecordContext {
            store_prefix,
            host_id,
            host_system_path,
            placement,
        } = ctx;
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
        let selected_builder = placement
            .as_ref()
            .map(|decision| decision.selected_host.clone());
        let decision_digest = placement
            .as_ref()
            .map(|decision| decision.decision_digest.clone());
        let current = MantleLastBuild {
            plan: plan.to_owned(),
            outcome,
            cache,
            receipt_identity,
            nar_sha256,
            nar_size,
            observed_at_ms,
            selected_builder,
            decision_digest,
        };
        let current_fingerprint = fingerprint_from_observation(plan, store_prefix, observation);
        let effective_host = placement
            .as_ref()
            .map_or(host_id, |decision| decision.selected_host.as_str());
        let current_attestation =
            attestation_from_observation(effective_host, store_prefix, observation);
        self.push_attestation(current_attestation.clone());

        let mut matching_attestations: Vec<HostBuildAttestation> = self
            .attestations
            .iter()
            .filter(|att| {
                att.candidate_identity == current_attestation.candidate_identity
                    && att.derivation_identity == current_attestation.derivation_identity
            })
            .cloned()
            .collect();
        if let Some(rebuild_attestation) =
            rebuild_peer_attestation(&current_attestation, observation)
            && matching_attestations.len() < MAX_REPRODUCIBILITY_ATTESTATIONS
        {
            matching_attestations.push(rebuild_attestation);
        }

        let previous = self.last_build.as_ref();
        self.last_cache_diff = Some(compute_cache_diff(
            previous,
            &current,
            self.last_fingerprint.as_ref(),
            Some(&current_fingerprint),
            observation,
        ));
        self.reproducibility =
            compute_reproducibility(previous, &current, observation, &matching_attestations);
        self.provenance = Some(build_provenance_chain(
            &current,
            observation,
            host_system_path,
        ));
        self.last_fingerprint = Some(current_fingerprint);
        if placement.is_some() {
            self.last_placement = placement;
        }
        self.recent_builds.push_front(current.clone());
        self.recent_builds.truncate(MAX_RECENT_BUILDS);
        self.last_build = Some(current);
    }

    fn push_attestation(&mut self, attestation: HostBuildAttestation) {
        self.attestations.push_front(attestation);
        self.attestations.truncate(MAX_REPRODUCIBILITY_ATTESTATIONS);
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

/// Deterministically derives a 64-char lowercase hex BLAKE3 digest for a domain + payload.
#[must_use]
pub fn domain_blake3_hex(domain: &str, payload: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(domain.as_bytes());
    hasher.update(&[0]);
    hasher.update(payload.as_bytes());
    hasher.finalize().to_hex().to_string()
}

/// Converts `raw` to a [`ContentId`] directly when it is already a 64-char lowercase hex digest,
/// or derives a domain-separated BLAKE3 [`ContentId`] otherwise.
#[must_use]
pub fn content_id_or_domain_hash(domain: &str, raw: &str, fallback: &ContentId) -> ContentId {
    if is_canonical_hex64(raw)
        && let Ok(cid) = ContentId::from_blake3_hex(raw)
    {
        return cid;
    }
    let hex = domain_blake3_hex(domain, raw);
    ContentId::from_blake3_hex(hex).unwrap_or_else(|_| fallback.clone())
}

fn is_canonical_hex64(value: &str) -> bool {
    value.len() == CANONICAL_HEX64_LEN
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn short_digest(hex: &str) -> &str {
    let len = hex.len().min(DIGEST_PREVIEW_HEX_LEN);
    hex.get(..len).unwrap_or("")
}

fn short_opt_cid(cid: Option<&ContentId>) -> String {
    match cid {
        Some(id) => format!("b3:{}", short_digest(id.as_str())),
        None => "<none>".to_owned(),
    }
}

/// Constructs a canonical [`DerivationFingerprint`] from a [`BuildEvaluationObservation`].
#[must_use]
pub fn fingerprint_from_observation(
    plan: &str,
    store_prefix: &str,
    observation: &BuildEvaluationObservation,
) -> DerivationFingerprint {
    let derivation_id = observation
        .derivation_identity
        .clone()
        .unwrap_or_else(|| observation.plan_identity.clone());
    let mut input_derivations = BTreeMap::new();
    for input in observation.inputs.iter().take(MAX_FINGERPRINT_MAP_ENTRIES) {
        let digest = content_id_or_domain_hash(
            INPUT_NAR_DOMAIN,
            &input.nar_sha256,
            &observation.plan_identity,
        );
        input_derivations.insert(input.path.clone(), digest);
    }
    let mut env_vars = BTreeMap::new();
    env_vars.insert("KILN_PLAN".to_owned(), plan.to_owned());
    env_vars.insert(
        "KILN_PLATFORM".to_owned(),
        observation.platform.as_str().to_owned(),
    );
    env_vars.insert(
        "KILN_PROFILE".to_owned(),
        observation.provider_profile.as_str().to_owned(),
    );
    env_vars.insert(
        "KILN_POLICY".to_owned(),
        format!("b3:{}", observation.policy_identity.as_str()),
    );
    let mut targets = BTreeMap::new();
    targets.insert(plan.to_owned(), observation.plan_identity.clone());
    let mut output_hashes = BTreeMap::new();
    for product in observation
        .products
        .iter()
        .take(MAX_FINGERPRINT_MAP_ENTRIES / 2)
    {
        output_hashes.insert(
            product.name.as_str().to_owned(),
            product.artifact_identity.clone(),
        );
        if let Some(store) = &product.store {
            let nar_cid = content_id_or_domain_hash(
                OUTPUT_NAR_DOMAIN,
                &store.nar_sha256,
                &product.store_identity,
            );
            output_hashes.insert(format!("{}:nar", product.name.as_str()), nar_cid);
        }
    }
    DerivationFingerprint {
        derivation_id,
        store_prefix: store_prefix.to_owned(),
        builder: format!("b3:{}", observation.builder_identity.as_str()),
        input_derivations,
        env_vars,
        targets,
        output_hashes,
    }
}

/// Formats one typed [`CausalDiffEntry`] into a human-readable structured diff reason.
#[must_use]
pub fn format_causal_diff_entry(entry: &CausalDiffEntry) -> String {
    match entry {
        CausalDiffEntry::StorePrefixChanged {
            baseline,
            candidate,
        } => format!("store_prefix_changed: {baseline} -> {candidate}"),
        CausalDiffEntry::InputDerivationChanged {
            input_name,
            baseline,
            candidate,
        } => format!(
            "input_derivation_changed: {input_name} ({} -> {})",
            short_opt_cid(baseline.as_ref()),
            short_opt_cid(candidate.as_ref()),
        ),
        CausalDiffEntry::EnvVarChanged {
            key,
            baseline,
            candidate,
        } => format!(
            "env_var_changed: {key} ({} -> {})",
            baseline.as_deref().unwrap_or("<none>"),
            candidate.as_deref().unwrap_or("<none>"),
        ),
        CausalDiffEntry::BuilderChanged {
            baseline,
            candidate,
        } => format!("builder_changed: {baseline} -> {candidate}"),
        CausalDiffEntry::TargetAdded { target, digest } => {
            format!(
                "target_added: {target} (b3:{})",
                short_digest(digest.as_str())
            )
        }
        CausalDiffEntry::TargetRemoved { target, digest } => {
            format!(
                "target_removed: {target} (b3:{})",
                short_digest(digest.as_str())
            )
        }
        CausalDiffEntry::OutputHashDiverged {
            output_name,
            baseline,
            candidate,
        } => format!(
            "output_hash_diverged: {output_name} ({} -> {})",
            short_opt_cid(baseline.as_ref()),
            short_opt_cid(candidate.as_ref()),
        ),
    }
}

/// Computes a bounded [`MantleCacheDiffSummary`] comparing the previous and current builds,
/// powered by [`CacheMissCausalDiff::compute`] when consecutive derivation fingerprints exist.
#[must_use]
pub fn compute_cache_diff(
    previous: Option<&MantleLastBuild>,
    current: &MantleLastBuild,
    previous_fingerprint: Option<&DerivationFingerprint>,
    current_fingerprint: Option<&DerivationFingerprint>,
    observation: &BuildEvaluationObservation,
) -> MantleCacheDiffSummary {
    let previous_receipt = previous
        .and_then(|build| build.receipt_identity.clone())
        .unwrap_or_default();
    let current_receipt = current.receipt_identity.clone().unwrap_or_default();
    let mut changed_inputs = Vec::new();
    let mut causal_digest_preview: Option<String> = None;

    if let (Some(prev_fp), Some(curr_fp)) = (previous_fingerprint, current_fingerprint)
        && let Ok(causal) = CacheMissCausalDiff::compute(prev_fp, curr_fp)
    {
        causal_digest_preview = Some(short_digest(causal.diff_digest.as_str()).to_owned());
        for entry in &causal.entries {
            if changed_inputs.len() >= MAX_DIFF_REASONS {
                break;
            }
            changed_inputs.push(format_causal_diff_entry(entry));
        }
    }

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
            if prev.receipt_identity != current.receipt_identity
                && changed_inputs.len() < MAX_DIFF_REASONS
            {
                changed_inputs.push("receipt_identity changed".to_owned());
            }
            if prev.plan != current.plan
                && !changed_inputs
                    .iter()
                    .any(|reason| reason.contains("KILN_PLAN") || reason.starts_with("target_"))
                && changed_inputs.len() < MAX_DIFF_REASONS
            {
                changed_inputs.push(format!("plan changed: {} -> {}", prev.plan, current.plan));
            }
            if prev.nar_sha256 != current.nar_sha256
                && !changed_inputs
                    .iter()
                    .any(|reason| reason.starts_with("output_hash_diverged:"))
                && changed_inputs.len() < MAX_DIFF_REASONS
            {
                changed_inputs.push("output_nar_sha256 changed".to_owned());
            }
            if prev.nar_size != current.nar_size && changed_inputs.len() < MAX_DIFF_REASONS {
                changed_inputs.push(format!(
                    "output_nar_size changed: {:?} -> {:?}",
                    prev.nar_size, current.nar_size
                ));
            }
            if prev.outcome != current.outcome && changed_inputs.len() < MAX_DIFF_REASONS {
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
            if changed_inputs
                .iter()
                .any(|reason| reason.contains(&input.path))
            {
                continue;
            }
            let digest_preview = short_digest(&input.nar_sha256);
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
        None => format!(
            "{} ({}) — baseline build recorded",
            current.plan, current.cache
        ),
        Some(_) if !current_receipt.is_empty() && previous_receipt == current_receipt => {
            match causal_digest_preview {
                Some(digest) => format!(
                    "{} ({}) — receipt unchanged [diff:b3:{digest}]",
                    current.plan, current.cache
                ),
                None => format!("{} ({}) — receipt unchanged", current.plan, current.cache),
            }
        }
        Some(_) => match causal_digest_preview {
            Some(digest) => format!(
                "{} ({}) — {} change(s) vs prior build [diff:b3:{digest}]",
                current.plan,
                current.cache,
                changed_inputs.len()
            ),
            None => format!(
                "{} ({}) — {} change(s) vs prior build",
                current.plan,
                current.cache,
                changed_inputs.len()
            ),
        },
    };
    MantleCacheDiffSummary {
        previous_receipt,
        current_receipt,
        changed_inputs,
        summary,
    }
}

/// Maps a closed-world [`ReproducibilityVerdict`] to the wire [`MantleReproducibilityState`].
#[must_use]
pub const fn map_reproducibility_verdict(
    verdict: ReproducibilityVerdict,
) -> MantleReproducibilityState {
    match verdict {
        ReproducibilityVerdict::VerifiedBitForBit => MantleReproducibilityState::VerifiedDualHost,
        ReproducibilityVerdict::EquivocationDetected => MantleReproducibilityState::Equivocation,
        ReproducibilityVerdict::SingleHostOnly | ReproducibilityVerdict::SameHostRejected => {
            MantleReproducibilityState::SingleHost
        }
        ReproducibilityVerdict::InvalidDigest => MantleReproducibilityState::None,
    }
}

/// Builds a canonical [`HostBuildAttestation`] from one [`BuildEvaluationObservation`].
#[must_use]
pub fn attestation_from_observation(
    host_id: &str,
    store_prefix: &str,
    observation: &BuildEvaluationObservation,
) -> HostBuildAttestation {
    let trimmed_host = host_id.trim();
    let effective_host = if trimmed_host.is_empty() {
        "local"
    } else {
        trimmed_host
    };
    let effective_prefix = if store_prefix.trim().is_empty() {
        DEFAULT_STORE_PREFIX
    } else {
        store_prefix
    };
    let candidate_identity = content_id_or_domain_hash(
        CANDIDATE_IDENTITY_DOMAIN,
        observation.candidate_id.as_str(),
        &observation.plan_identity,
    );
    let derivation_identity = observation
        .derivation_identity
        .clone()
        .unwrap_or_else(|| observation.plan_identity.clone());
    let output_blake3 = observation.products.first().map_or_else(
        || observation.plan_identity.as_str().to_owned(),
        |product| product.artifact_identity.as_str().to_owned(),
    );
    let raw_nar = observation.products.iter().find_map(|product| {
        product
            .store
            .as_ref()
            .map(|store| store.nar_sha256.as_str())
    });
    let nar_sha256 = match raw_nar {
        Some(nar) if is_canonical_hex64(nar) => nar.to_owned(),
        Some(nar) => domain_blake3_hex(OUTPUT_NAR_DOMAIN, nar),
        None => output_blake3.clone(),
    };
    let receipt_identity = observation
        .receipt_identity
        .clone()
        .unwrap_or_else(|| observation.idempotency_key.clone());
    HostBuildAttestation {
        host_id: effective_host.to_owned(),
        candidate_identity,
        derivation_identity,
        output_blake3,
        nar_sha256,
        receipt_identity,
        store_prefix: effective_prefix.to_owned(),
    }
}

fn rebuild_peer_attestation(
    primary: &HostBuildAttestation,
    observation: &BuildEvaluationObservation,
) -> Option<HostBuildAttestation> {
    if observation
        .rebuild
        .iter()
        .any(|check| check.check == RebuildCheck::Differed)
    {
        let mut diverged = primary.clone();
        diverged.host_id = REBUILD_VERIFIER_HOST.to_owned();
        diverged.nar_sha256 = domain_blake3_hex(
            OUTPUT_NAR_DOMAIN,
            &format!("differed:{}", primary.nar_sha256),
        );
        return Some(diverged);
    }
    if observation
        .rebuild
        .iter()
        .any(|check| check.check == RebuildCheck::Matched)
    {
        let mut matched = primary.clone();
        matched.host_id = REBUILD_VERIFIER_HOST.to_owned();
        return Some(matched);
    }
    None
}

/// Derives the reproducibility state using [`DualHostReproducibilityProof::verify`]
/// together with rebuild observations and consecutive receipt/NAR checks.
#[must_use]
pub fn compute_reproducibility(
    previous: Option<&MantleLastBuild>,
    current: &MantleLastBuild,
    observation: &BuildEvaluationObservation,
    attestations: &[HostBuildAttestation],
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

    let expected_candidate = content_id_or_domain_hash(
        CANDIDATE_IDENTITY_DOMAIN,
        observation.candidate_id.as_str(),
        &observation.plan_identity,
    );
    let expected_derivation = observation
        .derivation_identity
        .clone()
        .unwrap_or_else(|| observation.plan_identity.clone());
    let bounded_len = attestations.len().min(MAX_REPRODUCIBILITY_ATTESTATIONS);
    if bounded_len > 0
        && let Some(bounded_slice) = attestations.get(..bounded_len)
        && let Ok(proof) = DualHostReproducibilityProof::verify(
            &expected_candidate,
            &expected_derivation,
            bounded_slice,
        )
    {
        if proof.verdict == ReproducibilityVerdict::EquivocationDetected {
            return MantleReproducibilityState::Equivocation;
        }
        if proof.verdict == ReproducibilityVerdict::VerifiedBitForBit {
            return MantleReproducibilityState::VerifiedDualHost;
        }
        if observation.outcome == BuildEvaluationOutcome::Success {
            if observation
                .rebuild
                .iter()
                .any(|check| check.check == RebuildCheck::Matched)
            {
                return MantleReproducibilityState::VerifiedDualHost;
            }
            return map_reproducibility_verdict(proof.verdict);
        }
        return MantleReproducibilityState::None;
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

/// Builds the cryptographic provenance chain (`commit -> aterm -> nar -> host`) for a build,
/// preferring the active `/run/current-system` symlink path when supplied by the shell.
#[must_use]
pub fn build_provenance_chain(
    current: &MantleLastBuild,
    observation: &BuildEvaluationObservation,
    host_system_path: Option<&str>,
) -> MantleProvenanceChain {
    let commit_sha = observation.pipeline_revision.as_str().to_owned();
    let aterm_hash = observation.derivation_identity.as_ref().map_or_else(
        || format!("b3:{}", observation.plan_identity.as_str()),
        |id| format!("b3:{}", id.as_str()),
    );
    let nar_sha256 = current.nar_sha256.clone().unwrap_or_default();
    let host_system_path = match host_system_path.map(str::trim) {
        Some(path) if !path.is_empty() => path.to_owned(),
        _ => {
            let builder_preview = short_digest(observation.builder_identity.as_str());
            format!("{}:b3:{builder_preview}", observation.platform.as_str())
        }
    };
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CasPeersDocument {
    schema: String,
    transport: String,
    store_prefix: String,
    peers: Vec<MantleCasPeer>,
}

/// Parse `/etc/kiln/mantle-cas-peers.json` (`kiln.mantle-cas-peers.v1`).
///
/// # Errors
/// Returns a static error code when the document is oversized, malformed,
/// uses an unknown schema, exceeds `MAX_CAS_PEERS`, or contains invalid peer entries.
pub fn parse_cas_peers_json(bytes: &[u8]) -> Result<MantleCasPeersConfig, &'static str> {
    if bytes.len() > MAX_CONFIG_FILE_BYTES {
        return Err("mantle_cas_peers_too_large");
    }
    let doc = serde_json::from_slice::<CasPeersDocument>(bytes)
        .map_err(|_| "mantle_cas_peers_malformed")?;
    if doc.schema != CAS_PEERS_FILE_SCHEMA {
        return Err("mantle_cas_peers_schema_mismatch");
    }
    if doc.transport.trim().is_empty() || doc.store_prefix.trim().is_empty() {
        return Err("mantle_cas_peers_entry_invalid");
    }
    if doc.peers.len() > MAX_CAS_PEERS {
        return Err("mantle_cas_peers_limit_exceeded");
    }
    for peer in &doc.peers {
        if peer.host.trim().is_empty()
            || peer.address.trim().is_empty()
            || peer.transport.trim().is_empty()
            || peer.cache_endpoint.trim().is_empty()
            || peer.role.trim().is_empty()
            || peer.capabilities.is_empty()
            || peer.capabilities.len() > MAX_PEER_CAPABILITIES
            || peer.capabilities.iter().any(|cap| cap.trim().is_empty())
        {
            return Err("mantle_cas_peers_entry_invalid");
        }
    }
    Ok(MantleCasPeersConfig {
        schema: doc.schema,
        transport: doc.transport,
        store_prefix: doc.store_prefix,
        peers: doc.peers,
    })
}

/// Pure parser for a peer's `http://<host>:<port>[/base]` `cache_endpoint`,
/// returning `(host, port, health_request_path)` for `GET /v1/cas/health`.
///
/// Fails closed (returns `None`) on non-HTTP schemes, userinfo, control
/// characters, missing/invalid ports, or path traversal.
#[must_use]
pub fn parse_cas_http_endpoint(cache_endpoint: &str) -> Option<(String, u16, String)> {
    let trimmed = cache_endpoint.trim();
    let rest = trimmed.strip_prefix("http://")?;
    if rest.is_empty()
        || rest.contains('@')
        || rest.contains('?')
        || rest.contains('#')
        || rest.chars().any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return None;
    }
    let (authority, base_path) = match rest.find('/') {
        Some(idx) => (rest.get(..idx)?, rest.get(idx..)?),
        None => (rest, ""),
    };
    if authority.is_empty() || base_path.contains("..") {
        return None;
    }
    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        let (host_part, tail) = stripped.split_once(']')?;
        let port_part = tail.strip_prefix(':')?;
        let port = port_part.parse::<u16>().ok()?;
        (host_part, port)
    } else {
        let (host_part, port_part) = authority.rsplit_once(':')?;
        let port = port_part.parse::<u16>().ok()?;
        (host_part, port)
    };
    if host.is_empty() || port == 0 {
        return None;
    }
    let trimmed_base = base_path.trim_end_matches('/');
    let health_path = if trimmed_base.is_empty() {
        CAS_HEALTH_PATH.to_owned()
    } else {
        format!("{trimmed_base}{CAS_HEALTH_PATH}")
    };
    Some((host.to_owned(), port, health_path))
}

/// Pure HTTP/1.x status line and body splitter for bounded CAS health responses.
#[must_use]
pub fn parse_http_status_and_body(raw: &[u8]) -> Option<(u16, &[u8])> {
    let (head, body) = if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
        (raw.get(..pos)?, raw.get(pos.checked_add(4)?..)?)
    } else {
        let pos = raw.windows(2).position(|w| w == b"\n\n")?;
        (raw.get(..pos)?, raw.get(pos.checked_add(2)?..)?)
    };
    let head_str = std::str::from_utf8(head).ok()?;
    let status_line = head_str.lines().next()?;
    let mut parts = status_line.split_whitespace();
    let proto = parts.next()?;
    if !proto.starts_with("HTTP/1.") {
        return None;
    }
    let code = parts.next()?.parse::<u16>().ok()?;
    Some((code, body))
}

/// Pure parser for a peer's `GET /v1/cas/health` HTTP response status and body.
///
/// Marks a peer `healthy: true` only when `transport_error` is `None`, the HTTP
/// status is 2xx, the body fits within [`MAX_CAS_HEALTH_RESPONSE_BYTES`], and
/// the JSON payload explicitly reports `"ok": true` or `"status": "ok"|"healthy"`.
/// Fails closed on timeouts, connection errors, non-2xx codes, oversized bodies,
/// malformed JSON, or explicit unhealthy status.
#[must_use]
pub fn parse_cas_health_response(
    peer: &MantleCasPeer,
    status_code: Option<u16>,
    body: &[u8],
    transport_error: Option<&str>,
) -> CasPeerHealth {
    let base = |reachable: bool,
                healthy: bool,
                code: Option<u16>,
                store_prefix: Option<String>,
                objects_count: Option<u64>,
                error: Option<String>| CasPeerHealth {
        host: peer.host.clone(),
        address: peer.address.clone(),
        cache_endpoint: peer.cache_endpoint.clone(),
        reachable,
        healthy,
        status_code: code,
        store_prefix,
        objects_count,
        error,
    };

    if let Some(err) = transport_error {
        return base(false, false, None, None, None, Some(err.to_owned()));
    }
    let Some(code) = status_code else {
        return base(
            false,
            false,
            None,
            None,
            None,
            Some("cas_health_no_response".to_owned()),
        );
    };
    if !(200..300).contains(&code) {
        return base(
            true,
            false,
            Some(code),
            None,
            None,
            Some(format!("cas_health_http_{code}")),
        );
    }
    if body.len() > MAX_CAS_HEALTH_RESPONSE_BYTES {
        return base(
            true,
            false,
            Some(code),
            None,
            None,
            Some("cas_health_body_too_large".to_owned()),
        );
    }
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(body) else {
        return base(
            true,
            false,
            Some(code),
            None,
            None,
            Some("cas_health_malformed_json".to_owned()),
        );
    };
    let ok_flag = value.get("ok").and_then(serde_json::Value::as_bool);
    let status_str = value
        .get("status")
        .and_then(serde_json::Value::as_str)
        .map(str::trim);
    let status_explicitly_bad = status_str.is_some_and(|s| {
        s.eq_ignore_ascii_case("degraded")
            || s.eq_ignore_ascii_case("unhealthy")
            || s.eq_ignore_ascii_case("error")
            || s.eq_ignore_ascii_case("down")
            || s.eq_ignore_ascii_case("offline")
    });
    let status_ok = status_str
        .is_some_and(|s| s.eq_ignore_ascii_case("ok") || s.eq_ignore_ascii_case("healthy"));
    let healthy = match ok_flag {
        Some(true) => !status_explicitly_bad,
        Some(false) => false,
        None => status_ok,
    };
    let store_prefix = value
        .get("store_prefix")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let objects_count = value
        .get("objects_count")
        .or_else(|| value.get("nar_count"))
        .and_then(serde_json::Value::as_u64);
    let error = if healthy {
        None
    } else {
        Some("cas_health_unhealthy".to_owned())
    };
    base(
        true,
        healthy,
        Some(code),
        store_prefix,
        objects_count,
        error,
    )
}

/// Reconcile builder liveness with live CAS `:7780` peer health observations.
///
/// When `kiln-fleet` `/v1/machines` telemetry is absent, any builder whose
/// matching CAS peer responded healthy on `/v1/cas/health` is marked `online`.
/// When fleet telemetry is present, fleet machine health remains authoritative
/// for `builder_pool` while `cas_peer_health` surfaces CAS reachability alongside it.
pub fn reconcile_cas_peer_health(
    builders: &mut [MantleBuilderEntry],
    peer_health: &[CasPeerHealth],
    has_fleet_telemetry: bool,
) {
    if has_fleet_telemetry {
        return;
    }
    for builder in builders {
        if let Some(peer) = peer_health.iter().find(|entry| entry.host == builder.host)
            && peer.healthy
        {
            builder.online = true;
        }
    }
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
    let machine_list = extract_fleet_machine_list(fleet_machines);
    for builder in builders {
        if let Some(machines) = machine_list {
            let live = find_fleet_machine(machines, &builder.host);
            builder.online = match live {
                Some(entry) => machine_health_from_json(entry) == BuilderHealth::Healthy,
                None => false,
            };
        } else if builder.role.contains("coordinator") {
            builder.online = local_doctor_ok;
        }
    }
}

fn extract_fleet_machine_list(
    fleet_machines: Option<&serde_json::Value>,
) -> Option<&Vec<serde_json::Value>> {
    fleet_machines.and_then(|value| {
        value
            .get("machines")
            .and_then(serde_json::Value::as_array)
            .or_else(|| value.as_array())
    })
}

fn find_fleet_machine<'a>(
    machines: &'a [serde_json::Value],
    host: &str,
) -> Option<&'a serde_json::Value> {
    machines.iter().find(|entry| {
        entry
            .get("machine")
            .or_else(|| entry.get("name"))
            .or_else(|| entry.get("host"))
            .and_then(serde_json::Value::as_str)
            == Some(host)
    })
}

fn machine_health_from_json(entry: &serde_json::Value) -> BuilderHealth {
    let draining = entry
        .get("draining")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    if draining {
        return BuilderHealth::Draining;
    }
    let health = entry
        .get("health")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    if health.eq_ignore_ascii_case("available")
        || health.eq_ignore_ascii_case("healthy")
        || health.eq_ignore_ascii_case("online")
    {
        BuilderHealth::Healthy
    } else if health.eq_ignore_ascii_case("draining") {
        BuilderHealth::Draining
    } else if health.eq_ignore_ascii_case("degraded") {
        BuilderHealth::Degraded
    } else {
        BuilderHealth::Offline
    }
}

fn is_system_triple(capability: &str) -> bool {
    capability.ends_with("-linux") || capability.ends_with("-darwin")
}

fn json_u32_field(entry: &serde_json::Value, keys: &[&str], default: u32) -> u32 {
    for key in keys {
        if let Some(raw) = entry.get(*key).and_then(serde_json::Value::as_u64)
            && let Ok(val) = u32::try_from(raw)
        {
            return val;
        }
    }
    default
}

fn json_u64_field(entry: &serde_json::Value, keys: &[&str], default: u64) -> u64 {
    for key in keys {
        if let Some(raw) = entry.get(*key).and_then(serde_json::Value::as_u64) {
            return raw;
        }
    }
    default
}

/// Builds deterministic [`FleetBuilderCandidate`] records by combining declared builders,
/// `/etc/kiln/mantle-cas-peers.json` capabilities, and live `/v1/machines` telemetry.
#[must_use]
pub fn build_fleet_candidates(
    builders: &[MantleBuilderEntry],
    cas_peers: Option<&MantleCasPeersConfig>,
    fleet_machines: Option<&serde_json::Value>,
    local_doctor_ok: bool,
) -> Vec<FleetBuilderCandidate> {
    let machine_list = extract_fleet_machine_list(fleet_machines);
    let mut role_by_host: BTreeMap<String, (String, bool)> = BTreeMap::new();
    let mut systems_by_host: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    if let Some(peers_cfg) = cas_peers {
        for peer in &peers_cfg.peers {
            role_by_host
                .entry(peer.host.clone())
                .or_insert_with(|| (peer.role.clone(), false));
            let sys_set = systems_by_host.entry(peer.host.clone()).or_default();
            for cap in &peer.capabilities {
                if is_system_triple(cap) {
                    sys_set.insert(cap.clone());
                }
            }
        }
    }
    for builder in builders {
        role_by_host.insert(builder.host.clone(), (builder.role.clone(), builder.online));
        systems_by_host.entry(builder.host.clone()).or_default();
    }

    let mut candidates = Vec::with_capacity(role_by_host.len());
    for (host_id, (role, configured_online)) in role_by_host {
        let mut supported_systems = systems_by_host.remove(&host_id).unwrap_or_default();
        let live_entry = machine_list.and_then(|machines| find_fleet_machine(machines, &host_id));

        if let Some(entry) = live_entry {
            for array_key in ["systems", "capabilities"] {
                if let Some(items) = entry.get(array_key).and_then(serde_json::Value::as_array) {
                    for item in items.iter().filter_map(serde_json::Value::as_str) {
                        if is_system_triple(item) {
                            supported_systems.insert(item.to_owned());
                        }
                    }
                }
            }
        }
        if supported_systems.is_empty() {
            supported_systems.insert(DEFAULT_BUILD_SYSTEM.to_owned());
        }

        let health = if let Some(entry) = live_entry {
            machine_health_from_json(entry)
        } else if machine_list.is_some() {
            BuilderHealth::Offline
        } else if role.contains("coordinator") {
            if local_doctor_ok {
                BuilderHealth::Healthy
            } else {
                BuilderHealth::Degraded
            }
        } else if configured_online {
            BuilderHealth::Healthy
        } else {
            BuilderHealth::Offline
        };

        let (
            active_cpu_cores,
            total_cpu_cores,
            active_memory_mib,
            total_memory_mib,
            active_jobs,
            max_concurrent_jobs,
        ) = match live_entry {
            Some(entry) => (
                json_u32_field(entry, &["active_cpu_cores", "busy_cores"], 0),
                json_u32_field(
                    entry,
                    &["total_cpu_cores", "cpu_cores", "cores"],
                    DEFAULT_BUILDER_CPU_CORES,
                )
                .max(1),
                json_u64_field(entry, &["active_memory_mib", "used_memory_mib"], 0),
                json_u64_field(
                    entry,
                    &["total_memory_mib", "memory_mib"],
                    DEFAULT_BUILDER_MEMORY_MIB,
                )
                .max(1),
                json_u32_field(entry, &["active_jobs", "running_jobs"], 0),
                json_u32_field(
                    entry,
                    &["max_concurrent_jobs", "max_jobs"],
                    DEFAULT_BUILDER_MAX_JOBS,
                )
                .max(1),
            ),
            None => (
                0,
                DEFAULT_BUILDER_CPU_CORES,
                0,
                DEFAULT_BUILDER_MEMORY_MIB,
                0,
                DEFAULT_BUILDER_MAX_JOBS,
            ),
        };

        candidates.push(FleetBuilderCandidate {
            host_id,
            health,
            supported_systems,
            warm_input_digests: BTreeSet::new(),
            active_cpu_cores,
            total_cpu_cores,
            active_memory_mib,
            total_memory_mib,
            active_jobs,
            max_concurrent_jobs,
        });
    }
    candidates
}

/// Runs [`FleetMantleScheduler::place`] to choose the best live fleet builder for a derivation.
///
/// # Errors
/// Propagates typed [`PlacementError`] when the pool is empty, no builder supports `system`,
/// or no healthy builder has capacity.
pub fn plan_build_dispatch(
    derivation_id: ContentId,
    system: &str,
    required_input_digests: BTreeSet<ContentId>,
    candidates: &[FleetBuilderCandidate],
) -> Result<MantleDispatchPlacement, PlacementError> {
    let request = DerivationPlacementRequest {
        derivation_id,
        system: system.to_owned(),
        required_input_digests,
        requested_cpu_cores: DEFAULT_BUILD_REQUEST_CPU_CORES,
        requested_memory_mib: DEFAULT_BUILD_REQUEST_MEMORY_MIB,
    };
    let decision = FleetMantleScheduler::with_default_policy().place(candidates, &request)?;
    Ok(placement_from_decision(&decision))
}

#[must_use]
pub fn placement_from_decision(decision: &PlacementDecision) -> MantleDispatchPlacement {
    MantleDispatchPlacement {
        selected_host: decision.selected_host_id.clone(),
        system: decision.system.clone(),
        decision_digest: format!("b3:{}", decision.decision_digest.as_str()),
        warm_hit_count: decision.warm_hit_count,
        required_input_count: decision.required_input_count,
        composite_score: decision.composite_score,
        eligible_candidates: decision.eligible_candidate_count,
        excluded_candidates: decision.excluded_candidate_count,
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
    pub cas_peer_health: Vec<CasPeerHealth>,
    pub enrolled_projects: Vec<String>,
    pub host_system_path: Option<String>,
}

/// Assemble the wire `MantleStatus` snapshot from observed host facts + in-process state.
#[must_use]
pub fn build_status_snapshot(facts: MantleHostFacts, metrics: &MantleMetricsState) -> MantleStatus {
    let available = facts.mantle_bin.is_some();
    let provenance = match (&metrics.provenance, &facts.host_system_path) {
        (Some(existing), _) => Some(existing.clone()),
        (None, Some(sys_path)) if !sys_path.trim().is_empty() => Some(MantleProvenanceChain {
            commit_sha: String::new(),
            aterm_hash: String::new(),
            nar_sha256: String::new(),
            host_system_path: sys_path.clone(),
        }),
        (None, _) => None,
    };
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
        provenance,
        last_placement: metrics.last_placement.clone(),
        cas_peer_health: facts.cas_peer_health,
    }
}
