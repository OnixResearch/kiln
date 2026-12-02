//! Campaign control profile builder and read-only projection HTTP handler.

fn write_definition(
    root: &std::path::Path,
    campaign_id: &str,
    change: &str,
    goal: kiln_core::implementation::campaign::CompletionGoal,
) -> crate::app::Result<serde_json::Value> {
    let contract = kiln_core::implementation::campaign::CampaignContract {
        schema: kiln_core::implementation::campaign::CAMPAIGN_SCHEMA.into(),
        campaign_id: campaign_id.into(),
        revision: 1,
        repository: crate::state::camp::REPOSITORY.into(),
        members: vec![crate::state::camp::member(
            kiln_core::implementation::campaign::MemberSelector::WholeChange {
                change: change.into(),
            },
            kiln_core::implementation::campaign::WorkflowProfile::NoSpecDelta,
            goal,
        )?],
        max_concurrency: crate::state::camp::EXAMPLE_CONCURRENCY,
        max_outstanding_decisions: crate::state::camp::EXAMPLE_OUTSTANDING_DECISIONS,
        parent_budget_id: crate::state::camp::identity("synthetic-parent-budget-not-observed")?,
        agent_definition: crate::state::camp::identity("synthetic-agent-definition")?,
        require_one_writer_per_repository: true,
    };
    let path = root.join(format!("{campaign_id}.contract.json"));
    std::fs::write(&path, serde_json::to_vec(&contract)?)?;
    Ok(serde_json::json!({"contract": path, "delivery_route": "native_git"}))
}

/// A control profile granting the synthetic operator every command over the
/// synthetic campaign and two frozen synthetic definitions.
pub(crate) fn build(
    root: &std::path::Path,
    database: &std::path::Path,
) -> crate::app::Result<kiln_web_service::campaign_controls::Controls> {
    let specs = [
        (
            crate::state::camp::START_PREVIEW_ID,
            "synthetic-next",
            kiln_core::implementation::campaign::CompletionGoal::NativeLifecycleComplete,
        ),
        (
            crate::state::camp::UNSUPPORTED_ID,
            "synthetic-pull-request",
            kiln_core::implementation::campaign::CompletionGoal::VerifiedPullRequest,
        ),
    ];
    let definitions = specs
        .into_iter()
        .map(|(campaign_id, change, goal)| write_definition(root, campaign_id, change, goal))
        .collect::<crate::app::Result<Vec<_>>>()?;
    let profile = root.join("synthetic-campaign-controls.json");
    std::fs::write(
        &profile,
        serde_json::to_vec(&serde_json::json!({
            "schema": "kiln.web-campaign-controls.v1",
            "campaign_database": database,
            "grants": [{
                "principal": crate::app::ACTOR,
                "campaigns": [
                    crate::state::camp::SELECTED_ID,
                    crate::state::camp::START_PREVIEW_ID,
                    crate::state::camp::UNSUPPORTED_ID
                ],
                "commands": ["start", "continue", "pause", "cancel", "issue_decision", "resolve_decision"],
                "review_roles": [crate::state::camp::REVIEW_ROLE],
            }],
            "definitions": definitions,
        }))?,
    )?;
    Ok(kiln_web_service::campaign_controls::Controls::new(
        &profile,
        Some(database),
    )?)
}

pub(crate) fn response(
    database: &std::path::Path,
    method: &str,
    target: &str,
) -> crate::app::Result<kiln_web_service::engine::ApiResponse> {
    if method != "GET" {
        return Ok(crate::app::error(405, "Campaign projections are read-only"));
    }
    let allowed = [
        crate::state::camp::SELECTED_ID,
        crate::state::camp::START_PREVIEW_ID,
        crate::state::camp::UNSUPPORTED_ID,
    ];
    let Some(campaign_id) = target
        .strip_prefix("/api/implementation/campaigns?campaign=")
        .filter(|id| allowed.contains(id))
    else {
        return Ok(crate::app::error(
            404,
            "Only the named synthetic campaigns exist in this disconnected workspace",
        ));
    };
    let resources = crate::state::inv::projection(false)?;
    let Some(projection) = kiln_web_service::inventory::read_campaign_projection_with_inventory(
        database,
        campaign_id,
        Some(&resources),
    )?
    else {
        return Ok(crate::app::error(
            404,
            "This synthetic campaign has not been started",
        ));
    };
    Ok(crate::app::json(200, serde_json::to_value(projection)?))
}
