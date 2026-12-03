use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use serde::{Deserialize, Serialize};

use crate::types::{ContentId, CoreResult, Diagnostic};

use super::realization::RealizationProvenance;
use super::{CacheAdvisory, update_bool, update_field, update_usize};

/// Canonical manifest schema identifier hashed into the BLAKE3 manifest digest.
pub const CANONICAL_DISCOVERY_MANIFEST_SCHEMA: &str = "kiln.discovery-manifest.v1";

const NIX_STORE_PREFIX: &str = "/nix/store/";
const DRV_SUFFIX: &str = ".drv";
const MAX_STORE_PATH_BYTES: usize = 512;
const MAX_OUTPUT_NAME_BYTES: usize = 64;
const MAX_SYSTEM_BYTES: usize = 64;
const SHA256_HEX_BYTES: usize = 64;

/// Named bounds enforced on every streaming discovery reducer.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct StreamDiscoveryBounds {
    pub max_records: usize,
    pub max_realizations: usize,
    pub max_eval_errors: usize,
    pub max_attr_path_depth: usize,
    pub max_attr_segment_bytes: usize,
    pub max_outputs_per_attr: usize,
    pub max_input_edges_per_drv: usize,
    pub max_error_bytes: usize,
    pub max_payload_bytes: usize,
}

impl StreamDiscoveryBounds {
    /// Generous default bounds supporting 50,000+ output flakes while failing
    /// closed on runaway or malformed records.
    pub const DEFAULT: Self = Self {
        max_records: 100_000,
        max_realizations: 100_000,
        max_eval_errors: 100_000,
        max_attr_path_depth: 32,
        max_attr_segment_bytes: 256,
        max_outputs_per_attr: 32,
        max_input_edges_per_drv: 256,
        max_error_bytes: 8_192,
        max_payload_bytes: 65_536,
    };

    pub fn validate(&self) -> CoreResult<()> {
        if self.max_records == 0
            || self.max_realizations == 0
            || self.max_eval_errors == 0
            || self.max_attr_path_depth == 0
            || self.max_attr_segment_bytes == 0
            || self.max_outputs_per_attr == 0
            || self.max_input_edges_per_drv == 0
            || self.max_error_bytes == 0
            || self.max_payload_bytes == 0
            || self.max_eval_errors > self.max_records
        {
            return Err(Diagnostic::new(
                "discovery_stream_bounds_invalid",
                "discovery.stream.bounds",
                "streaming discovery bounds must be positive and internally consistent",
            ));
        }
        Ok(())
    }
}

/// Unchecked wire DTO for one evaluated Nix attribute record.
///
/// Must pass [`DiscoveryReducer::push_event`] admission before entering any
/// canonical manifest or realization schedule.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WireAttributeRecord {
    pub attr_path: Vec<String>,
    pub system: String,
    pub drv_path: String,
    pub outputs: BTreeMap<String, String>,
    #[serde(default)]
    pub input_drv_paths: Vec<String>,
    #[serde(default = "default_true")]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_hint: Option<CacheAdvisory>,
    /// Live progress sequence emitted by streaming evaluators; explicitly
    /// excluded from canonical manifest identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_progress_seq: Option<u64>,
}

/// Unchecked wire DTO for one attribute evaluation error record.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WireEvalErrorRecord {
    pub attr_path: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
    pub error: String,
    #[serde(default = "default_true")]
    pub fatal: bool,
    #[serde(default = "default_true")]
    pub required: bool,
    /// Live progress sequence explicitly excluded from canonical manifest identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_progress_seq: Option<u64>,
}

/// Unchecked wire DTO for live evaluator progress telemetry.
///
/// Excluded from canonical manifest digests so progress updates never perturb
/// content identity.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WireProgressRecord {
    pub evaluated: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_hint: Option<u64>,
}

/// Unchecked wire DTO for the explicit terminal stream completion marker.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WireCompletionMarker {
    pub exit_status: i32,
    pub evaluator_eof_clean: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_record_count: Option<usize>,
}

/// Unchecked wire event emitted by a streaming `nix-eval-jobs` runner.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireDiscoveryEvent {
    Attribute(WireAttributeRecord),
    EvalError(WireEvalErrorRecord),
    Progress(WireProgressRecord),
    Complete(WireCompletionMarker),
}

/// Deduplicated realization identity: one exact `(drv_path, output_name)` pair.
// r[impl kiln.ci.discovery.canonical]
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct RealizationKey {
    pub drv_path: String,
    pub output_name: String,
}

impl RealizationKey {
    #[must_use]
    pub fn new(drv_path: impl Into<String>, output_name: impl Into<String>) -> Self {
        Self {
            drv_path: drv_path.into(),
            output_name: output_name.into(),
        }
    }
}

/// One preserved `(attr_path, system)` alias targeting a deduplicated realization.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct AttributeAlias {
    pub attr_path: Vec<String>,
    pub system: String,
    pub required: bool,
}

/// Canonical manifest row sorted by `(attr_path, system, output_name)`.
// r[impl kiln.ci.discovery.canonical]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AdmittedOutputRow {
    pub attr_path: Vec<String>,
    pub system: String,
    pub output_name: String,
    pub drv_path: String,
    pub output_path: String,
    pub input_drv_paths: Vec<String>,
    pub required: bool,
}

impl AdmittedOutputRow {
    #[must_use]
    pub fn realization_key(&self) -> RealizationKey {
        RealizationKey {
            drv_path: self.drv_path.clone(),
            output_name: self.output_name.clone(),
        }
    }
}

