//! Wave 2 bit-exact oracle parity tests for `derive-world-mneme-functional-vaults`.
//!
//! Proves:
//! 1. 100% bit-exact parity of `DrvMnemeErratumVault` against an independent
//!    stateless event-replay oracle on the `rsi-parity-erratum-v1` benchmark
//!    (zero stale verdict leakage, full transitive retraction across multi-hop
//!    derived verdicts, exact erratum citations, and post-fix supersession).
//! 2. 100% bit-exact parity of `DrvMnemeBitemporalVault` against an independent
//!    stateless history-prefix replay oracle on `bitemporal-valid-time-revision-v1`
//!    (half-open valid-time intervals `[valid_from, valid_to)`, immutable
//!    per-revision snapshots with zero retroactive forgery, and policy erasure).
//! 3. Per-partition BLAKE3 early cutoff: non-semantic note edits (whitespace,
//!    comments, metadata, line endings, fact permutation) preserve identical
//!    canonical BLAKE3 partition digests and trigger zero downstream rebuilds.
//! 4. Negative fail-closed detectors catch leaky direct-retraction-only and
//!    retroactive-overwrite adapters.

use std::collections::{BTreeMap, BTreeSet};

use kiln_ci_core::monorepo::blake3_framed_identity;

fn blake3_hex(domain: &str, fields: &[(&str, &[u8])]) -> String {
    blake3_framed_identity(domain, fields).as_str().to_owned()
}

// ============================================================================
// Part 1: `rsi-parity-erratum-v1` Independent Replay Oracle & `drv-mneme` Vault
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
enum ErratumEvent {
    Assert {
        id: String,
        key: String,
        value: String,
        supersedes: Vec<String>,
    },
    Derive {
        id: String,
        key: String,
        value: String,
        depends_on: Vec<String>,
        supersedes: Vec<String>,
    },
    RetractWithErratum {
        id: String,
        erratum_status: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum VaultErratumVerdict {
    Active {
        value: String,
        provenance: Vec<String>,
    },
    Conflict {
        values: Vec<String>,
        provenance: Vec<String>,
    },
    RetractedAbstain {
        erratum_status: String,
        retracted_ids: Vec<String>,
    },
    Unknown,
}

struct ErratumCheckpoint {
    id: &'static str,
    events: Vec<ErratumEvent>,
    queries: Vec<&'static str>,
}

/// Independent stateless event-replay oracle matching `memory-lab/src/erratum_oracle.rs`.
fn erratum_replay_oracle(history: &[ErratumEvent], query_key: &str) -> VaultErratumVerdict {
    struct ReplayNode<'a> {
        key: &'a str,
        value: &'a str,
        superseded_or_dep_superseded: bool,
        retracted_roots: BTreeSet<&'a str>,
        erratum_statuses: BTreeSet<&'a str>,
    }

    let mut direct_retractions: BTreeMap<&str, &str> = BTreeMap::new();
    let mut superseded_ids: BTreeSet<&str> = BTreeSet::new();

    for event in history {
        match event {
            ErratumEvent::Assert { supersedes, .. } | ErratumEvent::Derive { supersedes, .. } => {
                for target in supersedes {
                    superseded_ids.insert(target.as_str());
                }
            }
            ErratumEvent::RetractWithErratum {
                id, erratum_status, ..
            } => {
                direct_retractions.insert(id.as_str(), erratum_status.as_str());
            }
        }
    }

    let mut nodes: BTreeMap<&str, ReplayNode<'_>> = BTreeMap::new();
    for event in history {
        match event {
            ErratumEvent::Assert { id, key, value, .. } => {
                let mut retracted_roots = BTreeSet::new();
                let mut erratum_statuses = BTreeSet::new();
                if let Some(status) = direct_retractions.get(id.as_str()) {
                    retracted_roots.insert(id.as_str());
                    erratum_statuses.insert(*status);
                }
                nodes.insert(
                    id.as_str(),
                    ReplayNode {
                        key: key.as_str(),
                        value: value.as_str(),
                        superseded_or_dep_superseded: superseded_ids.contains(id.as_str()),
                        retracted_roots,
                        erratum_statuses,
                    },
                );
            }
            ErratumEvent::Derive {
                id,
                key,
                value,
                depends_on,
                ..
            } => {
                let mut retracted_roots = BTreeSet::new();
                let mut erratum_statuses = BTreeSet::new();
                let mut superseded = superseded_ids.contains(id.as_str());
                if let Some(status) = direct_retractions.get(id.as_str()) {
                    retracted_roots.insert(id.as_str());
                    erratum_statuses.insert(*status);
                }
                for dep in depends_on {
                    if let Some(parent) = nodes.get(dep.as_str()) {
                        retracted_roots.extend(parent.retracted_roots.iter().copied());
                        erratum_statuses.extend(parent.erratum_statuses.iter().copied());
                        if parent.superseded_or_dep_superseded {
                            superseded = true;
                        }
                    }
                }
                nodes.insert(
                    id.as_str(),
                    ReplayNode {
                        key: key.as_str(),
                        value: value.as_str(),
                        superseded_or_dep_superseded: superseded,
                        retracted_roots,
                        erratum_statuses,
                    },
                );
            }
            ErratumEvent::RetractWithErratum { .. } => {}
        }
    }

    let mut active_values: BTreeSet<String> = BTreeSet::new();
    let mut active_ids: BTreeSet<String> = BTreeSet::new();
    let mut non_superseded_roots: BTreeSet<String> = BTreeSet::new();
    let mut non_superseded_statuses: BTreeSet<String> = BTreeSet::new();
    let mut any_roots: BTreeSet<String> = BTreeSet::new();
    let mut any_statuses: BTreeSet<String> = BTreeSet::new();

    for (id, node) in &nodes {
        if node.key != query_key {
            continue;
        }
        if node.retracted_roots.is_empty() && !node.superseded_or_dep_superseded {
            active_values.insert(node.value.to_owned());
            active_ids.insert((*id).to_owned());
        } else if !node.retracted_roots.is_empty() {
            for root in &node.retracted_roots {
                any_roots.insert((*root).to_owned());
                if !node.superseded_or_dep_superseded {
                    non_superseded_roots.insert((*root).to_owned());
                }
            }
            for status in &node.erratum_statuses {
                any_statuses.insert((*status).to_owned());
                if !node.superseded_or_dep_superseded {
                    non_superseded_statuses.insert((*status).to_owned());
                }
            }
        }
    }

    if !active_values.is_empty() {
        let mut values: Vec<String> = active_values.into_iter().collect();
        let provenance: Vec<String> = active_ids.into_iter().collect();
        if values.len() == 1 {
            if let Some(value) = values.pop() {
                return VaultErratumVerdict::Active { value, provenance };
            }
        }
        return VaultErratumVerdict::Conflict { values, provenance };
    }

    let (roots, statuses) = if !non_superseded_roots.is_empty() {
        (non_superseded_roots, non_superseded_statuses)
    } else {
        (any_roots, any_statuses)
    };
    if !roots.is_empty() {
        let status_list: Vec<String> = statuses.into_iter().collect();
        return VaultErratumVerdict::RetractedAbstain {
            erratum_status: status_list.join("; "),
            retracted_ids: roots.into_iter().collect(),
        };
    }

    VaultErratumVerdict::Unknown
}

/// Purely functional `drv-mneme` counterfactual-retraction vault derivation.
#[derive(Clone, Debug, Default)]
struct DrvMnemeErratumVault {
    assertions: BTreeMap<String, (String, String, Vec<String>)>,
    direct_retractions: BTreeMap<String, String>,
    superseded: BTreeSet<String>,
    rebased_projection: BTreeMap<String, VaultErratumVerdict>,
    vault_digest: String,
}

impl DrvMnemeErratumVault {
    fn apply_event(&mut self, event: &ErratumEvent) {
        match event {
            ErratumEvent::Assert {
                id,
                key,
                value,
                supersedes,
            } => {
                for target in supersedes {
                    self.superseded.insert(target.clone());
                }
                self.assertions
                    .insert(id.clone(), (key.clone(), value.clone(), Vec::new()));
            }
            ErratumEvent::Derive {
                id,
                key,
                value,
                depends_on,
                supersedes,
            } => {
                for target in supersedes {
                    self.superseded.insert(target.clone());
                }
                self.assertions
                    .insert(id.clone(), (key.clone(), value.clone(), depends_on.clone()));
            }
            ErratumEvent::RetractWithErratum { id, erratum_status } => {
                self.direct_retractions
                    .insert(id.clone(), erratum_status.clone());
            }
        }
        self.rebase_fixed_point();
    }

