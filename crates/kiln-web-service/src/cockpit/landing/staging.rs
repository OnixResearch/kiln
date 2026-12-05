pub(super) fn truncate_sha(sha: &str) -> String {
    sha.chars()
        .take(crate::cockpit::core::constants::MAX_DISPLAYED_SHA_CHARS)
        .collect()
}

pub(super) fn format_pr_list(prs: &[serde_json::Value]) -> String {
    let items: Vec<String> = prs
        .iter()
        .filter_map(serde_json::Value::as_u64)
        .map(|pr| format!("#{pr}"))
        .collect();
    if items.is_empty() {
        "none".to_owned()
    } else {
        items.join(", ")
    }
}

pub(super) fn format_touched_paths_summary(paths: Option<&[serde_json::Value]>) -> String {
    let Some(paths) = paths else {
        return "0".to_owned();
    };
    let total = paths.len();
    if total == 0 {
        return "0".to_owned();
    }
    let sample: Vec<String> = paths
        .iter()
        .take(crate::cockpit::core::constants::MAX_DISPLAYED_MERGE_QUEUE_PATHS_PER_ROW)
        .filter_map(serde_json::Value::as_str)
        .map(crate::cockpit::core::util::escape_html)
        .collect();
    if sample.is_empty() {
        return format!("{total}");
    }
    let remainder = total.saturating_sub(sample.len());
    if remainder > 0 {
        format!("{total} ({}, +{remainder})", sample.join(", "))
    } else {
        format!("{total} ({})", sample.join(", "))
    }
}

pub(super) fn render_merge_queue_preview(
    preview: &serde_json::Map<String, serde_json::Value>,
) -> String {
    let planned_txt = preview
        .get("planned_prs")
        .and_then(serde_json::Value::as_array)
        .map_or_else(|| "none".to_owned(), |arr| format_pr_list(arr));
    let skipped = preview
        .get("skipped_prs")
        .and_then(serde_json::Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let barrier_badge = preview
        .get("barrier_pr")
        .and_then(serde_json::Value::as_u64)
        .map(|pr| format!(" <span class=\"pill warn\">BARRIER: #{pr}</span>"))
        .unwrap_or_default();
    let is_flush_ready = preview
        .get("flush_ready")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let wait_ms = preview
        .get("wait_remaining_ms")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let readiness_badge = if is_flush_ready {
        "<span class=\"pill ok\">FLUSH READY</span>".to_owned()
    } else if wait_ms > 0 {
        let secs = wait_ms.div_ceil(1_000);
        format!("<span class=\"pill\">WAIT {secs}s</span>")
    } else {
        String::new()
    };
    let skipped_html = render_skipped_preview(skipped);
    format!(
        "<div class=\"row\"><div class=\"row-main\"><div class=\"row-head\"><span class=\"card-title\">NEXT BATCH PREVIEW</span><span class=\"mono\">planned: {planned_txt}</span>{barrier_badge}</div>{skipped_html}</div><div class=\"actions\">{readiness_badge}</div></div>"
    )
}

fn render_skipped_preview(skipped: &[serde_json::Value]) -> String {
    if skipped.is_empty() {
        return String::new();
    }
    let limit = crate::cockpit::core::constants::MAX_DISPLAYED_MERGE_QUEUE_SKIPPED;
    let paths_limit = crate::cockpit::core::constants::MAX_DISPLAYED_MERGE_QUEUE_PATHS_PER_ROW;
    let mut items = Vec::with_capacity(skipped.len().min(limit));
    for item in skipped.iter().take(limit) {
        let pr = item
            .get("pr_number")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let skips = item
            .get("fifo_skips")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let paths = item
            .get("overlapping_paths")
            .and_then(serde_json::Value::as_array)
            .map(|arr| {
                arr.iter()
                    .take(paths_limit)
                    .filter_map(serde_json::Value::as_str)
                    .map(crate::cockpit::core::util::escape_html)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        if paths.is_empty() {
            items.push(format!("#{pr} (skips:{skips})"));
        } else {
            items.push(format!("#{pr} (skips:{skips}, overlap: {paths})"));
        }
    }
    format!(
        "<div class=\"muted mono\">skipped ({}): {}</div>",
        skipped.len(),
        items.join(" · "),
    )
}

pub(super) fn render_merge_queue_metrics(
    mt: &serde_json::Map<String, serde_json::Value>,
) -> String {
    let m = mt.get("metrics").and_then(serde_json::Value::as_object);
    let metric = |key: &str| -> u64 {
        m.and_then(|obj| obj.get(key))
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
    };
    let enqueued = metric("enqueued_total");
    let landed = metric("landed_total");
    let ci_runs = metric("batch_ci_runs_total");
    let reorders = metric("conflict_aware_reorders_total");
    let autofix = metric("mechanical_autofix_total");
    let kickbacks = metric("logic_kickback_total");
    let ejected =
        metric("bisect_ejected_total").saturating_add(metric("interacting_pair_ejected_total"));
    let drift = metric("target_drift_invalidations_total");
    let policy_note = mt
        .get("policy")
        .and_then(serde_json::Value::as_object)
        .map(|pol| {
            let max_batch = pol
                .get("max_batch_size")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let max_skips = pol
                .get("max_fifo_skips")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let allowlist = pol
                .get("allowlist_rules_count")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            format!(" · max_batch:{max_batch} · max_skips:{max_skips} · allowlist:{allowlist}")
        })
        .unwrap_or_default();
    format!(
        "<div class=\"row\"><div class=\"muted mono\">METRICS: enqueued:{enqueued} · landed:{landed} · ci_runs:{ci_runs} · reorders:{reorders} · autofix:{autofix} · kickbacks:{kickbacks} · ejected:{ejected} · drift:{drift}{policy_note}</div></div>"
    )
}

const SPECULATIVE_BASE_DOMAIN: &str = "kiln.cockpit.speculative_train.base.v1";
const SPECULATIVE_SNAPSHOT_DOMAIN: &str = "kiln.cockpit.speculative_train.snapshot.v1";
const MAX_PROJECTED_AFFECTED_TARGETS_PER_CANDIDATE: usize = 64;

/// Projected slot lifecycle state derived from [`kiln_core::speculative_train::CandidateStatus`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SpeculativeSlotStatus {
    Speculating,
    Passed,
    Bisecting,
}

/// Projected per-candidate speculative stack entry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SpeculativeSlotSummary {
    pub candidate_id: String,
    pub jj_change_id: String,
    pub stack_identity: kiln_core::types::ContentId,
    pub status: SpeculativeSlotStatus,
}

/// Projected active bisection plan from [`kiln_core::speculative_train::BisectPlan`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SpeculativeBisectSummary {
    pub failing_index: usize,
    pub probe_index: usize,
    pub suspect_range: (usize, usize),
    pub probe_stack_identity: kiln_core::types::ContentId,
}