/// Canonical admitted evaluation-error row sorted by `(attr_path, system)`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AdmittedEvalError {
    pub attr_path: Vec<String>,
    pub system: Option<String>,
    pub message: String,
    pub fatal: bool,
    pub required: bool,
}

/// Deduplicated realization entry keyed by `(drv_path, output_name)`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RealizationNode {
    pub key: RealizationKey,
    pub system: String,
    pub output_path: String,
    pub input_drv_paths: BTreeSet<String>,
    pub aliases: BTreeSet<AttributeAlias>,
    pub required: bool,
}

/// Incrementally emitted ready derivation whose admitted input edges are clear.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReadyDerivation {
    pub key: RealizationKey,
    pub system: String,
    pub output_path: String,
    pub aliases: Vec<AttributeAlias>,
    pub required: bool,
}

/// Step result returned by [`DiscoveryReducer::push_event`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StreamStepOutcome {
    pub newly_ready: Vec<ReadyDerivation>,
    pub admitted_records: usize,
    pub deduplicated_realizations: usize,
    pub live_progress_events: u64,
}

/// Order-independent canonical discovery manifest computed at seal time.
// r[impl kiln.ci.discovery.canonical]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CanonicalDiscoveryManifest {
    pub schema: String,
    pub source_identity: ContentId,
    pub manifest_digest: ContentId,
    pub rows: Vec<AdmittedOutputRow>,
    pub eval_errors: Vec<AdmittedEvalError>,
    pub realizations: BTreeMap<RealizationKey, RealizationNode>,
}

/// Sealed witness proving a discovery stream completed cleanly with zero
/// unresolved dependency edges, zero conflicts, and zero truncation.
///
/// Private fields prevent external construction and `Deserialize` is
/// intentionally NOT implemented so untrusted wire payloads can never forge
/// a sealed witness.
// r[impl kiln.ci.discovery.sealed]
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct SealedDiscovery {
    manifest: CanonicalDiscoveryManifest,
    admitted_record_count: usize,
    #[serde(skip)]
    _sealed: (),
}

impl SealedDiscovery {
    #[must_use]
    pub const fn manifest(&self) -> &CanonicalDiscoveryManifest {
        &self.manifest
    }

    #[must_use]
    pub const fn manifest_digest(&self) -> &ContentId {
        &self.manifest.manifest_digest
    }

    #[must_use]
    pub const fn source_identity(&self) -> &ContentId {
        &self.manifest.source_identity
    }

    #[must_use]
    pub fn rows(&self) -> &[AdmittedOutputRow] {
        &self.manifest.rows
    }

    #[must_use]
    pub fn eval_errors(&self) -> &[AdmittedEvalError] {
        &self.manifest.eval_errors
    }

    #[must_use]
    pub const fn realizations(&self) -> &BTreeMap<RealizationKey, RealizationNode> {
        &self.manifest.realizations
    }

    #[must_use]
    pub const fn admitted_record_count(&self) -> usize {
        self.admitted_record_count
    }

    #[must_use]
    pub fn deduplicated_realization_count(&self) -> usize {
        self.manifest.realizations.len()
    }

    #[must_use]
    pub fn has_fatal_or_required_eval_errors(&self) -> bool {
        self.manifest
            .eval_errors
            .iter()
            .any(|error| error.fatal || error.required)
    }
}

/// Terminal per-realization evidence supplied to gate reduction.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum AttributeRowOutcome {
    Realized {
        provenance: RealizationProvenance,
        nar_sha256: String,
        nar_size: u64,
    },
    Failed {
        reason: String,
    },
    CapacityUnavailable {
        system: String,
        reason: String,
    },
    EvaluationError {
        message: String,
    },
    Cancelled,
    TimedOut,
}

/// One failing or missing required attribute row reported by gate reduction.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GateRowFailure {
    pub attr_path: Vec<String>,
    pub system: String,
    pub output_name: Option<String>,
    pub code: String,
    pub reason: String,
}

/// Result of reducing a candidate discovery gate.
// r[impl kiln.ci.discovery.sealed]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum DiscoveryGateStatus {
    Green {
        manifest_digest: ContentId,
        required_rows_verified: usize,
        deduplicated_realizations: usize,
    },
    Failed {
        manifest_digest: Option<ContentId>,
        failures: Vec<GateRowFailure>,
        reason: String,
    },
    Incomplete {
        reason: String,
    },
}

impl DiscoveryGateStatus {
    #[must_use]
    pub const fn is_green(&self) -> bool {
        matches!(self, Self::Green { .. })
    }
}

