//! Synthetic selected-campaign data in the disposable exploration workspace.
//! Canonical stores/projection are real; source observations and policies are fictional.

pub(crate) mod controls;
pub(crate) mod seed;
pub(crate) mod tasks;

#[cfg(test)]
mod cairntests;
#[cfg(test)]
mod tests;

pub(crate) const SELECTED_ID: &str = "synthetic-selected-cairn";
/// A startable synthetic definition: native lifecycle completion on a native route.
pub(crate) const START_PREVIEW_ID: &str = "synthetic-start-preview";
/// A verified pull request goal that the native no-PR route does not offer.
pub(crate) const UNSUPPORTED_ID: &str = "synthetic-unsupported-endpoint";
pub(crate) const EXAMPLE_CONCURRENCY: u16 = 1;
pub(crate) const EXAMPLE_OUTSTANDING_DECISIONS: u16 = 2;
pub(crate) const REVIEW_ROLE: &str = "synthetic-independent-review";
pub(crate) const REPOSITORY: &str = "synthetic/disconnected-cairn";

pub(crate) fn identity(label: &str) -> crate::app::Result<kiln_core::types::ContentId> {
    kiln_core::types::ContentId::from_blake3_hex(
        blake3::hash(label.as_bytes()).to_hex().to_string(),
    )
    .map_err(|error| format!("synthetic identity invalid: {error:?}").into())
}

pub(crate) fn core_ok<T, E: std::fmt::Debug>(
    result: std::result::Result<T, E>,
) -> crate::app::Result<T> {
    result.map_err(|error| format!("synthetic canonical work invalid: {error:?}").into())
}

pub(crate) fn member(
    selector: kiln_core::implementation::campaign::MemberSelector,
    profile: kiln_core::implementation::campaign::WorkflowProfile,
    goal: kiln_core::implementation::campaign::CompletionGoal,
) -> crate::app::Result<kiln_core::implementation::campaign::MemberBinding> {
    Ok(kiln_core::implementation::campaign::MemberBinding {
        selector,
        profile,
        profile_version: identity(&format!("synthetic-profile:{profile:?}"))?,
        repository_instructions: identity("synthetic-repository-instructions")?,
        policy: identity("synthetic-campaign-policy")?,
        required_checks: vec!["synthetic-independent-check".into()],
        required_reviews: if profile
            == kiln_core::implementation::campaign::WorkflowProfile::NoSpecDelta
        {
            Vec::new()
        } else {
            vec!["synthetic-independent-review".into()]
        },
        integration_policy: identity("synthetic-unqualified-integration-policy")?,
        goal,
        prerequisite_inclusion: false,
        context: Vec::new(),
    })
}

/// Catalog entries for the Cairn changes page over the synthetic stores.
pub(crate) fn examples() -> Vec<crate::app::cases::Example> {
    let change = |name: &str| {
        format!(
            "/?page=cairn&cairn_repository={}&cairn_change={name}",
            kiln_web_service::inventory::campaign_projection::repository_identity(REPOSITORY)
        )
    };
    vec![
        crate::app::cases::Example::new(
            "Cairn changes: filter, board and inspect next steps",
            "/?page=cairn",
            "Switch the change register between List and Board, filter by lane, blockers or open decisions, and open a change's next steps. Lanes summarize the least-advanced unit, not lifecycle authority. The canonical stores are disposable; no Cairn, worker or provider is contacted.",
        ),
        crate::app::cases::Example::new(
            "Prerequisite with a failed attempt",
            change("synthetic-planning"),
            "A needs attention: its attempt failed and its planning member waits with partial enumeration. Open its unit row for the attempt timeline and follow the dependency graph to B. All five stages stay separate.",
        ),
        crate::app::cases::Example::new(
            "Dependent task and its review wait",
            change("synthetic-assurance"),
            "B is ready to start and depends on A's exact work identity. Its next steps name the review owner; inspect the graph, open the prerequisite, or answer only the review decision the campaign inbox admits.",
        ),
        crate::app::cases::Example::new(
            "Superseded attempt and stale campaign binding",
            change("synthetic-ready"),
            "C is in progress on revision 2. Expand its unit to compare the historical revision 1 attempt with the active attempt. Its stale campaign binding names the replan owner; its empirical question stays read-only until the campaign can issue it.",
        ),
        crate::app::cases::Example::new(
            "Completion-only selection without canonical work",
            change("synthetic-lifecycle"),
            "D awaits work: selected for native lifecycle completion only, it has no canonical work or attempts. Inspect its member and open decision; All changes and Browse changes keep your register filters.",
        ),
    ]
}
