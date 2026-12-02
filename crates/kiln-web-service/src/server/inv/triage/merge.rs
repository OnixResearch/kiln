//! Pure attention item assembly, sorting, and cross-domain identity matching.

pub(crate) fn cairn_change_for_work(
    work: &kiln_core::implementation::ImplementationWork,
) -> Option<String> {
    work.aliases
        .iter()
        .filter(|alias| {
            matches!(
                alias.kind,
                kiln_core::implementation::WorkSourceKind::CairnTask
                    | kiln_core::implementation::WorkSourceKind::CairnArtifact
            )
        })
        .find_map(|alias| {
            alias
                .native_id
                .split_once('/')
                .filter(|(change, unit)| !change.is_empty() && !unit.is_empty())
                .map(|(change, _)| change.to_owned())
        })
}

pub(crate) fn selector_change(
    selector: &kiln_core::implementation::campaign::MemberSelector,
) -> &str {
    match selector {
        kiln_core::implementation::campaign::MemberSelector::WholeChange { change }
        | kiln_core::implementation::campaign::MemberSelector::Tasks { change, .. } => change,
    }
}

pub(super) struct WorkCampaignLookup<'a> {
    pub(super) work_id: &'a kiln_core::types::ContentId,
    pub(super) attempt_id: Option<&'a kiln_core::types::ContentId>,
    pub(super) repository: Option<&'a str>,
    pub(super) cairn_change: Option<&'a str>,
}

pub(super) fn campaign_for_work(
    campaigns: &[(kiln_core::implementation::campaign::CampaignState, u64)],
    lookup: &WorkCampaignLookup<'_>,
) -> Option<String> {
    for (state, _) in campaigns {
        let has_observation = state.observations.values().any(|obs| {
            obs.work_identity.as_ref() == Some(lookup.work_id)
                || lookup
                    .attempt_id
                    .is_some_and(|aid| obs.attempt_identity.as_ref() == Some(aid))
        });
        if has_observation {
            return Some(state.contract.campaign_id.clone());
        }
        let has_effect = state.pending_effects.values().any(|eff| {
            eff.work_identity.as_ref() == Some(lookup.work_id)
                || lookup
                    .attempt_id
                    .is_some_and(|aid| eff.attempt_identity.as_ref() == Some(aid))
        });
        if has_effect {
            return Some(state.contract.campaign_id.clone());
        }
    }
    let (Some(repo), Some(change)) = (lookup.repository, lookup.cairn_change) else {
        return None;
    };
    campaigns.iter().find_map(|(state, _)| {
        let is_member = state.contract.repository == repo
            && state
                .contract
                .members
                .iter()
                .any(|member| selector_change(&member.selector) == change);
        is_member.then(|| state.contract.campaign_id.clone())
    })
}

pub(super) fn member_cairn_change(
    state: &kiln_core::implementation::campaign::CampaignState,
    member_key: &str,
) -> Option<String> {
    state
        .contract
        .members
        .iter()
        .find(|binding| {
            kiln_core::implementation::campaign::selector_key(&binding.selector) == member_key
        })
        .map(|binding| selector_change(&binding.selector).to_owned())
        .or_else(|| {
            member_key
                .strip_prefix("change:")
                .map(str::to_owned)
                .or_else(|| {
                    member_key
                        .strip_prefix("tasks:")
                        .and_then(|rest| rest.split_once(':').map(|(c, _)| c.to_owned()))
                })
        })
}

pub(super) fn repository_matches_scope_target(repository: &str, scope_target: &str) -> bool {
    let norm = |value: &str| value.trim().trim_end_matches(".git").to_ascii_lowercase();
    let repo = norm(repository);
    let target = norm(scope_target);
    repo == target || repo.ends_with(&format!("/{target}"))
}