/// Gate reduction requiring a compile-time [`&SealedDiscovery`] witness plus
/// terminal verified evidence for every required attribute row.
// r[impl kiln.ci.discovery.sealed]
#[must_use]
pub fn reduce_sealed_gate(
    sealed: &SealedDiscovery,
    evidence: &BTreeMap<RealizationKey, AttributeRowOutcome>,
) -> DiscoveryGateStatus {
    let mut failures = Vec::new();
    for error in sealed.eval_errors() {
        if error.fatal || error.required {
            failures.push(GateRowFailure {
                attr_path: error.attr_path.clone(),
                system: error
                    .system
                    .clone()
                    .unwrap_or_else(|| "unknown".to_string()),
                output_name: None,
                code: "discovery_eval_error".to_string(),
                reason: error.message.clone(),
            });
        }
    }

    let mut required_rows_verified = 0_usize;
    let mut missing_required = 0_usize;
    for row in sealed.rows() {
        if !row.required {
            continue;
        }
        let key = row.realization_key();
        match evidence.get(&key) {
            None => {
                missing_required = missing_required.saturating_add(1);
                failures.push(GateRowFailure {
                    attr_path: row.attr_path.clone(),
                    system: row.system.clone(),
                    output_name: Some(row.output_name.clone()),
                    code: "missing_terminal_evidence".to_string(),
                    reason: format!(
                        "required realization ({}, {}) has no terminal evidence",
                        key.drv_path, key.output_name
                    ),
                });
            }
            Some(AttributeRowOutcome::Realized {
                nar_sha256,
                nar_size,
                ..
            }) => {
                if !is_valid_sha256_hex(nar_sha256) || *nar_size == 0 {
                    failures.push(GateRowFailure {
                        attr_path: row.attr_path.clone(),
                        system: row.system.clone(),
                        output_name: Some(row.output_name.clone()),
                        code: "invalid_realization_evidence".to_string(),
                        reason: "realized output lacks valid NAR SHA-256 or positive size"
                            .to_string(),
                    });
                } else {
                    required_rows_verified = required_rows_verified.saturating_add(1);
                }
            }
            Some(AttributeRowOutcome::CapacityUnavailable { system, reason }) => {
                failures.push(GateRowFailure {
                    attr_path: row.attr_path.clone(),
                    system: system.clone(),
                    output_name: Some(row.output_name.clone()),
                    code: "capacity_unavailable".to_string(),
                    reason: reason.clone(),
                });
            }
            Some(AttributeRowOutcome::Failed { reason }) => {
                failures.push(GateRowFailure {
                    attr_path: row.attr_path.clone(),
                    system: row.system.clone(),
                    output_name: Some(row.output_name.clone()),
                    code: "realization_failed".to_string(),
                    reason: reason.clone(),
                });
            }
            Some(AttributeRowOutcome::EvaluationError { message }) => {
                failures.push(GateRowFailure {
                    attr_path: row.attr_path.clone(),
                    system: row.system.clone(),
                    output_name: Some(row.output_name.clone()),
                    code: "evaluation_error".to_string(),
                    reason: message.clone(),
                });
            }
            Some(AttributeRowOutcome::Cancelled) => {
                failures.push(GateRowFailure {
                    attr_path: row.attr_path.clone(),
                    system: row.system.clone(),
                    output_name: Some(row.output_name.clone()),
                    code: "realization_cancelled".to_string(),
                    reason: "required attribute realization was cancelled".to_string(),
                });
            }
            Some(AttributeRowOutcome::TimedOut) => {
                failures.push(GateRowFailure {
                    attr_path: row.attr_path.clone(),
                    system: row.system.clone(),
                    output_name: Some(row.output_name.clone()),
                    code: "realization_timed_out".to_string(),
                    reason: "required attribute realization timed out".to_string(),
                });
            }
        }
    }

    if failures.is_empty() {
        DiscoveryGateStatus::Green {
            manifest_digest: sealed.manifest_digest().clone(),
            required_rows_verified,
            deduplicated_realizations: sealed.deduplicated_realization_count(),
        }
    } else if missing_required == failures.len() {
        DiscoveryGateStatus::Incomplete {
            reason: format!(
                "{missing_required} required attribute row(s) lack terminal evidence"
            ),
        }
    } else {
        DiscoveryGateStatus::Failed {
            manifest_digest: Some(sealed.manifest_digest().clone()),
            reason: format!(
                "{} required attribute row(s) failed or lacked verified evidence",
                failures.len()
            ),
            failures,
        }
    }
}