/// Projected coarse phase derived exhaustively from [`kiln_core::speculative_train::TrainPhase`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SpeculativePhaseSummary {
    Idle,
    Speculating,
    Bisecting,
}

/// Pure cockpit projection of [`kiln_core::speculative_train::SpeculativeTrainState`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SpeculativeTrainSummary {
    pub base_revision: kiln_core::types::ContentId,
    pub stack_depth: usize,
    pub max_depth: usize,
    pub phase: SpeculativePhaseSummary,
    pub tip_stack_identity: Option<kiln_core::types::ContentId>,
    pub bisect: Option<SpeculativeBisectSummary>,
    pub slots: Vec<SpeculativeSlotSummary>,
}

impl SpeculativeTrainSummary {
    #[must_use]
    pub(super) fn slot_for_pr(&self, pr_number: u64) -> Option<&SpeculativeSlotSummary> {
        if pr_number == 0 {
            return None;
        }
        let target = format!("pr-{pr_number}");
        self.slots.iter().find(|slot| slot.candidate_id == target)
    }
}

fn derive_base_revision(mt: &serde_json::Map<String, serde_json::Value>) -> kiln_core::types::ContentId {
    let raw = mt
        .get("target_base_sha")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unbound");
    kiln_core::types::ContentId::from_blake3_hex(raw).unwrap_or_else(|_| {
        kiln_core::monorepo::blake3_framed_identity(
            SPECULATIVE_BASE_DOMAIN,
            &[("target_base_sha", raw.as_bytes())],
        )
    })
}

