//! Pure opt-in annotation drift readiness projection and saved-probe verifier.
//!
//! Consumes admitted Metabox records, reduced graphs, and span freshness from
//! `ambient_annotations` under an explicit `change` or `repository` scope.
//! Defaults to `off` when unconfigured, introducing zero reads or overhead.
//! Never executes probes or promotes annotations to authenticated review/proof.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::ambient_annotations::{
    classify_span_freshness, reduce_annotations, AmbientAnnotationsPolicy, AnnotationError,
    AnnotationKind, Freshness, ObservedSource, ParsedLog, Span,
};
use super::evidence::{blake3_hex, canonical_json};
use super::probe::{probe_declaration_hash, validate_probe_receipt};
use super::readiness::{readiness_cause, ReadinessCause};

pub const ANNOTATION_DRIFT_SCHEMA_V1: &str = "cairn.annotation-drift.v1";
pub const ANNOTATION_DRIFT_INPUT_DOMAIN_V1: &str = "cairn.annotation-drift-input.v1";
pub const ANNOTATION_DRIFT_PRODUCER_ID: &str = "cairn.annotation-drift.v1";

pub const DRIFT_NON_CLAIMS: [&str; 3] = [
    "An annotation drift projection summarizes declared local observations, not authenticated code review or correctness.",
    "An empty projection or passing probe establishes no review coverage, proof, or lifecycle completion.",
    "Revisit conditions are literal declared prompts, never evaluated predicates or proof triggers.",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnnotationDriftMode {
    Off,
    Advisory,
    Required,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnnotationDriftBlockPredicate {
    OpenBlocker,
    DriftedBlocker,
}

impl AnnotationDriftBlockPredicate {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::OpenBlocker => "open_blocker",
            Self::DriftedBlocker => "drifted_blocker",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnnotationDriftProfileConfig {
    pub mode: AnnotationDriftMode,
    #[serde(default)]
    pub block_on: Vec<AnnotationDriftBlockPredicate>,
}

impl AnnotationDriftProfileConfig {
    pub fn validate(&self) -> Result<(), AnnotationError> {
        match self.mode {
            AnnotationDriftMode::Off | AnnotationDriftMode::Advisory => {
                if !self.block_on.is_empty() {
                    return Err(AnnotationError::new(
                        "annotation_drift.policy.invalid_block_on",
                        "block_on predicates are not allowed in off or advisory mode",
                    ));
                }
            }
            AnnotationDriftMode::Required => {
                if self.block_on.is_empty() {
                    return Err(AnnotationError::new(
                        "annotation_drift.policy.empty_required_predicates",
                        "required mode must declare at least one block_on predicate",
                    ));
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnnotationDriftPolicy {
    pub version: u64,
    pub default_mode: AnnotationDriftMode,
    #[serde(default)]
    pub default_block_on: Vec<AnnotationDriftBlockPredicate>,
    #[serde(default)]
    pub profiles: BTreeMap<String, AnnotationDriftProfileConfig>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub logs: Vec<String>,
}

impl AnnotationDriftPolicy {
    pub fn default_off() -> Self {
        Self {
            version: 1,
            default_mode: AnnotationDriftMode::Off,
            default_block_on: Vec::new(),
            profiles: BTreeMap::new(),
            logs: Vec::new(),
        }
    }

    pub fn from_policy_value(policy_raw: &Value) -> Result<Self, AnnotationError> {
        let Some(section) = policy_raw.get("annotation_drift") else {
            return Ok(Self::default_off());
        };
        let policy: Self = serde_json::from_value(section.clone()).map_err(|error| {
            AnnotationError::new("annotation_drift.policy.invalid", error.to_string())
        })?;
        policy.validate()?;
        Ok(policy)
    }

    pub fn validate(&self) -> Result<(), AnnotationError> {
        if self.version != 1 {
            return Err(AnnotationError::new(
                "annotation_drift.policy.unsupported_version",
                format!(
                    "unsupported annotation_drift policy version {}",
                    self.version
                ),
            ));
        }
        AnnotationDriftProfileConfig {
            mode: self.default_mode,
            block_on: self.default_block_on.clone(),
        }
        .validate()?;
        for cfg in self.profiles.values() {
            cfg.validate()?;
        }
        for log in &self.logs {
            if log.trim().is_empty()
                || log.starts_with('/')
                || log.split('/').any(|seg| seg == "..")
            {
                return Err(AnnotationError::new(
                    "annotation_drift.policy.invalid_log_path",
                    format!("invalid configured annotation_drift log path `{log}`"),
                ));
            }
        }
        Ok(())
    }

    /// Look up drift configuration by workflow profile ID (not policy name).
    pub fn for_profile(&self, profile: Option<&str>) -> AnnotationDriftProfileConfig {
        if let Some(name) = profile.filter(|name| !name.is_empty()) {
            if let Some(cfg) = self.profiles.get(name) {
                return cfg.clone();
            }
        }
        AnnotationDriftProfileConfig {
            mode: self.default_mode,
            block_on: self.default_block_on.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AnnotationDriftSelector {
    Change {
        change: String,
        footprint_hash: String,
        registry_hash: String,
        trace_index_hash: String,
        selected_subjects: Vec<String>,
    },
    Repository {
        repository_label: String,
        allowed_roots: Vec<String>,
        exclusions: Vec<String>,
        selected_subjects: Vec<String>,
    },
}

impl AnnotationDriftSelector {
    pub fn subjects(&self) -> &[String] {
        match self {
            Self::Change {
                selected_subjects, ..
            }
            | Self::Repository {
                selected_subjects, ..
            } => selected_subjects,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogInventoryEntry {
    pub relative_path: String,
    pub exists: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blake3: Option<crate::verified::evidence::Blake3Hex>,
}

/// Exact path component comparison (never string prefix matching, so
/// `src/p.rs` never matches `src/p.rs.old`).
pub fn matches_exact_subject_components(candidate: &str, selected: &[String]) -> bool {
    let cand_parts: Vec<&str> = candidate.split('/').collect();
    selected.iter().any(|target| {
        let target_parts: Vec<&str> = target.split('/').collect();
        cand_parts == target_parts
    })
}

/// Derive exact repository-relative subjects for a change from its selected
/// requirement IDs joined against the registry and trace index links.
pub fn derive_change_scope_subjects(
    selected_requirements: &[String],
    registry_requirements: &BTreeSet<String>,
    trace_links: &[(String, String)], // (requirement_id, source_path)
    trace_index_fresh: bool,
) -> Result<Vec<String>, AnnotationError> {
    if !trace_index_fresh {
        return Err(AnnotationError::new(
            "annotation_drift.scope_unavailable",
            "trace index is stale or unavailable for selected change",
        ));
    }
    if selected_requirements.is_empty() {
        return Err(AnnotationError::new(
            "annotation_drift.scope_unavailable",
            "change footprint selects no requirements",
        ));
    }
    let mut subjects = BTreeSet::new();
    for req in selected_requirements {
        if req.trim().is_empty() {
            return Err(AnnotationError::new(
                "annotation_drift.scope_unavailable",
                "change footprint contains empty requirement ID",
            ));
        }
        if !registry_requirements.contains(req) {
            return Err(AnnotationError::new(
                "annotation_drift.scope_unavailable",
                format!("selected requirement `{req}` is missing from requirement registry"),
            ));
        }
        let mut found_link = false;
        for (link_req, path) in trace_links {
            if link_req == req {
                found_link = true;
                subjects.insert(path.clone());
            }
        }
        if !found_link {
            return Err(AnnotationError::new(
                "annotation_drift.scope_unavailable",
                format!("selected requirement `{req}` has no admitted trace-index path mapping"),
            ));
        }
    }
    Ok(subjects.into_iter().collect())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingReason {
    OpenBlocker,
    NeedsDecision,
    DriftedSpan,
    Alternative,
    Revisit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriftFindingRow {
    pub subject: String,
    pub metabox_id: String,
    pub thread_id: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub span: Option<Span>,
    pub freshness: Freshness,
    pub reasons: Vec<FindingReason>,
    pub revisit_condition_digests: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub revisit_conditions_escaped: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DriftCounts {
    pub open_tips_in_scope: usize,
    pub open_blockers: usize,
    pub needs_decision: usize,
    pub drifted_spans: usize,
    pub drifted_blockers: usize,
    pub alternatives: usize,
    pub revisit_prompts: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnotationDriftProjection {
    pub schema: String,
    pub selector: AnnotationDriftSelector,
    pub mode: AnnotationDriftMode,
    pub block_on: Vec<AnnotationDriftBlockPredicate>,
    pub input_hash: String,
    pub projection_hash: String,
    pub counts: DriftCounts,
    pub findings: Vec<DriftFindingRow>,
    pub blocking_ids: Vec<String>,
    pub passed: bool,
    pub non_claims: Vec<String>,
}

/// Bounded escaped diagnostic display for literal `revisit:` conditions.
pub fn bounded_escaped_text(raw: &str, max_bytes: usize) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        let escaped = match ch {
            '\n' => "\\n".to_string(),
            '\r' => "\\r".to_string(),
            '\t' => "\\t".to_string(),
            c if c.is_control() => format!("\\u{{{:x}}}", c as u32),
            c => c.to_string(),
        };
        if out.len() + escaped.len() > max_bytes {
            out.push_str("...");
            break;
        }
        out.push_str(&escaped);
    }
    out
}

pub struct DriftProjectionRequest<'a> {
    pub selector: &'a AnnotationDriftSelector,
    pub profile_cfg: &'a AnnotationDriftProfileConfig,
    pub inventory: &'a [LogInventoryEntry],
    pub parsed_logs: &'a [(&'a str, &'a ParsedLog)],
    pub sources: &'a BTreeMap<String, ObservedSource>,
    pub annotations_policy: &'a AmbientAnnotationsPolicy,
    pub observed_commits: &'a BTreeMap<String, bool>,
    pub include_local_revisit_text: bool,
}

pub fn project_annotation_drift(
    req: DriftProjectionRequest<'_>,
) -> Result<AnnotationDriftProjection, AnnotationError> {
    let DriftProjectionRequest {
        selector,
        profile_cfg,
        inventory,
        parsed_logs,
        sources,
        annotations_policy,
        observed_commits,
        include_local_revisit_text,
    } = req;
    profile_cfg.validate()?;

    let mut sorted_inventory = inventory.to_vec();
    sorted_inventory.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));

    // Reduce each admitted log and check for conflicting open/closed tip state across stores
    // for any in-scope record ID.
    let mut seen_tip_states: BTreeMap<String, (String, bool, Freshness)> = BTreeMap::new();
    let mut rows_by_key: BTreeMap<(String, String), DriftFindingRow> = BTreeMap::new();
    let mut subject_digests: BTreeMap<String, String> = BTreeMap::new();

    for subject in selector.subjects() {
        let digest_label = match sources.get(subject) {
            Some(ObservedSource::Available(text)) => blake3_hex(text.as_bytes()),
            Some(ObservedSource::Missing) | None => "missing".to_string(),
            Some(ObservedSource::Diagnostic(diag)) => {
                return Err(AnnotationError::new(
                    "annotation_drift.source_unreadable",
                    format!("source `{subject}` unreadable: {diag}"),
                ));
            }
        };
        subject_digests.insert(subject.clone(), digest_label);
    }

    let selected_subjects = selector.subjects();

    for (_log_path, parsed) in parsed_logs {
        let graph = reduce_annotations(parsed, annotations_policy, observed_commits)?;
        if !graph.fork_conflicts.is_empty() {
            return Err(AnnotationError::new(
                "annotation_drift.fork_conflict",
                "annotation log contains unresolved supersession fork conflict",
            ));
        }

        for (id, node) in &graph.nodes {
            if !matches_exact_subject_components(&node.record.subject, selected_subjects) {
                continue;
            }
            if node.tip_id != *id || node.annotation.kind == AnnotationKind::Resolve {
                continue;
            }
            let observed = sources
                .get(&node.record.subject)
                .unwrap_or(&ObservedSource::Missing);
            let freshness = classify_span_freshness(node.annotation.span.as_ref(), observed)?;

            if let Some((prev_subj, prev_open, prev_fresh)) = seen_tip_states.get(id) {
                if prev_subj != &node.record.subject
                    || *prev_open != node.open
                    || prev_fresh != &freshness
                {
                    return Err(AnnotationError::new(
                        "annotation_drift.store_conflict",
                        format!("conflicting state across selected stores for `{id}`"),
                    ));
                }
                continue;
            }
            seen_tip_states.insert(
                id.clone(),
                (node.record.subject.clone(), node.open, freshness.clone()),
            );

            // Closed/superseded records supply graph context only, never findings.
            if !node.open {
                continue;
            }

            let mut reasons = BTreeSet::new();
            if node.annotation.kind == AnnotationKind::Blocker {
                reasons.insert(FindingReason::OpenBlocker);
            }
            if node.needs_decision {
                reasons.insert(FindingReason::NeedsDecision);
            }
            if freshness == Freshness::Drifted {
                reasons.insert(FindingReason::DriftedSpan);
            }
            if node.annotation.kind == AnnotationKind::Alternative {
                reasons.insert(FindingReason::Alternative);
            }
            let revisit_digests: Vec<String> = node
                .annotation
                .parsed_tags
                .revisit
                .iter()
                .map(|c| blake3_hex(c.as_bytes()))
                .collect();
            if !revisit_digests.is_empty() {
                reasons.insert(FindingReason::Revisit);
            }

            let revisit_conditions_escaped = if include_local_revisit_text {
                node.annotation
                    .parsed_tags
                    .revisit
                    .iter()
                    .map(|c| bounded_escaped_text(c, 120))
                    .collect()
            } else {
                Vec::new()
            };

            rows_by_key.insert(
                (node.record.subject.clone(), id.clone()),
                DriftFindingRow {
                    subject: node.record.subject.clone(),
                    metabox_id: id.clone(),
                    thread_id: node.root_id.clone(),
                    kind: node.annotation.kind.as_str().to_string(),
                    span: node.annotation.span.clone(),
                    freshness,
                    reasons: reasons.into_iter().collect(),
                    revisit_condition_digests: revisit_digests,
                    revisit_conditions_escaped,
                },
            );
        }
    }

    let findings: Vec<DriftFindingRow> = rows_by_key.into_values().collect();
    let mut counts = DriftCounts {
        open_tips_in_scope: findings.len(),
        ..DriftCounts::default()
    };
    let mut blocking_ids = BTreeSet::new();

    for row in &findings {
        let is_open_blocker = row.reasons.contains(&FindingReason::OpenBlocker);
        let is_drifted = row.freshness == Freshness::Drifted;
        if is_open_blocker {
            counts.open_blockers += 1;
        }
        if row.reasons.contains(&FindingReason::NeedsDecision) {
            counts.needs_decision += 1;
        }
        if is_drifted {
            counts.drifted_spans += 1;
        }
        if is_open_blocker && is_drifted {
            counts.drifted_blockers += 1;
        }
        if row.reasons.contains(&FindingReason::Alternative) {
            counts.alternatives += 1;
        }
        if row.reasons.contains(&FindingReason::Revisit) {
            counts.revisit_prompts += 1;
        }

        if profile_cfg.mode == AnnotationDriftMode::Required {
            let matches_pred = profile_cfg.block_on.iter().any(|pred| match pred {
                AnnotationDriftBlockPredicate::OpenBlocker => is_open_blocker,
                AnnotationDriftBlockPredicate::DriftedBlocker => is_open_blocker && is_drifted,
            });
            if matches_pred {
                blocking_ids.insert(row.metabox_id.clone());
            }
        }
    }

    let blocking_ids: Vec<String> = blocking_ids.into_iter().collect();
    let passed = blocking_ids.is_empty();

    let input_material = json!({
        "selector": selector,
        "inventory": sorted_inventory,
        "subject_digests": subject_digests,
        "annotations_policy": annotations_policy,
        "observed_commits": observed_commits,
    });
    let mut input_preimage = Vec::from(ANNOTATION_DRIFT_INPUT_DOMAIN_V1.as_bytes());
    input_preimage.push(0);
    input_preimage.extend_from_slice(canonical_json(&input_material).as_bytes());
    let input_hash = blake3_hex(&input_preimage);

    let non_claims: Vec<String> = DRIFT_NON_CLAIMS.iter().map(|s| (*s).to_string()).collect();

    // Compact saved summary omits local raw/escaped revisit text and raw lines.
    let compact_findings: Vec<Value> = findings
        .iter()
        .map(|row| {
            json!({
                "subject": row.subject,
                "metabox_id": row.metabox_id,
                "thread_id": row.thread_id,
                "kind": row.kind,
                "span": row.span,
                "freshness": row.freshness,
                "reasons": row.reasons,
                "revisit_condition_digests": row.revisit_condition_digests,
            })
        })
        .collect();

    let proj_material = json!({
        "schema": ANNOTATION_DRIFT_SCHEMA_V1,
        "selector": selector,
        "mode": profile_cfg.mode,
        "block_on": profile_cfg.block_on,
        "input_hash": input_hash,
        "counts": counts,
        "findings": compact_findings,
        "blocking_ids": blocking_ids,
        "passed": passed,
        "non_claims": non_claims,
    });
    let mut proj_preimage = Vec::from(ANNOTATION_DRIFT_SCHEMA_V1.as_bytes());
    proj_preimage.push(0);
    proj_preimage.extend_from_slice(canonical_json(&proj_material).as_bytes());
    let projection_hash = blake3_hex(&proj_preimage);

    Ok(AnnotationDriftProjection {
        schema: ANNOTATION_DRIFT_SCHEMA_V1.to_string(),
        selector: selector.clone(),
        mode: profile_cfg.mode,
        block_on: profile_cfg.block_on.clone(),
        input_hash,
        projection_hash,
        counts,
        findings,
        blocking_ids,
        passed,
        non_claims,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedProbeRefreshAction {
    pub declaration_path: String,
    pub receipt_path: String,
    pub command: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnotationDriftVerification {
    pub mode: AnnotationDriftMode,
    pub status: String, // "off" | "pass" | "blocked" | "stale" | "unavailable"
    pub stale: bool,
    pub passed: bool,
    pub issues: Vec<String>,
    pub causes: Vec<ReadinessCause>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_action: Option<SavedProbeRefreshAction>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub projection: Option<AnnotationDriftProjection>,
}

impl AnnotationDriftVerification {
    pub fn off() -> Self {
        Self {
            mode: AnnotationDriftMode::Off,
            status: "off".to_string(),
            stale: false,
            passed: true,
            issues: Vec::new(),
            causes: Vec::new(),
            refresh_action: None,
            projection: None,
        }
    }
}

/// Verify a saved annotation-drift probe receipt against its declaration and a
/// freshly computed pure projection without executing any probe.
pub fn verify_saved_annotation_drift_receipt(
    profile_cfg: &AnnotationDriftProfileConfig,
    current_projection: Result<&AnnotationDriftProjection, &AnnotationError>,
    saved_declaration: Option<&Value>,
    saved_receipt: Option<&Value>,
    expected_policy_hash: &str,
    declaration_path: &str,
    receipt_path: &str,
) -> AnnotationDriftVerification {
    if profile_cfg.mode == AnnotationDriftMode::Off {
        return AnnotationDriftVerification::off();
    }

    let refresh = SavedProbeRefreshAction {
        declaration_path: declaration_path.to_string(),
        receipt_path: receipt_path.to_string(),
        command: vec![
            "cairn".to_string(),
            "probe".to_string(),
            "run".to_string(),
            "--root".to_string(),
            ".".to_string(),
            "--probe-file".to_string(),
            declaration_path.to_string(),
            "--out".to_string(),
            receipt_path.to_string(),
        ],
    };

    let current = match current_projection {
        Ok(proj) => proj,
        Err(err) => {
            let msg = format!("annotation drift scope/inputs unavailable: {}", err.message);
            return AnnotationDriftVerification {
                mode: profile_cfg.mode,
                status: "unavailable".to_string(),
                stale: false,
                passed: profile_cfg.mode == AnnotationDriftMode::Advisory,
                issues: vec![msg.clone()],
                causes: vec![readiness_cause(&err.class, declaration_path, &msg)],
                refresh_action: Some(refresh),
                projection: None,
            };
        }
    };

    let Some(decl) = saved_declaration else {
        let msg = format!(
            "saved annotation drift probe declaration missing at `{declaration_path}`; create declaration and run explicit probe"
        );
        return AnnotationDriftVerification {
            mode: profile_cfg.mode,
            status: "unavailable".to_string(),
            stale: false,
            passed: profile_cfg.mode == AnnotationDriftMode::Advisory,
            issues: vec![msg.clone()],
            causes: vec![readiness_cause(
                "annotation_drift.declaration.missing",
                declaration_path,
                &msg,
            )],
            refresh_action: Some(refresh),
            projection: Some(current.clone()),
        };
    };

    let Some(receipt) = saved_receipt else {
        let msg = format!(
            "saved annotation drift receipt missing at `{receipt_path}`; run explicit probe"
        );
        return AnnotationDriftVerification {
            mode: profile_cfg.mode,
            status: "unavailable".to_string(),
            stale: false,
            passed: profile_cfg.mode == AnnotationDriftMode::Advisory,
            issues: vec![msg.clone()],
            causes: vec![readiness_cause(
                "annotation_drift.receipt.missing",
                receipt_path,
                &msg,
            )],
            refresh_action: Some(refresh),
            projection: Some(current.clone()),
        };
    };

    let mut issues = Vec::new();
    let mut stale = false;

    if decl
        .get("command")
        .and_then(|c| c.get("identity"))
        .and_then(Value::as_str)
        != Some(ANNOTATION_DRIFT_PRODUCER_ID)
    {
        issues.push(format!(
            "annotation drift probe declaration command.identity must be `{ANNOTATION_DRIFT_PRODUCER_ID}`"
        ));
    }
    if let AnnotationDriftSelector::Change { change, .. } = &current.selector {
        if let Some(decl_change) = decl
            .get("annotation_drift")
            .and_then(|v| v.get("change"))
            .and_then(Value::as_str)
        {
            if decl_change != change {
                issues.push(format!(
                    "saved annotation drift probe declaration targets change `{decl_change}` instead of `{change}`"
                ));
            }
        }
    }

    let expected_decl_hash = probe_declaration_hash(decl);
    let probe_issues = validate_probe_receipt(
        decl,
        receipt,
        &expected_decl_hash,
        Some(expected_policy_hash),
    );
    for issue in probe_issues {
        if matches!(
            issue.code.as_str(),
            "probe.policy_hash.mismatch" | "probe.lifecycle_bundle_hash.mismatch"
        ) {
            stale = true;
        }
        issues.push(format!("{}: {}", issue.code, issue.message));
    }

    if receipt.get("status_class").and_then(Value::as_str) != Some("success")
        || receipt.get("status_matches").and_then(Value::as_bool) != Some(true)
        || receipt.get("valid").and_then(Value::as_bool) != Some(true)
        || receipt.get("verdict").and_then(Value::as_str) != Some("PASS")
    {
        issues.push("saved annotation drift receipt is not in passing status".to_string());
    }

    let embedded = receipt.get("annotation_drift");
    let saved_input_hash = embedded
        .and_then(|v| v.get("input_hash"))
        .and_then(Value::as_str);
    let saved_proj_hash = embedded
        .and_then(|v| v.get("projection_hash"))
        .and_then(Value::as_str);

    if saved_input_hash != Some(current.input_hash.as_str()) {
        stale = true;
        issues.push(format!(
            "saved annotation drift receipt is stale against current inventory/sources; refresh `{declaration_path}` -> `{receipt_path}`"
        ));
    } else if saved_proj_hash != Some(current.projection_hash.as_str()) {
        issues.push("saved annotation drift projection_hash mismatches replayed projection (possible tamper)".to_string());
    }

    if !current.passed {
        issues.push(format!(
            "annotation drift blocking predicate matched for IDs: {:?}",
            current.blocking_ids
        ));
    }

    let status = if stale {
        "stale"
    } else if !issues.is_empty() {
        "blocked"
    } else {
        "pass"
    };

    let causes = issues
        .iter()
        .map(|msg| {
            let code = if stale {
                "annotation_drift.receipt.stale"
            } else {
                "annotation_drift.blocked"
            };
            readiness_cause(code, receipt_path, msg)
        })
        .collect();

    let passed = if profile_cfg.mode == AnnotationDriftMode::Advisory {
        true
    } else {
        issues.is_empty()
    };

    AnnotationDriftVerification {
        mode: profile_cfg.mode,
        status: status.to_string(),
        stale,
        passed,
        issues,
        causes,
        refresh_action: Some(refresh),
        projection: Some(current.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verified::ambient_annotations::{
        build_annotation_record, compute_span_content_hash, parse_log, NewAnnotationRequest,
    };

    #[test]
    fn policy_defaults_off_and_rejects_invalid_combinations() {
        let off = AnnotationDriftPolicy::from_policy_value(&json!({})).unwrap();
        assert_eq!(off.for_profile(None).mode, AnnotationDriftMode::Off);

        // Advisory with block_on rejected:
        let bad_adv = json!({
            "annotation_drift": {
                "version": 1,
                "default_mode": "advisory",
                "default_block_on": ["open_blocker"]
            }
        });
        assert!(AnnotationDriftPolicy::from_policy_value(&bad_adv).is_err());

        // Required with empty block_on rejected:
        let bad_req = json!({
            "annotation_drift": {
                "version": 1,
                "default_mode": "required",
                "default_block_on": []
            }
        });
        assert!(AnnotationDriftPolicy::from_policy_value(&bad_req).is_err());
    }

    #[test]
    fn exact_component_scope_excludes_similar_prefix_and_projects_reasons() {
        assert!(matches_exact_subject_components(
            "src/p.rs",
            &["src/p.rs".to_string()]
        ));
        assert!(!matches_exact_subject_components(
            "src/p.rs.old",
            &["src/p.rs".to_string()]
        ));

        let ann_policy = AmbientAnnotationsPolicy::default_local();
        let src_v1 = "fn parse() {}\n";
        let h1 = compute_span_content_hash(src_v1, 1, 1).unwrap();
        let blocker = build_annotation_record(
            NewAnnotationRequest {
                subject: "src/p.rs".to_string(),
                issuer: "reviewer".to_string(),
                issuer_type: Some("human".to_string()),
                created_at: "2026-12-01T00:00:00Z".to_string(),
                kind: AnnotationKind::Blocker,
                message: "drifted blocker".to_string(),
                span: Some(Span {
                    start_line: 1,
                    end_line: 1,
                    start_col: None,
                    end_col: None,
                    content_hash: Some(h1.clone()),
                }),
                tags: vec!["status:needs-decision".to_string()],
                references: None,
                supersedes: None,
                git_ref: None,
            },
            &ann_policy,
        )
        .unwrap();
        let similar_file_blocker = build_annotation_record(
            NewAnnotationRequest {
                subject: "src/p.rs.old".to_string(),
                issuer: "reviewer".to_string(),
                issuer_type: Some("human".to_string()),
                created_at: "2026-12-01T00:00:00Z".to_string(),
                kind: AnnotationKind::Blocker,
                message: "old file".to_string(),
                span: None,
                tags: vec![],
                references: None,
                supersedes: None,
                git_ref: None,
            },
            &ann_policy,
        )
        .unwrap();
        let alt = build_annotation_record(
            NewAnnotationRequest {
                subject: "src/p.rs".to_string(),
                issuer: "reviewer".to_string(),
                issuer_type: Some("human".to_string()),
                created_at: "2026-12-01T00:01:00Z".to_string(),
                kind: AnnotationKind::Alternative,
                message: "use nom".to_string(),
                span: None,
                tags: vec!["revisit:when-format-changes".to_string()],
                references: None,
                supersedes: None,
                git_ref: None,
            },
            &ann_policy,
        )
        .unwrap();

        let log_bytes = format!(
            "{}\n{}\n{}\n",
            blocker.raw_line, similar_file_blocker.raw_line, alt.raw_line
        )
        .into_bytes();
        let parsed = parse_log(&log_bytes, &ann_policy).unwrap();
        let mut sources = BTreeMap::new();
        sources.insert(
            "src/p.rs".to_string(),
            ObservedSource::Available("fn parse() { 1 }\n".to_string()),
        );

        let selector = AnnotationDriftSelector::Change {
            change: "fix-parser".to_string(),
            footprint_hash: "a".repeat(64),
            registry_hash: "b".repeat(64),
            trace_index_hash: "c".repeat(64),
            selected_subjects: vec!["src/p.rs".to_string()],
        };
        let cfg = AnnotationDriftProfileConfig {
            mode: AnnotationDriftMode::Required,
            block_on: vec![AnnotationDriftBlockPredicate::DriftedBlocker],
        };
        let inventory = vec![LogInventoryEntry {
            relative_path: "src/p.rs.qual".to_string(),
            exists: true,
            blake3: Some(
                crate::verified::evidence::Blake3Hex::parse(parsed.stream_blake3.clone()).unwrap(),
            ),
        }];

        let proj = project_annotation_drift(DriftProjectionRequest {
            selector: &selector,
            profile_cfg: &cfg,
            inventory: &inventory,
            parsed_logs: &[("src/p.rs.qual", &parsed)],
            sources: &sources,
            annotations_policy: &ann_policy,
            observed_commits: &BTreeMap::new(),
            include_local_revisit_text: true,
        })
        .unwrap();

        assert_eq!(proj.findings.len(), 2); // blocker + alt on src/p.rs; src/p.rs.old excluded!
        assert!(!proj.passed);
        assert_eq!(proj.blocking_ids, vec![blocker.id.clone()]);
        assert_eq!(proj.counts.open_blockers, 1);
        assert_eq!(proj.counts.drifted_blockers, 1);
        assert_eq!(proj.counts.alternatives, 1);
        assert_eq!(proj.counts.revisit_prompts, 1);
    }

    #[test]
    fn tampered_self_rehashed_receipt_and_new_inventory_fail_closed() {
        use crate::verified::probe::{
            probe_receipt_hash, PROBE_DECLARATION_SCHEMA_V1, PROBE_RECEIPT_SCHEMA_V1,
        };

        let ann_policy = AmbientAnnotationsPolicy::default_local();
        let selector = AnnotationDriftSelector::Repository {
            repository_label: "repo".to_string(),
            allowed_roots: vec!["src".to_string()],
            exclusions: vec![".git".to_string()],
            selected_subjects: vec!["src/p.rs".to_string()],
        };
        let cfg = AnnotationDriftProfileConfig {
            mode: AnnotationDriftMode::Required,
            block_on: vec![AnnotationDriftBlockPredicate::OpenBlocker],
        };
        let blocker = build_annotation_record(
            NewAnnotationRequest {
                subject: "src/p.rs".to_string(),
                issuer: "reviewer".to_string(),
                issuer_type: None,
                created_at: "2026-12-01T00:00:00Z".to_string(),
                kind: AnnotationKind::Blocker,
                message: "open".to_string(),
                span: None,
                tags: vec![],
                references: None,
                supersedes: None,
                git_ref: None,
            },
            &ann_policy,
        )
        .unwrap();
        let log_bytes = format!("{}\n", blocker.raw_line).into_bytes();
        let parsed = parse_log(&log_bytes, &ann_policy).unwrap();
        let inv = vec![LogInventoryEntry {
            relative_path: "src/p.rs.qual".to_string(),
            exists: true,
            blake3: Some(
                crate::verified::evidence::Blake3Hex::parse(parsed.stream_blake3.clone()).unwrap(),
            ),
        }];
        let proj = project_annotation_drift(DriftProjectionRequest {
            selector: &selector,
            profile_cfg: &cfg,
            inventory: &inv,
            parsed_logs: &[("src/p.rs.qual", &parsed)],
            sources: &BTreeMap::new(),
            annotations_policy: &ann_policy,
            observed_commits: &BTreeMap::new(),
            include_local_revisit_text: false,
        })
        .unwrap();

        let decl = json!({
            "schema": PROBE_DECLARATION_SCHEMA_V1,
            "id": "drift-check",
            "requirements": ["demo.req.1"],
            "coverage_class": "positive",
            "command": {
                "identity": ANNOTATION_DRIFT_PRODUCER_ID,
                "argv": ["annotate", "probe", "--scope", "src/p.rs"]
            },
            "assertions": [
                {"id": "proj-passed", "path": "passed", "equals": true}
            ]
        });
        let policy_hash = "p".repeat(64);
        let decl_hash = probe_declaration_hash(&decl);

        // Tampered wrapper claiming PASS with fake projection_hash:
        let mut fake_receipt = json!({
            "schema": PROBE_RECEIPT_SCHEMA_V1,
            "probe_id": "drift-check",
            "requirements": ["demo.req.1"],
            "coverage_class": "positive",
            "command_identity": ANNOTATION_DRIFT_PRODUCER_ID,
            "lifecycle_bundle_hash": decl_hash,
            "policy_hash": policy_hash,
            "status_class": "success",
            "status_matches": true,
            "assertions": [
                {"id": "proj-passed", "path": "passed", "operator": "equals", "expected": true, "passed": true}
            ],
            "valid": true,
            "verdict": "PASS",
            "annotation_drift": {
                "input_hash": proj.input_hash,
                "projection_hash": "0".repeat(64),
            }
        });
        fake_receipt["receipt_hash"] = json!(probe_receipt_hash(&fake_receipt));
        let verif = verify_saved_annotation_drift_receipt(
            &cfg,
            Ok(&proj),
            Some(&decl),
            Some(&fake_receipt),
            &policy_hash,
            "probes/drift.json",
            "probes/drift.receipt.json",
        );
        assert!(!verif.passed);
        assert_eq!(verif.status, "blocked");

        // Now build a clean passing projection & receipt and test receipt_hash tamper + assertion-only edit:
        let empty_log = parse_log(&[], &ann_policy).unwrap();
        let clean_inv = vec![LogInventoryEntry {
            relative_path: "src/p.rs.qual".to_string(),
            exists: false,
            blake3: None,
        }];
        let clean_proj = project_annotation_drift(DriftProjectionRequest {
            selector: &selector,
            profile_cfg: &cfg,
            inventory: &clean_inv,
            parsed_logs: &[("src/p.rs.qual", &empty_log)],
            sources: &BTreeMap::new(),
            annotations_policy: &ann_policy,
            observed_commits: &BTreeMap::new(),
            include_local_revisit_text: false,
        })
        .unwrap();
        assert!(clean_proj.passed);

        let mut clean_receipt = json!({
            "schema": PROBE_RECEIPT_SCHEMA_V1,
            "probe_id": "drift-check",
            "requirements": ["demo.req.1"],
            "coverage_class": "positive",
            "command_identity": ANNOTATION_DRIFT_PRODUCER_ID,
            "lifecycle_bundle_hash": decl_hash,
            "policy_hash": policy_hash,
            "status_class": "success",
            "status_matches": true,
            "assertions": [
                {"id": "proj-passed", "path": "passed", "operator": "equals", "expected": true, "passed": true}
            ],
            "valid": true,
            "verdict": "PASS",
            "annotation_drift": clean_proj,
        });
        clean_receipt["receipt_hash"] = json!(probe_receipt_hash(&clean_receipt));

        let ok_verif = verify_saved_annotation_drift_receipt(
            &cfg,
            Ok(&clean_proj),
            Some(&decl),
            Some(&clean_receipt),
            &policy_hash,
            "probes/drift.json",
            "probes/drift.receipt.json",
        );
        assert!(ok_verif.passed, "expected pass: {ok_verif:?}");
        assert_eq!(ok_verif.status, "pass");

        // Tampered receipt_hash fails closed:
        let mut bad_hash_receipt = clean_receipt.clone();
        bad_hash_receipt["receipt_hash"] = json!("f".repeat(64));
        let bad_hash_verif = verify_saved_annotation_drift_receipt(
            &cfg,
            Ok(&clean_proj),
            Some(&decl),
            Some(&bad_hash_receipt),
            &policy_hash,
            "probes/drift.json",
            "probes/drift.receipt.json",
        );
        assert!(!bad_hash_verif.passed);
        assert_eq!(bad_hash_verif.status, "blocked");
        assert!(bad_hash_verif
            .issues
            .iter()
            .any(|msg| msg.contains("probe.receipt.hash_mismatch")));

        // Assertion-only edit on declaration invalidates old PASS receipt:
        let mut edited_decl = decl.clone();
        edited_decl["assertions"] = json!([
            {"id": "proj-passed", "path": "passed", "equals": true},
            {"id": "no-open-blockers", "path": "counts.open_blockers", "equals": 0}
        ]);
        let edited_verif = verify_saved_annotation_drift_receipt(
            &cfg,
            Ok(&clean_proj),
            Some(&edited_decl),
            Some(&clean_receipt),
            &policy_hash,
            "probes/drift.json",
            "probes/drift.receipt.json",
        );
        assert!(!edited_verif.passed);
        assert!(edited_verif.stale);
        assert_eq!(edited_verif.status, "stale");
    }

    #[test]
    fn derive_change_scope_rejects_empty_requirements_and_stale_trace_index() {
        let mut reg = BTreeSet::new();
        reg.insert("req.1".to_string());
        let links = vec![("req.1".to_string(), "src/lib.rs".to_string())];

        let empty_err = derive_change_scope_subjects(&[], &reg, &links, true).unwrap_err();
        assert_eq!(empty_err.class, "annotation_drift.scope_unavailable");

        let blank_err =
            derive_change_scope_subjects(&["  ".to_string()], &reg, &links, true).unwrap_err();
        assert_eq!(blank_err.class, "annotation_drift.scope_unavailable");

        let stale_err =
            derive_change_scope_subjects(&["req.1".to_string()], &reg, &links, false).unwrap_err();
        assert_eq!(stale_err.class, "annotation_drift.scope_unavailable");
    }
}