fn untrusted_run_item(
    run: &crate::engine::model::RunView,
    now_ms: u64,
) -> super::data::UnifiedAttentionItem {
    let age_ms = run
        .created_at_ms
        .map(|created| now_ms.saturating_sub(created));
    let pull_request = run.untrusted.as_ref().map(|item| item.pull_request);
    let reason = run.untrusted.as_ref().map(|item| item.reason);
    let head_repo = run
        .untrusted
        .as_ref()
        .map(|item| item.head_repository.as_str())
        .unwrap_or("");
    let is_required_ci = run
        .untrusted
        .as_ref()
        .is_some_and(|item| item.counts_for_required_ci);
    let title = match pull_request {
        Some(pr) => format!("Approve untrusted PR #{pr} run {}", run.id),
        None => format!("Approve untrusted run {}", run.id),
    };
    super::data::UnifiedAttentionItem {
        id: format!("untrusted_run:{}", run.id),
        kind: super::data::AttentionKind::UntrustedRunApproval,
        severity: super::data::AttentionSeverity::High,
        title,
        target: super::data::AttentionTarget {
            run_id: Some(run.id.clone()),
            attempt_id: Some(run.attempt_id.as_str().to_owned()),
            source_commit: Some(run.source_revision.clone()),
            ..super::data::AttentionTarget::empty()
        },
        context_preview: serde_json::json!({
            "summary": format!(
                "Untrusted run on project {} ({}) awaiting operator approval for commit {}.",
                run.project_id, head_repo, run.source_revision
            ),
            "project_id": run.project_id,
            "pull_request": pull_request,
            "head_repository": head_repo,
            "source_commit": run.source_revision,
            "reason": reason,
            "satisfies_required_ci": is_required_ci,
        }),
        age_ms,
        ttl_remaining_ms: None,
        allowed_actions: vec!["approve_untrusted", "inspect", "open_run"],
    }
}

fn unknown_run_item(
    run: &crate::engine::model::RunView,
    now_ms: u64,
) -> super::data::UnifiedAttentionItem {
    let age_ms = run
        .started_at_ms
        .or(run.created_at_ms)
        .map(|started| now_ms.saturating_sub(started));
    super::data::UnifiedAttentionItem {
        id: format!("unknown_run:{}", run.id),
        kind: super::data::AttentionKind::UnknownTerminationOrDispatch,
        severity: super::data::AttentionSeverity::Critical,
        title: format!("Reconcile unknown CI run {}", run.id),
        target: super::data::AttentionTarget {
            run_id: Some(run.id.clone()),
            attempt_id: Some(run.attempt_id.as_str().to_owned()),
            source_commit: Some(run.source_revision.clone()),
            ..super::data::AttentionTarget::empty()
        },
        context_preview: serde_json::json!({
            "summary": format!(
                "CI run {} on project {} has an Unknown outcome ({}). Probe provider before rerunning.",
                run.id,
                run.project_id,
                run.error_code.as_deref().unwrap_or("unknown")
            ),
            "subkind": "ci_run",
            "project_id": run.project_id,
            "phase": run.phase,
            "error_code": run.error_code,
        }),
        age_ms,
        ttl_remaining_ms: None,
        allowed_actions: vec!["reconcile_run", "inspect", "open_run"],
    }
}

fn append_ci_items(
    runs: &[crate::engine::model::RunView],
    now_ms: u64,
    sink: &mut super::data::AttentionSink,
) {
    for run in runs {
        if sink.is_full() {
            break;
        }
        if run.phase == crate::engine::untrusted::AWAITING_APPROVAL {
            sink.push(untrusted_run_item(run, now_ms));
        } else if run.outcome == kiln_core::domain::Outcome::Unknown || run.phase == "unknown" {
            sink.push(unknown_run_item(run, now_ms));
        }
    }
}

// r[impl kiln.implementation.campaign.unified_attention_and_recovery]
/// Pure functional aggregator for all human-required escalations across CI,
/// implementation work / campaigns / Cairn plans, and the Fleet coordinator.
pub(crate) fn assemble_attention(
    now_ms: u64,
    ci: super::data::CiAttentionInput,
    impl_work: super::data::ImplAttentionInput,
    fleet: super::data::FleetAttentionInput,
) -> super::data::AttentionProjection {
    let mut sink = super::data::AttentionSink::new();
    let mut known_repositories: std::collections::BTreeSet<String> =
        ci.repositories.iter().cloned().collect();
    append_ci_items(&ci.runs, now_ms, &mut sink);
    if let Some(snapshot) = &impl_work.snapshot {
        super::nodes::append_impl_items(snapshot, now_ms, &mut known_repositories, &mut sink);
    }
    if fleet.health.is_available {
        super::swarm::append_fleet_items(&fleet, now_ms, &known_repositories, &mut sink);
    }
    let mut items = sink.into_items();
    items.sort_by(super::data::compare_attention_items);
    let mut counts = super::data::AttentionCounts::empty();
    for item in &items {
        counts.record(item.kind);
    }
    let total = items.len();
    let is_truncated = total > super::data::MAX_ATTENTION_ITEMS;
    items.truncate(super::data::MAX_ATTENTION_ITEMS);
    super::data::AttentionProjection {
        schema: super::data::ATTENTION_SCHEMA,
        generated_at_ms: now_ms,
        items,
        total,
        is_bounded: true,
        is_truncated,
        counts,
        sources: super::data::AttentionSources {
            ci_engine: ci.health,
            implementation_work: impl_work.health,
            fleet: fleet.health,
        },
    }
}