fn build_train_candidate(
    entry: &serde_json::Value,
) -> Option<kiln_core::speculative_train::TrainCandidate> {
    let pr = entry
        .get("pr_number")
        .and_then(serde_json::Value::as_u64)
        .filter(|num| *num > 0)?;
    let candidate_raw = format!("pr-{pr}");
    let candidate_id = kiln_core::types::CandidateId::new(candidate_raw.as_str()).ok()?;
    let jj_change_id = entry
        .get("jj_change_id")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| {
            !s.is_empty() && s.len() <= kiln_core::speculative_train::MAX_JJ_CHANGE_ID_BYTES
        })
        .map_or_else(|| candidate_raw.clone(), ToOwned::to_owned);
    let head_sha = entry
        .get("head_sha")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let source_snapshot = head_sha
        .and_then(|sha| kiln_core::types::ContentId::from_blake3_hex(sha).ok())
        .unwrap_or_else(|| {
            kiln_core::monorepo::blake3_framed_identity(
                SPECULATIVE_SNAPSHOT_DOMAIN,
                &[
                    ("candidate_id", candidate_raw.as_bytes()),
                    ("jj_change_id", jj_change_id.as_bytes()),
                    ("head_sha", head_sha.unwrap_or("").as_bytes()),
                ],
            )
        });
    let affected_targets = entry
        .get("touched_paths")
        .and_then(serde_json::Value::as_array)
        .map(|paths| {
            paths
                .iter()
                .take(MAX_PROJECTED_AFFECTED_TARGETS_PER_CANDIDATE)
                .filter_map(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect::<std::collections::BTreeSet<String>>()
        })
        .unwrap_or_default();
    Some(kiln_core::speculative_train::TrainCandidate {
        candidate_id,
        jj_change_id,
        source_snapshot,
        affected_targets,
    })
}