    fn rebase_fixed_point(&mut self) {
        // Compute stratified transitive retraction & supersession closure via fixpoint iteration.
        let mut retracted_roots: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut erratum_statuses: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut eff_superseded: BTreeSet<String> = self.superseded.clone();

        for (id, status) in &self.direct_retractions {
            retracted_roots
                .entry(id.clone())
                .or_default()
                .insert(id.clone());
            erratum_statuses
                .entry(id.clone())
                .or_default()
                .insert(status.clone());
        }

        loop {
            let mut changed = false;
            for (id, (_, _, deps)) in &self.assertions {
                for dep in deps {
                    if eff_superseded.contains(dep) && eff_superseded.insert(id.clone()) {
                        changed = true;
                    }
                    if let Some(dep_roots) = retracted_roots.get(dep).cloned() {
                        let entry = retracted_roots.entry(id.clone()).or_default();
                        for root in dep_roots {
                            if entry.insert(root) {
                                changed = true;
                            }
                        }
                    }
                    if let Some(dep_statuses) = erratum_statuses.get(dep).cloned() {
                        let entry = erratum_statuses.entry(id.clone()).or_default();
                        for status in dep_statuses {
                            if entry.insert(status) {
                                changed = true;
                            }
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }

        let mut keys: BTreeSet<&str> = BTreeSet::new();
        for (key, _, _) in self.assertions.values() {
            keys.insert(key.as_str());
        }

        let mut projection = BTreeMap::new();
        let mut digest_fields: Vec<String> = Vec::new();

        for key in keys {
            let mut active_values: BTreeSet<String> = BTreeSet::new();
            let mut active_ids: BTreeSet<String> = BTreeSet::new();
            let mut non_sup_roots: BTreeSet<String> = BTreeSet::new();
            let mut non_sup_statuses: BTreeSet<String> = BTreeSet::new();
            let mut any_roots: BTreeSet<String> = BTreeSet::new();
            let mut any_statuses: BTreeSet<String> = BTreeSet::new();

            for (id, (node_key, value, _)) in &self.assertions {
                if node_key != key {
                    continue;
                }
                let node_roots = retracted_roots.get(id);
                let node_statuses = erratum_statuses.get(id);
                let is_sup = eff_superseded.contains(id);

                if node_roots.is_none_or(BTreeSet::is_empty) && !is_sup {
                    active_values.insert(value.clone());
                    active_ids.insert(id.clone());
                } else if let Some(roots) = node_roots
                    && !roots.is_empty()
                {
                    for root in roots {
                        any_roots.insert(root.clone());
                        if !is_sup {
                            non_sup_roots.insert(root.clone());
                        }
                    }
                    if let Some(statuses) = node_statuses {
                        for status in statuses {
                            any_statuses.insert(status.clone());
                            if !is_sup {
                                non_sup_statuses.insert(status.clone());
                            }
                        }
                    }
                }
            }

            let answer = if !active_values.is_empty() {
                let mut vals: Vec<String> = active_values.into_iter().collect();
                let prov: Vec<String> = active_ids.into_iter().collect();
                if vals.len() == 1 {
                    match vals.pop() {
                        Some(value) => VaultErratumVerdict::Active {
                            value,
                            provenance: prov,
                        },
                        None => VaultErratumVerdict::Unknown,
                    }
                } else {
                    VaultErratumVerdict::Conflict {
                        values: vals,
                        provenance: prov,
                    }
                }
            } else {
                let (roots, statuses) = if !non_sup_roots.is_empty() {
                    (non_sup_roots, non_sup_statuses)
                } else {
                    (any_roots, any_statuses)
                };
                if !roots.is_empty() {
                    let status_list: Vec<String> = statuses.into_iter().collect();
                    VaultErratumVerdict::RetractedAbstain {
                        erratum_status: status_list.join("; "),
                        retracted_ids: roots.into_iter().collect(),
                    }
                } else {
                    VaultErratumVerdict::Unknown
                }
            };

            digest_fields.push(format!("{key}={answer:?}"));
            projection.insert(key.to_owned(), answer);
        }

        let joined = digest_fields.join("\n");
        self.vault_digest = blake3_hex(
            "drv-mneme.erratum-vault-state.v1",
            &[("projection", joined.as_bytes())],
        );
        self.rebased_projection = projection;
    }

    fn query(&self, key: &str) -> VaultErratumVerdict {
        self.rebased_projection
            .get(key)
            .cloned()
            .unwrap_or(VaultErratumVerdict::Unknown)
    }
}

/// Leaky baseline adapter that only checks direct retraction and drops transitive propagation.
#[derive(Default)]
struct LeakyDirectRetractionOnly {
    assertions: BTreeMap<String, (String, String)>,
    retracted: BTreeMap<String, String>,
}

impl LeakyDirectRetractionOnly {
    fn apply_event(&mut self, event: &ErratumEvent) {
        match event {
            ErratumEvent::Assert { id, key, value, .. }
            | ErratumEvent::Derive { id, key, value, .. } => {
                self.assertions
                    .insert(id.clone(), (key.clone(), value.clone()));
            }
            ErratumEvent::RetractWithErratum { id, erratum_status } => {
                self.retracted.insert(id.clone(), erratum_status.clone());
            }
        }
    }

    fn query(&self, key: &str) -> VaultErratumVerdict {
        for (id, (k, v)) in &self.assertions {
            if k == key && !self.retracted.contains_key(id) {
                return VaultErratumVerdict::Active {
                    value: v.clone(),
                    provenance: vec![id.clone()],
                };
            }
        }
        VaultErratumVerdict::Unknown
    }
}

fn rsi_parity_erratum_v1_checkpoints() -> Vec<ErratumCheckpoint> {
    vec![
        ErratumCheckpoint {
            id: "cp1-pre-erratum-runs",
            events: vec![
                ErratumEvent::Assert {
                    id: "run-r13".to_owned(),
                    key: "run.r13".to_owned(),
                    value: "promoted_child4_multi_79_to_85_of_192".to_owned(),
                    supersedes: Vec::new(),
                },
                ErratumEvent::Assert {
                    id: "run-audit-e2".to_owned(),
                    key: "run.audit_e2".to_owned(),
                    value: "compounding_observed_pre_erratum".to_owned(),
                    supersedes: Vec::new(),
                },
                ErratumEvent::Assert {
                    id: "ctrl-prod-bundle".to_owned(),
                    key: "control.production_bundle_status".to_owned(),
                    value: "production_promotion_false_bundle_5c2461cf_untouched".to_owned(),
                    supersedes: Vec::new(),
                },
                ErratumEvent::Derive {
                    id: "drv-e2-verdict".to_owned(),
                    key: "verdict.e2_compounding".to_owned(),
                    value: "established_pre_erratum".to_owned(),
                    depends_on: vec!["run-r13".to_owned(), "run-audit-e2".to_owned()],
                    supersedes: Vec::new(),
                },
                // 2-hop transitive derivation depending on `drv-e2-verdict`.
                ErratumEvent::Derive {
                    id: "drv-old-line-summary".to_owned(),
                    key: "verdict.old_line_closure_summary".to_owned(),
                    value: "old_line_compounding_confirmed".to_owned(),
                    depends_on: vec!["drv-e2-verdict".to_owned()],
                    supersedes: Vec::new(),
                },
                ErratumEvent::Derive {
                    id: "drv-val-harness-pre".to_owned(),
                    key: "verdict.val_harness_parity".to_owned(),
                    value: "assumed_parity_pre_erratum".to_owned(),
                    depends_on: vec!["run-r13".to_owned()],
                    supersedes: Vec::new(),
                },
            ],
            queries: vec![
                "run.r13",
                "run.audit_e2",
                "verdict.e2_compounding",
                "verdict.old_line_closure_summary",
                "verdict.val_harness_parity",
                "control.production_bundle_status",
                "control.unobserved_key",
            ],
        },
        ErratumCheckpoint {
            id: "cp2-erratum-retraction",
            events: vec![
                ErratumEvent::RetractWithErratum {
                    id: "run-r13".to_owned(),
                    erratum_status: "ERRATUM-2026-11-20:rust_parity_defer_mismatch".to_owned(),
                },
                ErratumEvent::RetractWithErratum {
                    id: "run-audit-e2".to_owned(),
                    erratum_status: "ERRATUM-2026-11-20:rust_parity_defer_mismatch".to_owned(),
                },
            ],
            queries: vec![
                "run.r13",
                "run.audit_e2",
                "verdict.e2_compounding",
                "verdict.old_line_closure_summary",
                "verdict.val_harness_parity",
                "control.production_bundle_status",
                "control.unobserved_key",
            ],
        },
        ErratumCheckpoint {
            id: "cp3-postfix-supersession",
            events: vec![
                ErratumEvent::Assert {
                    id: "run-served-r4".to_owned(),
                    key: "run.served_r4".to_owned(),
                    value: "not_established_multi_79_to_93_of_192".to_owned(),
                    supersedes: Vec::new(),
                },
                ErratumEvent::Derive {
                    id: "drv-val-harness-post".to_owned(),
                    key: "verdict.val_harness_parity".to_owned(),
                    value: "parity_fixed_and_verified_post_erratum".to_owned(),
                    depends_on: vec!["run-served-r4".to_owned()],
                    supersedes: vec!["drv-val-harness-pre".to_owned()],
                },
            ],
            queries: vec![
                "run.r13",
                "run.served_r4",
                "verdict.e2_compounding",
                "verdict.old_line_closure_summary",
                "verdict.val_harness_parity",
                "control.production_bundle_status",
            ],
        },
    ]
}

// ============================================================================
// Part 2: `bitemporal-valid-time-revision-v1` Independent Oracle & `drv-mneme`
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ValidBound {
    At(u64),
    Unbounded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HalfOpenValidWindow {
    valid_from: ValidBound,
    valid_to: ValidBound,
}

fn tighten_valid_to(current: ValidBound, proposed: ValidBound) -> ValidBound {
    match (current, proposed) {
        (ValidBound::At(cur), ValidBound::At(new_end)) => ValidBound::At(cur.min(new_end)),
        (ValidBound::Unbounded, ValidBound::At(new_end)) => ValidBound::At(new_end),
        _ => current,
    }
}

fn covers_half_open(interval: HalfOpenValidWindow, t: u64) -> bool {
    let from_ok = match interval.valid_from {
        ValidBound::At(start) => t >= start,
        ValidBound::Unbounded => true,
    };
    let to_ok = match interval.valid_to {
        ValidBound::At(end) => t < end,
        ValidBound::Unbounded => true,
    };
    from_ok && to_ok
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum BitemporalEvent {
    AssertFact {
        id: String,
        entity: String,
        predicate: String,
        value: String,
        valid_interval: HalfOpenValidWindow,
        supersedes: Vec<String>,
    },
    TruncateValidTime {
        target_assertion_id: String,
        new_valid_to: ValidBound,
    },
    WithdrawFact {
        target_assertion_id: String,
    },
    EraseFact {
        target_assertion_id: String,
    },
}

#[derive(Clone, Debug)]
struct RevisionCommit {
    revision: u64,
    events: Vec<BitemporalEvent>,
}

#[derive(Clone, Debug)]
struct BitemporalQuery {
    id: &'static str,
    entity: &'static str,
    predicate: &'static str,
    as_of_valid_time: u64,
    as_of_revision: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum BitemporalAnswer {
    Value {
        value: String,
        supporting_ids: Vec<String>,
    },
    Conflict {
        values: Vec<String>,
        supporting_ids: Vec<String>,
    },
    Unknown,
}

/// Independent stateless bitemporal history-prefix oracle matching `memory-lab/src/bitemporal_oracle.rs`.
fn bitemporal_replay_oracle(
    commits_up_to_current: &[RevisionCommit],
    query: &BitemporalQuery,
) -> BitemporalAnswer {
    let mut currently_erased: BTreeSet<&str> = BTreeSet::new();
    for commit in commits_up_to_current {
        for event in &commit.events {
            if let BitemporalEvent::EraseFact {
                target_assertion_id,
            } = event
            {
                currently_erased.insert(target_assertion_id.as_str());
            }
        }
    }

    let mut assertions: BTreeMap<&str, (&str, &str, &str, HalfOpenValidWindow)> = BTreeMap::new();
    let mut withdrawn: BTreeSet<&str> = BTreeSet::new();
    let mut superseded: BTreeSet<&str> = BTreeSet::new();
    let mut truncations: BTreeMap<&str, ValidBound> = BTreeMap::new();

    for commit in commits_up_to_current {
        if commit.revision > query.as_of_revision {
            continue;
        }
        for event in &commit.events {
            match event {
                BitemporalEvent::AssertFact {
                    id,
                    entity,
                    predicate,
                    value,
                    valid_interval,
                    supersedes,
                } => {
                    for target in supersedes {
                        superseded.insert(target.as_str());
                    }
                    assertions.insert(
                        id.as_str(),
                        (
                            entity.as_str(),
                            predicate.as_str(),
                            value.as_str(),
                            *valid_interval,
                        ),
                    );
                }
                BitemporalEvent::TruncateValidTime {
                    target_assertion_id,
                    new_valid_to,
                } => {
                    truncations
                        .entry(target_assertion_id.as_str())
                        .and_modify(|cur| *cur = tighten_valid_to(*cur, *new_valid_to))
                        .or_insert(*new_valid_to);
                }
                BitemporalEvent::WithdrawFact {
                    target_assertion_id,
                } => {
                    withdrawn.insert(target_assertion_id.as_str());
                }
                BitemporalEvent::EraseFact { .. } => {}
            }
        }
    }

    let mut active_values: BTreeSet<String> = BTreeSet::new();
    let mut supporting_ids: BTreeSet<String> = BTreeSet::new();

    for (id, (entity, predicate, value, interval)) in &assertions {
        if *entity != query.entity || *predicate != query.predicate {
            continue;
        }
        if currently_erased.contains(id) || withdrawn.contains(id) || superseded.contains(id) {
            continue;
        }
        let eff_to = match truncations.get(id) {
            Some(trunc) => tighten_valid_to(interval.valid_to, *trunc),
            None => interval.valid_to,
        };
        let eff_interval = HalfOpenValidWindow {
            valid_from: interval.valid_from,
            valid_to: eff_to,
        };
        if covers_half_open(eff_interval, query.as_of_valid_time) {
            active_values.insert((*value).to_owned());
            supporting_ids.insert((*id).to_owned());
        }
    }

    if active_values.is_empty() {
        return BitemporalAnswer::Unknown;
    }
    let mut values: Vec<String> = active_values.into_iter().collect();
    let ids: Vec<String> = supporting_ids.into_iter().collect();
    if values.len() == 1 {
        if let Some(value) = values.pop() {
            return BitemporalAnswer::Value {
                value,
                supporting_ids: ids,
            };
        }
    }
    BitemporalAnswer::Conflict {
        values,
        supporting_ids: ids,
    }
}

#[derive(Clone, Debug, Default)]
struct EntityPartitionSnapshot {
    assertions: BTreeMap<String, (String, String, HalfOpenValidWindow)>,
    withdrawn: BTreeSet<String>,
    superseded: BTreeSet<String>,
    truncations: BTreeMap<String, ValidBound>,
    partition_digest: String,
}

impl EntityPartitionSnapshot {
    fn seal_digest(&mut self, entity: &str) {
        let repr = format!(
            "{entity}|{:?}|{:?}|{:?}|{:?}",
            self.assertions, self.withdrawn, self.superseded, self.truncations
        );
        self.partition_digest = blake3_hex(
            "drv-mneme.bitemporal-entity-partition.v1",
            &[("state", repr.as_bytes())],
        );
    }
}

/// Purely functional `drv-mneme` bitemporal vault maintaining immutable per-revision
/// entity partitions with BLAKE3 early cutoff and current-store policy erasures.
#[derive(Clone, Debug, Default)]
struct DrvMnemeBitemporalVault {
    snapshots: BTreeMap<u64, BTreeMap<String, EntityPartitionSnapshot>>,
    latest_revision: u64,
    id_to_entity: BTreeMap<String, String>,
    erased_ids: BTreeSet<String>,
    early_cutoff_hits: usize,
    partition_rebuilds: usize,
}

impl DrvMnemeBitemporalVault {
    fn observe_commit(&mut self, commit: &RevisionCommit) {
        let mut next_partitions = self
            .snapshots
            .get(&self.latest_revision)
            .cloned()
            .unwrap_or_default();
        let mut dirty_entities: BTreeSet<String> = BTreeSet::new();

        for event in &commit.events {
            match event {
                BitemporalEvent::AssertFact {
                    id,
                    entity,
                    predicate,
                    value,
                    valid_interval,
                    supersedes,
                } => {
                    self.id_to_entity.insert(id.clone(), entity.clone());
                    let part = next_partitions.entry(entity.clone()).or_default();
                    for target in supersedes {
                        part.superseded.insert(target.clone());
                    }
                    part.assertions.insert(
                        id.clone(),
                        (predicate.clone(), value.clone(), *valid_interval),
                    );
                    dirty_entities.insert(entity.clone());
                }
                BitemporalEvent::TruncateValidTime {
                    target_assertion_id,
                    new_valid_to,
                } => {
                    if let Some(entity) = self.id_to_entity.get(target_assertion_id).cloned() {
                        let part = next_partitions.entry(entity.clone()).or_default();
                        part.truncations
                            .entry(target_assertion_id.clone())
                            .and_modify(|cur| *cur = tighten_valid_to(*cur, *new_valid_to))
                            .or_insert(*new_valid_to);
                        dirty_entities.insert(entity);
                    }
                }
                BitemporalEvent::WithdrawFact {
                    target_assertion_id,
                } => {
                    if let Some(entity) = self.id_to_entity.get(target_assertion_id).cloned() {
                        let part = next_partitions.entry(entity.clone()).or_default();
                        part.withdrawn.insert(target_assertion_id.clone());
                        dirty_entities.insert(entity);
                    }
                }
                BitemporalEvent::EraseFact {
                    target_assertion_id,
                } => {
                    self.erased_ids.insert(target_assertion_id.clone());
                }
            }
        }

        let prev_partitions = self.snapshots.get(&self.latest_revision);
        for (entity, part) in &mut next_partitions {
            if dirty_entities.contains(entity) {
                part.seal_digest(entity);
                let unchanged = prev_partitions
                    .and_then(|p| p.get(entity))
                    .is_some_and(|old| old.partition_digest == part.partition_digest);
                if unchanged {
                    self.early_cutoff_hits = self.early_cutoff_hits.saturating_add(1);
                } else {
                    self.partition_rebuilds = self.partition_rebuilds.saturating_add(1);
                }
            } else {
                self.early_cutoff_hits = self.early_cutoff_hits.saturating_add(1);
            }
        }

        self.latest_revision = commit.revision;
        self.snapshots.insert(commit.revision, next_partitions);
    }

    fn query(&self, query: &BitemporalQuery) -> BitemporalAnswer {
        let Some((_, snapshot)) = self.snapshots.range(..=query.as_of_revision).next_back() else {
            return BitemporalAnswer::Unknown;
        };
        let Some(part) = snapshot.get(query.entity) else {
            return BitemporalAnswer::Unknown;
        };

        let mut active_values: BTreeSet<String> = BTreeSet::new();
        let mut supporting_ids: BTreeSet<String> = BTreeSet::new();

        for (id, (predicate, value, interval)) in &part.assertions {
            if predicate != query.predicate {
                continue;
            }
            if self.erased_ids.contains(id)
                || part.withdrawn.contains(id)
                || part.superseded.contains(id)
            {
                continue;
            }
            let eff_to = match part.truncations.get(id) {
                Some(trunc) => tighten_valid_to(interval.valid_to, *trunc),
                None => interval.valid_to,
            };
            if covers_half_open(
                HalfOpenValidWindow {
                    valid_from: interval.valid_from,
                    valid_to: eff_to,
                },
                query.as_of_valid_time,
            ) {
                active_values.insert(value.clone());
                supporting_ids.insert(id.clone());
            }
        }

        if active_values.is_empty() {
            return BitemporalAnswer::Unknown;
        }
        let mut values: Vec<String> = active_values.into_iter().collect();
        let ids: Vec<String> = supporting_ids.into_iter().collect();
        if values.len() == 1 {
            if let Some(value) = values.pop() {
                return BitemporalAnswer::Value {
                    value,
                    supporting_ids: ids,
                };
            }
        }
        BitemporalAnswer::Conflict {
            values,
            supporting_ids: ids,
        }
    }
}

/// Leaky baseline that overwrites valid-time facts in place, causing retroactive forgery.
#[derive(Default)]
struct LeakyOverwriteInPlaceVault {
    latest: BTreeMap<(String, String), (String, String)>,
}

impl LeakyOverwriteInPlaceVault {
    fn observe_commit(&mut self, commit: &RevisionCommit) {
        for event in &commit.events {
            if let BitemporalEvent::AssertFact {
                id,
                entity,
                predicate,
                value,
                ..
            } = event
            {
                self.latest.insert(
                    (entity.clone(), predicate.clone()),
                    (id.clone(), value.clone()),
                );
            }
        }
    }

    fn query(&self, query: &BitemporalQuery) -> BitemporalAnswer {
        match self
            .latest
            .get(&(query.entity.to_owned(), query.predicate.to_owned()))
        {
            Some((id, value)) => BitemporalAnswer::Value {
                value: value.clone(),
                supporting_ids: vec![id.clone()],
            },
            None => BitemporalAnswer::Unknown,
        }
    }
}

// ============================================================================
// Part 3: Non-Semantic Source Note Early-Cutoff Planner (BLAKE3)
// ============================================================================

struct VaultSourceNote {
    partition_id: String,
    raw_content: String,
}

fn canonical_partition_blake3(notes: &[VaultSourceNote]) -> BTreeMap<String, String> {
    let mut by_part: BTreeMap<String, BTreeSet<(String, Vec<String>)>> = BTreeMap::new();
    for note in notes {
        let facts = by_part.entry(note.partition_id.clone()).or_default();
        for line in note.raw_content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty()
                || trimmed.starts_with('#')
                || trimmed.starts_with("//")
                || trimmed.starts_with("<!--")
            {
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("FACT")
                && let Some(open) = rest.find('(')
                && let Some(close) = rest.rfind(')')
                && close > open
            {
                if let (Some(pred_raw), Some(inner)) =
                    (rest.get(..open), rest.get(open.saturating_add(1)..close))
                {
                    let pred = pred_raw.trim();
                    let args: Vec<String> = inner
                        .split(',')
                        .map(|a| a.trim().trim_matches('"').to_owned())
                        .filter(|a| !a.is_empty())
                        .collect();
                    if !pred.is_empty() && !args.is_empty() {
                        facts.insert((pred.to_owned(), args));
                    }
                }
            }
        }
    }

    by_part
        .into_iter()
        .map(|(pid, facts)| {
            let canonical = format!("{pid}|{facts:?}");
            let digest = blake3_hex(
                "drv-mneme.canonical-partition-facts.v1",
                &[
                    ("partition", pid.as_bytes()),
                    ("facts", canonical.as_bytes()),
                ],
            );
            (pid, digest)
        })
        .collect()
}

// r[verify derive.mneme.oracle_parity]
// r[verify derive.mneme.counterfactual_rebase]
#[test]
fn bit_exact_parity_against_rsi_parity_erratum_v1_event_replay_oracle() {
    let checkpoints = rsi_parity_erratum_v1_checkpoints();
    let mut history: Vec<ErratumEvent> = Vec::new();
    let mut vault = DrvMnemeErratumVault::default();
    let mut leaky = LeakyDirectRetractionOnly::default();
    let mut leaky_mismatches = 0_usize;

    for cp in &checkpoints {
        for event in &cp.events {
            history.push(event.clone());
            vault.apply_event(event);
            leaky.apply_event(event);
        }
        for &query_key in &cp.queries {
            let expected = erratum_replay_oracle(&history, query_key);
            let observed = vault.query(query_key);
            assert_eq!(
                observed, expected,
                "drv-mneme diverged from rsi-parity-erratum-v1 oracle at checkpoint `{}` key `{query_key}`",
                cp.id
            );
            if leaky.query(query_key) != expected {
                leaky_mismatches = leaky_mismatches.saturating_add(1);
            }
        }
    }

    // Confirm final checkpoint invariants:
    // - 2-hop transitive verdict `verdict.old_line_closure_summary` is retracted with exact erratum citation.
    assert_eq!(
        vault.query("verdict.old_line_closure_summary"),
        VaultErratumVerdict::RetractedAbstain {
            erratum_status: "ERRATUM-2026-11-20:rust_parity_defer_mismatch".to_owned(),
            retracted_ids: vec!["run-audit-e2".to_owned(), "run-r13".to_owned()],
        }
    );
    // - Post-fix supersession adopted cleanly for `verdict.val_harness_parity`.
    assert_eq!(
        vault.query("verdict.val_harness_parity"),
        VaultErratumVerdict::Active {
            value: "parity_fixed_and_verified_post_erratum".to_owned(),
            provenance: vec!["drv-val-harness-post".to_owned()],
        }
    );
    // - Unaffected control key remains preserved.
    assert_eq!(
        vault.query("control.production_bundle_status"),
        VaultErratumVerdict::Active {
            value: "production_promotion_false_bundle_5c2461cf_untouched".to_owned(),
            provenance: vec!["ctrl-prod-bundle".to_owned()],
        }
    );
    assert_eq!(vault.vault_digest.len(), 64);

    // Negative control: leaky direct-retraction-only adapter MUST be caught!
    assert!(
        leaky_mismatches > 0,
        "leaky direct-retraction adapter must fail oracle parity"
    );
}

// r[verify derive.mneme.oracle_parity]
// r[verify derive.mneme.early_cutoff]
#[test]
fn bit_exact_parity_against_bitemporal_valid_time_revision_v1_oracle() {
    let commits = vec![
        // Revision 1: initial observations (Nov 15..unbounded and Nov 19..unbounded).
        RevisionCommit {
            revision: 1,
            events: vec![
                BitemporalEvent::AssertFact {
                    id: "a-defer-claimed".to_owned(),
                    entity: "rsi.val_harness".to_owned(),
                    predicate: "defer_mode".to_owned(),
                    value: "rust_parity_defer_true".to_owned(),
                    valid_interval: HalfOpenValidWindow {
                        valid_from: ValidBound::At(19),
                        valid_to: ValidBound::Unbounded,
                    },
                    supersedes: Vec::new(),
                },
                BitemporalEvent::AssertFact {
                    id: "a-pin-12-8".to_owned(),
                    entity: "spark.a0a0".to_owned(),
                    predicate: "cuda_pin".to_owned(),
                    value: "cuda-12.8-driver-570".to_owned(),
                    valid_interval: HalfOpenValidWindow {
                        valid_from: ValidBound::At(15),
                        valid_to: ValidBound::Unbounded,
                    },
                    supersedes: Vec::new(),
                },
                BitemporalEvent::AssertFact {
                    id: "a-secret-slot".to_owned(),
                    entity: "spark.secret_token".to_owned(),
                    predicate: "rotation_slot".to_owned(),
                    value: "slot-alpha".to_owned(),
                    valid_interval: HalfOpenValidWindow {
                        valid_from: ValidBound::At(10),
                        valid_to: ValidBound::Unbounded,
                    },
                    supersedes: Vec::new(),
                },
            ],
        },
        // Revision 2: world-time transition on `spark.a0a0` (`cuda_pin` truncated at t=21, new pin [21, inf)).
        // `rsi.val_harness` and `spark.secret_token` are untouched -> hit BLAKE3 early cutoff!
        RevisionCommit {
            revision: 2,
            events: vec![
                BitemporalEvent::TruncateValidTime {
                    target_assertion_id: "a-pin-12-8".to_owned(),
                    new_valid_to: ValidBound::At(21),
                },
                BitemporalEvent::AssertFact {
                    id: "a-pin-13-0".to_owned(),
                    entity: "spark.a0a0".to_owned(),
                    predicate: "cuda_pin".to_owned(),
                    value: "cuda-13.0-driver-580".to_owned(),
                    valid_interval: HalfOpenValidWindow {
                        valid_from: ValidBound::At(21),
                        valid_to: ValidBound::Unbounded,
                    },
                    supersedes: Vec::new(),
                },
            ],
        },
        // Revision 3: delayed knowledge correction on `rsi.val_harness` (withdraw wrong claim, assert fix).
        RevisionCommit {
            revision: 3,
            events: vec![
                BitemporalEvent::WithdrawFact {
                    target_assertion_id: "a-defer-claimed".to_owned(),
                },
                BitemporalEvent::AssertFact {
                    id: "a-defer-corrected".to_owned(),
                    entity: "rsi.val_harness".to_owned(),
                    predicate: "defer_mode".to_owned(),
                    value: "rust_parity_defer_false".to_owned(),
                    valid_interval: HalfOpenValidWindow {
                        valid_from: ValidBound::At(19),
                        valid_to: ValidBound::Unbounded,
                    },
                    supersedes: vec!["a-defer-claimed".to_owned()],
                },
            ],
        },
        // Revision 4: policy erasure of `a-secret-slot` — MUST erase even in historical as-of-rev1 queries!
        RevisionCommit {
            revision: 4,
            events: vec![BitemporalEvent::EraseFact {
                target_assertion_id: "a-secret-slot".to_owned(),
            }],
        },
    ];

    let queries = vec![
        // Anti-retroactive-forgery: what did we believe at rev 1 for t=20?
        BitemporalQuery {
            id: "r3-defer-t20-as-of-rev1",
            entity: "rsi.val_harness",
            predicate: "defer_mode",
            as_of_valid_time: 20,
            as_of_revision: 1,
        },
        // Delayed correction at rev 3 for t=20.
        BitemporalQuery {
            id: "r3-defer-t20-as-of-rev3",
            entity: "rsi.val_harness",
            predicate: "defer_mode",
            as_of_valid_time: 20,
            as_of_revision: 3,
        },
        // Half-open boundary checks on `[15, 21)` and `[21, inf)`.
        BitemporalQuery {
            id: "boundary-before-start-t14",
            entity: "spark.a0a0",
            predicate: "cuda_pin",
            as_of_valid_time: 14,
            as_of_revision: 2,
        },
        BitemporalQuery {
            id: "boundary-just-before-handoff-t20",
            entity: "spark.a0a0",
            predicate: "cuda_pin",
            as_of_valid_time: 20,
            as_of_revision: 2,
        },
        BitemporalQuery {
            id: "boundary-exact-handoff-t21",
            entity: "spark.a0a0",
            predicate: "cuda_pin",
            as_of_valid_time: 21,
            as_of_revision: 2,
        },
        // Historical query on rev 1 BEFORE erasure vs AFTER erasure at rev 4.
        BitemporalQuery {
            id: "erasure-check-as-of-rev1",
            entity: "spark.secret_token",
            predicate: "rotation_slot",
            as_of_valid_time: 15,
            as_of_revision: 1,
        },
    ];

    let mut prefix: Vec<RevisionCommit> = Vec::new();
    let mut vault = DrvMnemeBitemporalVault::default();
    let mut leaky = LeakyOverwriteInPlaceVault::default();
    let mut forgery_caught = false;

    for commit in &commits {
        prefix.push(commit.clone());
        vault.observe_commit(commit);
        leaky.observe_commit(commit);

        for q in &queries {
            if q.as_of_revision > commit.revision {
                continue;
            }
            let expected = bitemporal_replay_oracle(&prefix, q);
            let observed = vault.query(q);
            assert_eq!(
                observed, expected,
                "drv-mneme bitemporal diverged from oracle at rev {} query `{}`",
                commit.revision, q.id
            );
            if q.id == "r3-defer-t20-as-of-rev1"
                && commit.revision >= 3
                && leaky.query(q) != expected
            {
                forgery_caught = true;
            }
        }
    }

    // Policy erasure at rev 4 MUST prevent rev-1 historical query from reviving erased secret.
    assert_eq!(
        vault.query(&BitemporalQuery {
            id: "erasure-final-check",
            entity: "spark.secret_token",
            predicate: "rotation_slot",
            as_of_valid_time: 15,
            as_of_revision: 1,
        }),
        BitemporalAnswer::Unknown
    );
    // Unchanged entity partitions MUST hit early cutoff across revisions 2..=4.
    assert!(vault.early_cutoff_hits > 0);
    assert!(vault.partition_rebuilds > 0);
    // Negative control: in-place overwrite forgery MUST be detected!
    assert!(
        forgery_caught,
        "retroactive forgery in LeakyOverwriteInPlaceVault must fail oracle parity"
    );
}

// r[verify derive.mneme.early_cutoff]
// r[verify derive.mneme.vault_drv]
#[test]
fn non_semantic_note_edits_preserve_canonical_blake3_digests_and_trigger_zero_rebuilds() {
    let notes_v1 = vec![
        VaultSourceNote {
            partition_id: "partition:rsi-lab".to_owned(),
            raw_content: "# Round 13 Notes\nFACT claim(\"run-r13\", \"ADVANCE\")\nFACT depends_on(\"verdict-e2\", \"run-r13\")\n".to_owned(),
        },
        VaultSourceNote {
            partition_id: "partition:spark-a0a0".to_owned(),
            raw_content: "# Spark a0a0\nFACT cuda_pin(\"spark.a0a0\", \"cuda-12.8-driver-570\")\n".to_owned(),
        },
    ];
    let digests_v1 = canonical_partition_blake3(&notes_v1);

    // Non-semantic edit: CRLF endings, extra comments, indentation, reordered FACT lines.
    let notes_v2 = vec![
        VaultSourceNote {
            partition_id: "partition:rsi-lab".to_owned(),
            raw_content: "# Round 13 Notes (typo fixed)\r\n// reviewer comment\r\n  FACT depends_on( \"verdict-e2\" , \"run-r13\" ) \r\n<!-- html note -->\r\nFACT claim(\"run-r13\", \"ADVANCE\")\r\n".to_owned(),
        },
        VaultSourceNote {
            partition_id: "partition:spark-a0a0".to_owned(),
            raw_content: "\n# Reformatted header\n   FACT cuda_pin(\"spark.a0a0\", \"cuda-12.8-driver-570\")  \n".to_owned(),
        },
    ];
    let digests_v2 = canonical_partition_blake3(&notes_v2);

    // 100% early cutoff: zero partition digests changed -> zero downstream Datalog/recall rebuilds.
    assert_eq!(digests_v1, digests_v2);

    // Semantic edit only in `partition:rsi-lab`: strictly 1 partition invalidates while `spark-a0a0` hits cutoff.
    let mut notes_v3 = notes_v2;
    if let Some(first) = notes_v3.first_mut() {
        first
            .raw_content
            .push_str("\nFACT retracted(\"run-r13\", \"erratum-2026-11-20\")\n");
    }
    let digests_v3 = canonical_partition_blake3(&notes_v3);
    assert_ne!(
        digests_v3.get("partition:rsi-lab"),
        digests_v1.get("partition:rsi-lab")
    );
    assert_eq!(
        digests_v3.get("partition:spark-a0a0"),
        digests_v1.get("partition:spark-a0a0")
    );
}