/// Gate reduction entry point that rejects any run lacking a [`SealedDiscovery`]
/// witness (for example after SIGKILL, truncated EOF, or reducer failure).
// r[impl kiln.ci.discovery.sealed]
#[must_use]
pub fn reduce_discovery_gate(
    sealed: Option<&SealedDiscovery>,
    evidence: &BTreeMap<RealizationKey, AttributeRowOutcome>,
) -> DiscoveryGateStatus {
    match sealed {
        None => DiscoveryGateStatus::Incomplete {
            reason: "discovery is not sealed; truncated or failed stream cannot resolve green"
                .to_string(),
        },
        Some(witness) => reduce_sealed_gate(witness, evidence),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct AdmittedAttributeEntry {
    drv_path: String,
    outputs: BTreeMap<String, String>,
    input_drv_paths: BTreeSet<String>,
    required: bool,
}

/// Pure `no_std + alloc` bounded streaming discovery reducer.
///
/// Admits unchecked [`WireDiscoveryEvent`] items incrementally, deduplicates
/// `(drv_path, output_name)` realizations while preserving all `(attr_path, system)`
/// aliases, emits [`ReadyDerivation`] batches as soon as admitted input edges clear,
/// and mints a [`SealedDiscovery`] witness if and only if an explicit clean
/// completion marker arrives with zero conflicts, zero truncation, and zero
/// unresolved dependency edges.
// r[impl kiln.ci.discovery.sealed]
// r[impl kiln.ci.discovery.canonical]
#[derive(Clone, Debug)]
pub struct DiscoveryReducer {
    source_identity: ContentId,
    bounds: StreamDiscoveryBounds,
    admitted_attributes: BTreeMap<(Vec<String>, String), AdmittedAttributeEntry>,
    admitted_attr_paths: BTreeSet<Vec<String>>,
    admitted_errors: BTreeMap<(Vec<String>, Option<String>), AdmittedEvalError>,
    error_keys_with_system: BTreeSet<(Vec<String>, String)>,
    error_paths_any_system: BTreeSet<Vec<String>>,
    realizations: BTreeMap<RealizationKey, RealizationNode>,
    drv_inputs: BTreeMap<String, BTreeSet<String>>,
    known_drv_paths: BTreeSet<String>,
    unresolved_input_drvs: BTreeSet<String>,
    realized_drv_paths: BTreeSet<String>,
    pending_by_dep: BTreeMap<String, Vec<RealizationKey>>,
    unresolved_dep_count: BTreeMap<RealizationKey, usize>,
    emitted_ready: BTreeSet<RealizationKey>,
    admitted_record_count: usize,
    live_progress_events: u64,
    completed: bool,
    poison: Option<Diagnostic>,
}

impl DiscoveryReducer {
    /// Create a new bounded streaming discovery reducer bound to one exact source.
    pub fn new(source_identity: ContentId, bounds: StreamDiscoveryBounds) -> CoreResult<Self> {
        bounds.validate()?;
        Ok(Self {
            source_identity,
            bounds,
            admitted_attributes: BTreeMap::new(),
            admitted_attr_paths: BTreeSet::new(),
            admitted_errors: BTreeMap::new(),
            error_keys_with_system: BTreeSet::new(),
            error_paths_any_system: BTreeSet::new(),
            realizations: BTreeMap::new(),
            drv_inputs: BTreeMap::new(),
            known_drv_paths: BTreeSet::new(),
            unresolved_input_drvs: BTreeSet::new(),
            realized_drv_paths: BTreeSet::new(),
            pending_by_dep: BTreeMap::new(),
            unresolved_dep_count: BTreeMap::new(),
            emitted_ready: BTreeSet::new(),
            admitted_record_count: 0,
            live_progress_events: 0,
            completed: false,
            poison: None,
        })
    }

    #[must_use]
    pub const fn is_poisoned(&self) -> bool {
        self.poison.is_some()
    }

    #[must_use]
    pub const fn is_completed(&self) -> bool {
        self.completed
    }

    #[must_use]
    pub const fn admitted_record_count(&self) -> usize {
        self.admitted_record_count
    }

    #[must_use]
    pub fn deduplicated_realization_count(&self) -> usize {
        self.realizations.len()
    }

    #[must_use]
    pub const fn live_progress_events(&self) -> u64 {
        self.live_progress_events
    }

    #[must_use]
    pub fn unresolved_dependencies(&self) -> Vec<String> {
        self.unresolved_input_drvs.iter().cloned().collect()
    }

    /// Admit one wire event from the streaming evaluator.
    ///
    /// Returns any newly ready deduplicated realizations whose admitted input
    /// edges are already clear so callers can begin realizing them before
    /// discovery finishes.
    pub fn push_event(&mut self, event: WireDiscoveryEvent) -> CoreResult<StreamStepOutcome> {
        if let Some(existing) = &self.poison {
            return Err(existing.clone());
        }
        if self.completed {
            return Err(self.fail_and_poison(Diagnostic::new(
                "discovery_trailing_record",
                "discovery.stream",
                "discovery stream emitted an event after its terminal completion marker",
            )));
        }

        let mut newly_ready = Vec::new();
        match event {
            WireDiscoveryEvent::Progress(_) => {
                self.live_progress_events = self.live_progress_events.saturating_add(1);
            }
            WireDiscoveryEvent::Attribute(record) => {
                self.admit_attribute(record, &mut newly_ready)?;
            }
            WireDiscoveryEvent::EvalError(record) => {
                self.admit_eval_error(record)?;
            }
            WireDiscoveryEvent::Complete(marker) => {
                self.admit_completion(marker)?;
            }
        }

        Ok(StreamStepOutcome {
            newly_ready,
            admitted_records: self.admitted_record_count,
            deduplicated_realizations: self.realizations.len(),
            live_progress_events: self.live_progress_events,
        })
    }

    /// Notify the reducer that `drv_path` has finished realizing so any waiting
    /// downstream derivations whose remaining input edges are now clear become
    /// immediately dispatchable even while discovery is still streaming.
    pub fn mark_derivation_realized(
        &mut self,
        drv_path: &str,
    ) -> CoreResult<Vec<ReadyDerivation>> {
        if !is_valid_drv_path(drv_path) {
            return Err(Diagnostic::new(
                "discovery_invalid_derivation_path",
                "discovery.realized.drv_path",
                "realized derivation path is not a canonical Nix .drv store path",
            ));
        }
        if !self.realized_drv_paths.insert(drv_path.to_string()) {
            return Ok(Vec::new());
        }
        let mut newly_ready = Vec::new();
        if let Some(waiters) = self.pending_by_dep.remove(drv_path) {
            for key in waiters {
                let mut became_ready = false;
                if let Some(remaining) = self.unresolved_dep_count.get_mut(&key) {
                    *remaining = remaining.saturating_sub(1);
                    if *remaining == 0 {
                        became_ready = true;
                    }
                }
                if became_ready {
                    self.unresolved_dep_count.remove(&key);
                    if self.emitted_ready.insert(key.clone())
                        && let Some(node) = self.realizations.get(&key)
                    {
                        newly_ready.push(ready_from_node(node));
                    }
                }
            }
        }
        Ok(newly_ready)
    }

    /// Seal the completed discovery stream into an order-independent
    /// [`SealedDiscovery`] witness with canonical BLAKE3 manifest digest.
    ///
    /// Fails closed on any prior poison diagnostic, missing completion marker,
    /// unresolved input dependency edges, or dependency cycles.
    // r[impl kiln.ci.discovery.sealed]
    // r[impl kiln.ci.discovery.canonical]
    pub fn seal(self) -> CoreResult<SealedDiscovery> {
        if let Some(existing) = self.poison {
            return Err(existing);
        }
        if !self.completed {
            return Err(Diagnostic::new(
                "discovery_truncated_stream",
                "discovery.stream",
                "discovery stream ended before receiving an explicit terminal completion marker",
            ));
        }
        if !self.unresolved_input_drvs.is_empty() {
            return Err(Diagnostic::new(
                "discovery_unresolved_dependency",
                "discovery.stream.dependencies",
                "discovery stream references input derivations that were never admitted",
            ));
        }
        reject_drv_cycles(&self.drv_inputs)?;

        let mut rows = Vec::new();
        for ((attr_path, system), entry) in &self.admitted_attributes {
            let input_drv_paths: Vec<String> = entry.input_drv_paths.iter().cloned().collect();
            for (output_name, output_path) in &entry.outputs {
                rows.push(AdmittedOutputRow {
                    attr_path: attr_path.clone(),
                    system: system.clone(),
                    output_name: output_name.clone(),
                    drv_path: entry.drv_path.clone(),
                    output_path: output_path.clone(),
                    input_drv_paths: input_drv_paths.clone(),
                    required: entry.required,
                });
            }
        }
        // Canonical sort by (attr_path, system, output_name) regardless of arrival order.
        rows.sort_by(|left, right| {
            (&left.attr_path, &left.system, &left.output_name).cmp(&(
                &right.attr_path,
                &right.system,
                &right.output_name,
            ))
        });

        let eval_errors: Vec<AdmittedEvalError> = self.admitted_errors.into_values().collect();
        let manifest_digest = compute_canonical_manifest_digest(
            &self.source_identity,
            &rows,
            &eval_errors,
            &self.realizations,
        );

        let manifest = CanonicalDiscoveryManifest {
            schema: CANONICAL_DISCOVERY_MANIFEST_SCHEMA.to_string(),
            source_identity: self.source_identity,
            manifest_digest,
            rows,
            eval_errors,
            realizations: self.realizations,
        };
        Ok(SealedDiscovery {
            manifest,
            admitted_record_count: self.admitted_record_count,
            _sealed: (),
        })
    }

    fn admit_attribute(
        &mut self,
        record: WireAttributeRecord,
        newly_ready: &mut Vec<ReadyDerivation>,
    ) -> CoreResult<()> {
        if let Err(diagnostic) = self.validate_attribute_record(&record) {
            return Err(self.fail_and_poison(diagnostic));
        }
        if self.admitted_record_count >= self.bounds.max_records {
            return Err(self.fail_and_poison(Diagnostic::new(
                "discovery_record_bound",
                "discovery.stream.records",
                "streaming discovery record count exceeds its named bound",
            )));
        }

        let attr_key = (record.attr_path.clone(), record.system.clone());
        if self.error_paths_any_system.contains(&record.attr_path)
            || self.error_keys_with_system.contains(&attr_key)
        {
            return Err(self.fail_and_poison(Diagnostic::new(
                "discovery_conflicting_record",
                "discovery.stream.attribute",
                "attribute has both an evaluation error and a derivation record",
            )));
        }

        let input_set: BTreeSet<String> = record.input_drv_paths.into_iter().collect();
        if let Some(existing) = self.admitted_attributes.get(&attr_key) {
            let differs = existing.drv_path != record.drv_path
                || existing.outputs != record.outputs
                || existing.input_drv_paths != input_set
                || existing.required != record.required;
            let diagnostic = if differs {
                Diagnostic::new(
                    "discovery_conflicting_record",
                    "discovery.stream.attribute",
                    "conflicting duplicate attribute record received for the same (attr_path, system)",
                )
            } else {
                Diagnostic::new(
                    "discovery_duplicate_attribute",
                    "discovery.stream.attribute",
                    "duplicate attribute record received for the same (attr_path, system)",
                )
            };
            return Err(self.fail_and_poison(diagnostic));
        }

        if let Some(existing_inputs) = self.drv_inputs.get(&record.drv_path)
            && *existing_inputs != input_set
        {
            return Err(self.fail_and_poison(Diagnostic::new(
                "discovery_conflicting_realization",
                "discovery.stream.input_drv_paths",
                "same derivation path declared conflicting input dependency sets",
            )));
        }

        // Validate consistency with any already-admitted deduplicated realizations
        // before mutating state.
        let mut new_realization_count = 0_usize;
        for (output_name, output_path) in &record.outputs {
            let key = RealizationKey::new(record.drv_path.clone(), output_name.clone());
            if let Some(existing_node) = self.realizations.get(&key) {
                if existing_node.output_path != *output_path
                    || existing_node.system != record.system
                    || existing_node.input_drv_paths != input_set
                {
                    return Err(self.fail_and_poison(Diagnostic::new(
                        "discovery_conflicting_realization",
                        "discovery.stream.realization",
                        "same (drv_path, output_name) declared conflicting output path, system, or dependencies",
                    )));
                }
            } else {
                new_realization_count = new_realization_count.saturating_add(1);
            }
        }
        if self
            .realizations
            .len()
            .saturating_add(new_realization_count)
            > self.bounds.max_realizations
        {
            return Err(self.fail_and_poison(Diagnostic::new(
                "discovery_realization_bound",
                "discovery.stream.realizations",
                "deduplicated realization count exceeds its named bound",
            )));
        }

        // State mutation starts only after every validation check passes.
        self.admitted_record_count = self.admitted_record_count.saturating_add(1);
        self.known_drv_paths.insert(record.drv_path.clone());
        self.unresolved_input_drvs.remove(&record.drv_path);
        for input in &input_set {
            if !self.known_drv_paths.contains(input) {
                self.unresolved_input_drvs.insert(input.clone());
            }
        }
        self.drv_inputs
            .entry(record.drv_path.clone())
            .or_insert_with(|| input_set.clone());

        let alias = AttributeAlias {
            attr_path: record.attr_path,
            system: record.system.clone(),
            required: record.required,
        };

        for (output_name, output_path) in &record.outputs {
            let key = RealizationKey::new(record.drv_path.clone(), output_name.clone());
            if let Some(existing_node) = self.realizations.get_mut(&key) {
                existing_node.aliases.insert(alias.clone());
                existing_node.required |= record.required;
            } else {
                let mut aliases = BTreeSet::new();
                aliases.insert(alias.clone());
                let node = RealizationNode {
                    key: key.clone(),
                    system: record.system.clone(),
                    output_path: output_path.clone(),
                    input_drv_paths: input_set.clone(),
                    aliases,
                    required: record.required,
                };
                let mut pending_deps = Vec::new();
                for dep in &input_set {
                    if !self.realized_drv_paths.contains(dep) {
                        pending_deps.push(dep.clone());
                    }
                }
                if pending_deps.is_empty() {
                    if self.emitted_ready.insert(key.clone()) {
                        newly_ready.push(ready_from_node(&node));
                    }
                } else {
                    self.unresolved_dep_count
                        .insert(key.clone(), pending_deps.len());
                    for dep in pending_deps {
                        self.pending_by_dep
                            .entry(dep)
                            .or_default()
                            .push(key.clone());
                    }
                }
                self.realizations.insert(key, node);
            }
        }

        self.admitted_attr_paths.insert(attr_key.0.clone());
        self.admitted_attributes.insert(
            attr_key,
            AdmittedAttributeEntry {
                drv_path: record.drv_path,
                outputs: record.outputs,
                input_drv_paths: input_set,
                required: record.required,
            },
        );
        Ok(())
    }

    fn admit_eval_error(&mut self, record: WireEvalErrorRecord) -> CoreResult<()> {
        if let Err(diagnostic) = self.validate_eval_error_record(&record) {
            return Err(self.fail_and_poison(diagnostic));
        }
        if self.admitted_record_count >= self.bounds.max_records
            || self.admitted_errors.len() >= self.bounds.max_eval_errors
        {
            return Err(self.fail_and_poison(Diagnostic::new(
                "discovery_error_bound",
                "discovery.stream.errors",
                "streaming discovery error count exceeds its named bound",
            )));
        }
        let conflicts_with_attribute = match &record.system {
            Some(system) => self
                .admitted_attributes
                .contains_key(&(record.attr_path.clone(), system.clone())),
            None => self.admitted_attr_paths.contains(&record.attr_path),
        };
        if conflicts_with_attribute {
            return Err(self.fail_and_poison(Diagnostic::new(
                "discovery_conflicting_record",
                "discovery.stream.error",
                "attribute has both a derivation record and an evaluation error",
            )));
        }
        let key = (record.attr_path.clone(), record.system.clone());
        let admitted = AdmittedEvalError {
            attr_path: record.attr_path.clone(),
            system: record.system.clone(),
            message: record.error,
            fatal: record.fatal,
            required: record.required,
        };
        if let Some(existing) = self.admitted_errors.get(&key) {
            let diagnostic = if *existing != admitted {
                Diagnostic::new(
                    "discovery_conflicting_record",
                    "discovery.stream.error",
                    "conflicting duplicate evaluation error received for the same attribute",
                )
            } else {
                Diagnostic::new(
                    "discovery_duplicate_error",
                    "discovery.stream.error",
                    "duplicate evaluation error received for the same attribute",
                )
            };
            return Err(self.fail_and_poison(diagnostic));
        }
        self.admitted_record_count = self.admitted_record_count.saturating_add(1);
        match record.system {
            Some(system) => {
                self.error_keys_with_system
                    .insert((record.attr_path, system));
            }
            None => {
                self.error_paths_any_system.insert(record.attr_path);
            }
        }
        self.admitted_errors.insert(key, admitted);
        Ok(())
    }

    fn admit_completion(&mut self, marker: WireCompletionMarker) -> CoreResult<()> {
        if !marker.evaluator_eof_clean || marker.exit_status != 0 {
            return Err(self.fail_and_poison(Diagnostic::new(
                "discovery_unclean_completion",
                "discovery.stream.complete",
                "evaluator did not exit cleanly with status 0; discovery cannot be sealed",
            )));
        }
        if let Some(expected) = marker.expected_record_count
            && expected != self.admitted_record_count
        {
            return Err(self.fail_and_poison(Diagnostic::new(
                "discovery_record_count_mismatch",
                "discovery.stream.complete",
                "completion marker record count differs from admitted record count",
            )));
        }
        self.completed = true;
        Ok(())
    }

    fn validate_attribute_record(&self, record: &WireAttributeRecord) -> CoreResult<()> {
        validate_attr_path(&record.attr_path, self.bounds)?;
        if !is_valid_system_token(&record.system) {
            return Err(Diagnostic::new(
                "discovery_invalid_system",
                "discovery.stream.attribute.system",
                "attribute system is not a valid bounded Nix system token",
            ));
        }
        if !is_valid_drv_path(&record.drv_path) {
            return Err(Diagnostic::new(
                "discovery_invalid_derivation_path",
                "discovery.stream.attribute.drv_path",
                "attribute derivation path is not a canonical Nix .drv store path",
            ));
        }
        if record.outputs.is_empty() || record.outputs.len() > self.bounds.max_outputs_per_attr {
            return Err(Diagnostic::new(
                "discovery_output_bound",
                "discovery.stream.attribute.outputs",
                "attribute outputs are empty or exceed the named bound",
            ));
        }
        if record.input_drv_paths.len() > self.bounds.max_input_edges_per_drv {
            return Err(Diagnostic::new(
                "discovery_dependency_bound",
                "discovery.stream.attribute.input_drv_paths",
                "attribute input derivation count exceeds its named bound",
            ));
        }
        let mut payload_bytes = record
            .system
            .len()
            .saturating_add(record.drv_path.len());
        for segment in &record.attr_path {
            payload_bytes = payload_bytes.saturating_add(segment.len());
        }
        for (name, path) in &record.outputs {
            if !is_valid_output_name(name) {
                return Err(Diagnostic::new(
                    "discovery_invalid_output_name",
                    "discovery.stream.attribute.outputs",
                    "attribute output name is not a valid bounded Nix output name",
                ));
            }
            if !is_valid_nix_store_path(path) {
                return Err(Diagnostic::new(
                    "discovery_invalid_output_path",
                    "discovery.stream.attribute.outputs",
                    "attribute output path is not a canonical Nix store path",
                ));
            }
            payload_bytes = payload_bytes
                .saturating_add(name.len())
                .saturating_add(path.len());
        }
        for input in &record.input_drv_paths {
            if !is_valid_drv_path(input) {
                return Err(Diagnostic::new(
                    "discovery_invalid_input_drv",
                    "discovery.stream.attribute.input_drv_paths",
                    "input derivation path is not a canonical Nix .drv store path",
                ));
            }
            if input == &record.drv_path {
                return Err(Diagnostic::new(
                    "discovery_self_dependency",
                    "discovery.stream.attribute.input_drv_paths",
                    "derivation cannot depend on itself",
                ));
            }
            payload_bytes = payload_bytes.saturating_add(input.len());
        }
        if payload_bytes > self.bounds.max_payload_bytes {
            return Err(Diagnostic::new(
                "discovery_record_oversized",
                "discovery.stream.attribute",
                "attribute record payload exceeds its named byte bound",
            ));
        }
        Ok(())
    }

    fn validate_eval_error_record(&self, record: &WireEvalErrorRecord) -> CoreResult<()> {
        validate_attr_path(&record.attr_path, self.bounds)?;
        if let Some(system) = &record.system
            && !is_valid_system_token(system)
        {
            return Err(Diagnostic::new(
                "discovery_invalid_system",
                "discovery.stream.error.system",
                "evaluation error system is not a valid bounded Nix system token",
            ));
        }
        if record.error.is_empty() || record.error.len() > self.bounds.max_error_bytes {
            return Err(Diagnostic::new(
                "discovery_record_oversized",
                "discovery.stream.error.message",
                "evaluation error message is empty or exceeds its named byte bound",
            ));
        }
        let mut payload_bytes = record.error.len();
        for segment in &record.attr_path {
            payload_bytes = payload_bytes.saturating_add(segment.len());
        }
        if let Some(system) = &record.system {
            payload_bytes = payload_bytes.saturating_add(system.len());
        }
        if payload_bytes > self.bounds.max_payload_bytes {
            return Err(Diagnostic::new(
                "discovery_record_oversized",
                "discovery.stream.error",
                "evaluation error payload exceeds its named byte bound",
            ));
        }
        Ok(())
    }

    fn fail_and_poison(&mut self, diagnostic: Diagnostic) -> Diagnostic {
        self.poison = Some(diagnostic.clone());
        diagnostic
    }
}

fn ready_from_node(node: &RealizationNode) -> ReadyDerivation {
    ReadyDerivation {
        key: node.key.clone(),
        system: node.system.clone(),
        output_path: node.output_path.clone(),
        aliases: node.aliases.iter().cloned().collect(),
        required: node.required,
    }
}

fn validate_attr_path(attr_path: &[String], bounds: StreamDiscoveryBounds) -> CoreResult<()> {
    if attr_path.is_empty() || attr_path.len() > bounds.max_attr_path_depth {
        return Err(Diagnostic::new(
            "discovery_attr_path_depth",
            "discovery.stream.attr_path",
            "attribute path is empty or exceeds its maximum depth bound",
        ));
    }
    for segment in attr_path {
        if segment.is_empty()
            || segment.len() > bounds.max_attr_segment_bytes
            || segment.bytes().any(|byte| byte.is_ascii_control())
        {
            return Err(Diagnostic::new(
                "discovery_attr_segment_invalid",
                "discovery.stream.attr_path",
                "attribute path segment is empty, oversized, or contains control bytes",
            ));
        }
    }
    Ok(())
}

fn reject_drv_cycles(drv_inputs: &BTreeMap<String, BTreeSet<String>>) -> CoreResult<()> {
    let mut indegree: BTreeMap<&str, usize> = BTreeMap::new();
    let mut outgoing: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (drv, inputs) in drv_inputs {
        indegree.insert(drv.as_str(), inputs.len());
        for input in inputs {
            outgoing
                .entry(input.as_str())
                .or_default()
                .push(drv.as_str());
        }
    }
    let mut ready: BTreeSet<&str> = indegree
        .iter()
        .filter(|(_, count)| **count == 0)
        .map(|(drv, _)| *drv)
        .collect();
    let mut visited = 0_usize;
    while let Some(drv) = ready.pop_first() {
        visited = visited.saturating_add(1);
        if let Some(dependents) = outgoing.get(drv) {
            for dependent in dependents {
                if let Some(count) = indegree.get_mut(dependent) {
                    *count = count.saturating_sub(1);
                    if *count == 0 {
                        ready.insert(*dependent);
                    }
                }
            }
        }
    }
    if visited != drv_inputs.len() {
        return Err(Diagnostic::new(
            "discovery_dependency_cycle",
            "discovery.stream.dependencies",
            "admitted derivation dependency graph contains a cycle",
        ));
    }
    Ok(())
}

fn compute_canonical_manifest_digest(
    source_identity: &ContentId,
    rows: &[AdmittedOutputRow],
    eval_errors: &[AdmittedEvalError],
    realizations: &BTreeMap<RealizationKey, RealizationNode>,
) -> ContentId {
    let mut hasher = blake3::Hasher::new();
    update_field(
        &mut hasher,
        "schema",
        CANONICAL_DISCOVERY_MANIFEST_SCHEMA.as_bytes(),
    );
    update_field(
        &mut hasher,
        "source_identity",
        source_identity.as_str().as_bytes(),
    );
    update_usize(&mut hasher, "row_count", rows.len());
    for row in rows {
        update_usize(&mut hasher, "attr_depth", row.attr_path.len());
        for segment in &row.attr_path {
            update_field(&mut hasher, "attr_segment", segment.as_bytes());
        }
        update_field(&mut hasher, "system", row.system.as_bytes());
        update_field(&mut hasher, "output_name", row.output_name.as_bytes());
        update_field(&mut hasher, "drv_path", row.drv_path.as_bytes());
        update_field(&mut hasher, "output_path", row.output_path.as_bytes());
        update_usize(&mut hasher, "input_count", row.input_drv_paths.len());
        for input in &row.input_drv_paths {
            update_field(&mut hasher, "input_drv", input.as_bytes());
        }
        update_bool(&mut hasher, "required", row.required);
    }
    update_usize(&mut hasher, "eval_error_count", eval_errors.len());
    for error in eval_errors {
        update_usize(&mut hasher, "err_attr_depth", error.attr_path.len());
        for segment in &error.attr_path {
            update_field(&mut hasher, "err_attr_segment", segment.as_bytes());
        }
        if let Some(system) = &error.system {
            update_field(&mut hasher, "err_system", system.as_bytes());
        } else {
            update_field(&mut hasher, "err_system", b"");
        }
        update_field(&mut hasher, "err_message", error.message.as_bytes());
        update_bool(&mut hasher, "err_fatal", error.fatal);
        update_bool(&mut hasher, "err_required", error.required);
    }
    update_usize(&mut hasher, "realization_count", realizations.len());
    for (key, node) in realizations {
        update_field(&mut hasher, "real_drv", key.drv_path.as_bytes());
        update_field(&mut hasher, "real_output", key.output_name.as_bytes());
        update_field(&mut hasher, "real_system", node.system.as_bytes());
        update_field(&mut hasher, "real_path", node.output_path.as_bytes());
        update_bool(&mut hasher, "real_required", node.required);
        update_usize(&mut hasher, "real_alias_count", node.aliases.len());
        for alias in &node.aliases {
            update_usize(&mut hasher, "alias_depth", alias.attr_path.len());
            for segment in &alias.attr_path {
                update_field(&mut hasher, "alias_segment", segment.as_bytes());
            }
            update_field(&mut hasher, "alias_system", alias.system.as_bytes());
            update_bool(&mut hasher, "alias_required", alias.required);
        }
    }
    ContentId::from_blake3_hex(hasher.finalize().to_hex().to_string())
        .unwrap_or_else(|_| unreachable!())
}

const fn default_true() -> bool {
    true
}

pub(crate) fn is_valid_nix_store_path(path: &str) -> bool {
    let Some(rest) = path.strip_prefix(NIX_STORE_PREFIX) else {
        return false;
    };
    !rest.is_empty()
        && path.len() <= MAX_STORE_PATH_BYTES
        && !rest.contains('/')
        && !rest.contains("..")
        && rest.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'+' | b'?')
        })
}

pub(crate) fn is_valid_drv_path(path: &str) -> bool {
    is_valid_nix_store_path(path) && path.ends_with(DRV_SUFFIX)
}

pub(crate) fn is_valid_output_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_OUTPUT_NAME_BYTES
        && name
            .as_bytes()
            .first()
            .is_some_and(|byte| byte.is_ascii_lowercase())
        && name.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        })
}

pub(crate) fn is_valid_system_token(system: &str) -> bool {
    !system.is_empty()
        && system.len() <= MAX_SYSTEM_BYTES
        && system
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        && system.contains('-')
}

pub(crate) fn is_valid_sha256_hex(value: &str) -> bool {
    value.len() == SHA256_HEX_BYTES
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}