/// Pure projection from merge-train cockpit JSON into a live
/// [`kiln_core::speculative_train::SpeculativeTrainState`] summary with exact
/// BLAKE3 stack identities and active bisection probe state.
#[must_use]
pub(crate) fn project_speculative_train_summary(
    mt: &serde_json::Map<String, serde_json::Value>,
) -> Option<SpeculativeTrainSummary> {
    let base_revision = derive_base_revision(mt);
    let requested_depth = mt
        .get("policy")
        .and_then(|p| p.get("max_batch_size"))
        .and_then(serde_json::Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| *n > 0)
        .unwrap_or(kiln_core::speculative_train::MAX_TRAIN_DEPTH);
    let max_depth = requested_depth.clamp(1, kiln_core::speculative_train::MAX_TRAIN_DEPTH);
    let mut state =
        kiln_core::speculative_train::SpeculativeTrainState::new(base_revision, max_depth).ok()?;

    let mut raw_entries: Vec<&serde_json::Value> = Vec::new();
    if let Some(entries) = mt
        .get("active_batch")
        .and_then(|b| b.get("entries"))
        .and_then(serde_json::Value::as_array)
    {
        raw_entries.extend(entries.iter());
    }
    if let Some(queue) = mt.get("queue").and_then(serde_json::Value::as_array) {
        for item in queue {
            raw_entries.push(item.get("entry").unwrap_or(item));
        }
    }

    for entry in raw_entries {
        if state.slots.len() >= state.max_depth {
            break;
        }
        let Some(candidate) = build_train_candidate(entry) else {
            continue;
        };
        if let Ok((next, _effects)) =
            state.apply(kiln_core::speculative_train::TrainEvent::Enqueue { candidate })
        {
            state = next;
        }
    }

    if let Some(bisect_obj) = mt.get("bisect").and_then(serde_json::Value::as_object)
        && state.slots.len() >= 2
    {
        let last_idx = state.slots.len().saturating_sub(1);
        let failing_idx = bisect_obj
            .get("failing_index")
            .and_then(serde_json::Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .map_or(last_idx, |idx| idx.clamp(1, last_idx));
        if let Some(failing_slot) = state.slots.get(failing_idx) {
            let gate_id = bisect_obj
                .get("gate_id")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("merge-train-gate")
                .to_owned();
            if let Ok((next, _effects)) =
                state.apply(kiln_core::speculative_train::TrainEvent::GateFailed {
                    stack_identity: failing_slot.stack_identity.clone(),
                    gate_id,
                })
            {
                state = next;
            }
        }
    }

    let (phase, bisect) = match &state.phase {
        kiln_core::speculative_train::TrainPhase::Idle => (SpeculativePhaseSummary::Idle, None),
        kiln_core::speculative_train::TrainPhase::Speculating => {
            (SpeculativePhaseSummary::Speculating, None)
        }
        kiln_core::speculative_train::TrainPhase::Bisecting(plan) => (
            SpeculativePhaseSummary::Bisecting,
            Some(SpeculativeBisectSummary {
                failing_index: plan.failing_index,
                probe_index: plan.probe_index,
                suspect_range: plan.suspect_range,
                probe_stack_identity: plan.probe_stack_identity.clone(),
            }),
        ),
    };

    let slots = state
        .slots
        .iter()
        .map(|slot| {
            let status = match slot.status {
                kiln_core::speculative_train::CandidateStatus::Speculating { .. } => {
                    SpeculativeSlotStatus::Speculating
                }
                kiln_core::speculative_train::CandidateStatus::Passed { .. } => {
                    SpeculativeSlotStatus::Passed
                }
                kiln_core::speculative_train::CandidateStatus::Bisecting { .. } => {
                    SpeculativeSlotStatus::Bisecting
                }
            };
            SpeculativeSlotSummary {
                candidate_id: slot.candidate.candidate_id.as_str().to_owned(),
                jj_change_id: slot.candidate.jj_change_id.clone(),
                stack_identity: slot.stack_identity.clone(),
                status,
            }
        })
        .collect::<Vec<_>>();

    let tip_stack_identity = slots.last().map(|slot| slot.stack_identity.clone());

    Some(SpeculativeTrainSummary {
        base_revision: state.base_revision,
        stack_depth: slots.len(),
        max_depth: state.max_depth,
        phase,
        tip_stack_identity,
        bisect,
        slots,
    })
}

/// Render a strictly-CSP-compliant summary row for the live speculative merge
/// train state (zero inline JS, strict HTML escaping).
#[must_use]
pub(super) fn render_speculative_train_summary(summary: &SpeculativeTrainSummary) -> String {
    let phase_badge = match summary.phase {
        SpeculativePhaseSummary::Idle => "<span class=\"pill\">TRAIN IDLE</span>",
        SpeculativePhaseSummary::Speculating => "<span class=\"pill ok\">SPECULATING</span>",
        SpeculativePhaseSummary::Bisecting => "<span class=\"pill danger\">BISECTING TRAIN</span>",
    };
    let tip_html = summary.tip_stack_identity.as_ref().map_or_else(
        || "tip: none".to_owned(),
        |id| {
            format!(
                "tip: {}",
                crate::cockpit::core::util::escape_html(&truncate_sha(id.as_str()))
            )
        },
    );
    let bisect_detail = summary.bisect.as_ref().map_or_else(String::new, |plan| {
        format!(
            " · bisect [{lo}..{hi}) probe:#{probe} stack:{stack}",
            lo = plan.suspect_range.0,
            hi = plan.suspect_range.1,
            probe = plan.probe_index,
            stack = crate::cockpit::core::util::escape_html(&truncate_sha(
                plan.probe_stack_identity.as_str()
            )),
        )
    });
    format!(
        "<div class=\"row\"><div class=\"row-main\"><div class=\"row-head\"><span class=\"card-title\">SPECULATIVE TRAIN</span>{phase_badge}<span class=\"mono\">depth: {depth}/{max_depth} · {tip_html}{bisect_detail}</span></div></div></div>",
        depth = summary.stack_depth,
        max_depth = summary.max_depth,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_speculative_train_depth_and_exact_blake3_identities() -> Result<(), String> {
        let mt = serde_json::json!({
            "repository": "onixresearch/kiln",
            "target_branch": "main",
            "target_base_sha": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "policy": { "max_batch_size": 4 },
            "active_batch": {
                "batch_id": "b1",
                "entries": [
                    { "pr_number": 101, "jj_change_id": "chg-101", "touched_paths": ["crates/a/src/lib.rs"] }
                ]
            },
            "queue": [
                { "position": 1, "entry": { "pr_number": 102, "jj_change_id": "chg-102", "touched_paths": ["crates/b/src/lib.rs"] } },
                { "position": 2, "entry": { "pr_number": 103, "jj_change_id": "chg-103", "touched_paths": ["crates/c/src/lib.rs"] } }
            ]
        });
        let map = mt.as_object().ok_or("json object")?;
        let summary = project_speculative_train_summary(map).ok_or("summary")?;
        assert_eq!(summary.stack_depth, 3);
        assert_eq!(summary.max_depth, 4);
        assert_eq!(summary.phase, SpeculativePhaseSummary::Speculating);
        assert!(summary.bisect.is_none());
        let tip = summary.tip_stack_identity.as_ref().ok_or("tip identity")?;
        assert_eq!(tip.as_str().len(), 64);
        let slot0 = summary.slots.first().ok_or("slot 0")?;
        let slot1 = summary.slots.get(1).ok_or("slot 1")?;
        let slot2 = summary.slots.get(2).ok_or("slot 2")?;
        assert_eq!(slot0.candidate_id, "pr-101");
        assert_eq!(slot1.candidate_id, "pr-102");
        assert_eq!(slot2.candidate_id, "pr-103");
        assert_ne!(slot0.stack_identity, slot1.stack_identity);

        let html = render_speculative_train_summary(&summary);
        assert!(html.contains("SPECULATIVE TRAIN"));
        assert!(html.contains("SPECULATING"));
        assert!(html.contains("depth: 3/4"));
        assert!(html.contains(&truncate_sha(tip.as_str())));
        assert!(!html.contains("<script"));
        Ok(())
    }

    #[test]
    fn projects_active_bisection_probe_identity_and_range() -> Result<(), String> {
        let mt = serde_json::json!({
            "repository": "onixresearch/kiln",
            "target_branch": "main",
            "target_base_sha": "abcdef0123456789",
            "policy": { "max_batch_size": 4 },
            "bisect": { "phase": { "kind": "probing_left" }, "failing_index": 2, "gate_id": "cargo-test" },
            "queue": [
                { "position": 1, "entry": { "pr_number": 10, "touched_paths": ["crates/a/lib.rs"] } },
                { "position": 2, "entry": { "pr_number": 11, "touched_paths": ["crates/b/lib.rs"] } },
                { "position": 3, "entry": { "pr_number": 12, "touched_paths": ["crates/c/lib.rs"] } }
            ]
        });
        let map = mt.as_object().ok_or("json object")?;
        let summary = project_speculative_train_summary(map).ok_or("bisect summary")?;
        assert_eq!(summary.phase, SpeculativePhaseSummary::Bisecting);
        let bisect = summary.bisect.as_ref().ok_or("bisect plan")?;
        assert_eq!(bisect.failing_index, 2);
        assert_eq!(bisect.suspect_range, (0, 2));
        assert_eq!(bisect.probe_index, 1);
        assert_eq!(bisect.probe_stack_identity.as_str().len(), 64);

        let html = render_speculative_train_summary(&summary);
        assert!(html.contains("BISECTING TRAIN"));
        assert!(html.contains("bisect [0..2) probe:#1"));
        assert!(html.contains(&truncate_sha(bisect.probe_stack_identity.as_str())));
        Ok(())
    }

    #[test]
    fn handles_empty_duplicate_and_malformed_candidates_safely() -> Result<(), String> {
        let mt = serde_json::json!({
            "target_base_sha": null,
            "policy": { "max_batch_size": 0 },
            "queue": [
                { "position": 1, "entry": { "pr_number": 0, "jj_change_id": "<script>alert(1)</script>" } },
                { "position": 2, "entry": { "pr_number": 7, "jj_change_id": "chg-7" } },
                { "position": 3, "entry": { "pr_number": 7, "jj_change_id": "chg-7-dup" } }
            ]
        });
        let map = mt.as_object().ok_or("json object")?;
        let summary = project_speculative_train_summary(map).ok_or("summary")?;
        assert_eq!(summary.stack_depth, 1);
        assert_eq!(
            summary.max_depth,
            kiln_core::speculative_train::MAX_TRAIN_DEPTH
        );
        let html = render_speculative_train_summary(&summary);
        assert!(!html.contains("<script"));
        Ok(())
    }
}
