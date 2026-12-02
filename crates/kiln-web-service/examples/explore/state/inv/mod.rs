//! Explicit synthetic/disconnected inventory input for the existing exploration shell.
//! This module never discovers providers, reserves capacity or looks up canonical work.
// r[impl kiln.inventory.consumers]

#[cfg(test)]
mod tests;

const EVALUATED_AT_MS: u64 = 2000;
pub(crate) const SYNTHETIC_WORK: &str =
    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SYNTHETIC_POLICY: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
/// The workflow revision source of this disconnected inventory.
const WORKFLOW_SOURCE: &str = "workflows";
/// The source generation the synthetic profile requires of every source.
const SYNTHETIC_GENERATION: u64 = 7;

fn parse_work_query(
    target: &str,
) -> std::result::Result<bool, kiln_web_service::engine::ApiResponse> {
    let query = target.split_once('?').map(|(_, q)| q).unwrap_or("");
    if query.is_empty() {
        return Ok(false);
    }
    let Some(work) = query.strip_prefix("work=") else {
        return Err(crate::app::error(
            400,
            "Only the exact optional work query is supported",
        ));
    };
    if !crate::app::cases::is_valid_hex64(work) {
        return Err(crate::app::error(
            400,
            "Expected one exact lowercase work BLAKE3 identity",
        ));
    }
    if work != SYNTHETIC_WORK {
        return Err(crate::app::error(
            404,
            "Requested work is not in this disconnected example; no canonical work lookup is performed",
        ));
    }
    Ok(true)
}

pub(crate) fn response(
    method: &str,
    target: &str,
) -> crate::app::Result<kiln_web_service::engine::ApiResponse> {
    if method != "GET" {
        return Ok(crate::app::error(405, "Inventory examples are read-only"));
    }
    let is_selected = match parse_work_query(target) {
        Ok(flag) => flag,
        Err(resp) => return Ok(resp),
    };
    Ok(crate::app::json(
        200,
        serde_json::to_value(projection(is_selected)?)?,
    ))
}

// r[impl kiln.cairn.workspace.agents.scenario.source]
/// The synthetic inventory beside a Cairn change detail. A failure stays a
/// named unavailable inventory and never fails the detail.
pub(crate) fn cairn_observation() -> kiln_web_service::cairn_workspace::agents::InventoryObservation
{
    match projection(false) {
        Ok(proj) => kiln_web_service::cairn_workspace::agents::InventoryObservation::Admitted(
            Box::new(proj),
        ),
        Err(_) => kiln_web_service::cairn_workspace::agents::InventoryObservation::Unavailable(
            "inventory_example_unavailable".into(),
        ),
    }
}

pub(crate) fn projection(
    is_selected: bool,
) -> crate::app::Result<kiln_core::inventory::InventoryProjection> {
    let mut input: kiln_web_service::inventory::InventoryInput =
        serde_json::from_str(include_str!(concat!(
            env!("KILN_WORKSPACE_ROOT"),
            "/fixtures/inventory/synthetic-v2.json"
        )))?;
    input.profile.principal = crate::app::ACTOR.into();
    input.snapshot.principal = crate::app::ACTOR.into();
    input.snapshot.synthetic = true;
    // Bind this explicitly fictional requirement to fictional work/policy identities.
    // It cannot be consumed by the real implementation-work attachment route.
    let mut needs: kiln_core::inventory::WorkNeeds = serde_json::from_str(include_str!(concat!(
        env!("KILN_WORKSPACE_ROOT"),
        "/fixtures/inventory/synthetic-work-needs-v2.json"
    )))?;
    needs.work_version = SYNTHETIC_WORK.into();
    needs.policy_ref = SYNTHETIC_POLICY.into();
    for policy in &mut input.snapshot.policies {
        policy.work_version = SYNTHETIC_WORK.into();
        policy.policy_ref = SYNTHETIC_POLICY.into();
    }
    for model in &mut input.snapshot.models {
        model.routing_policy_ref = Some(SYNTHETIC_POLICY.into());
    }
    add_workflow_revisions(&mut input)?;
    let attachment = if is_selected {
        Some(kiln_core::inventory::WorkNeedsAttachment::new(
            kiln_core::types::ContentId::from_blake3_hex(SYNTHETIC_WORK)
                .map_err(|_| "Invalid synthetic work identity")?,
            1,
            kiln_core::types::ContentId::from_blake3_hex(SYNTHETIC_POLICY)
                .map_err(|_| "Invalid synthetic policy identity")?,
            needs,
        )?)
    } else {
        None
    };
    Ok(input.project(crate::app::ACTOR, attachment.as_ref(), EVALUATED_AT_MS)?)
}

/// The Lattice `7fb6dc47` workflow revision slots capture, mapped by Kiln's
/// own reader into a workflow source in the agents source's window.
fn add_workflow_revisions(
    input: &mut kiln_web_service::inventory::InventoryInput,
) -> crate::app::Result {
    let window = input
        .snapshot
        .sources
        .iter()
        .find(|source| source.source == "agents")
        .ok_or("The synthetic inventory names no agents source")?;
    let source = kiln_core::inventory::SourceObservation {
        source: WORKFLOW_SOURCE.into(),
        producer: "lattice".into(),
        scope: window.scope.clone(),
        generation: SYNTHETIC_GENERATION,
        observed_at_ms: window.observed_at_ms,
        valid_until_ms: window.valid_until_ms,
        complete: true,
        next_page: None,
        unavailable_reason: None,
    };
    let joins = kiln_core::inventory::InventoryJoins {
        agents: "agents".into(),
        compute: "compute".into(),
        serving: "serving".into(),
    };
    let capture: &[u8] = include_bytes!(concat!(
        env!("KILN_WORKSPACE_ROOT"),
        "/fixtures/inventory/producers/lattice-workflows/workflow-4-second-revision.json"
    ));
    let fragment = kiln_adapter_lattice::workflow_revision_slots::map_workflow_revision_slots(
        &source,
        &joins,
        &[capture],
    )?;
    input
        .profile
        .sources
        .push(kiln_core::inventory::SourcePolicy {
            source: source.source.clone(),
            producer: source.producer.clone(),
            scope: source.scope.clone(),
            kind: kiln_core::inventory::InventoryKind::WorkflowRevisions,
            minimum_generation: SYNTHETIC_GENERATION,
        });
    input.snapshot.sources.push(source);
    input.snapshot.workflow_revisions = fragment.workflow_revisions;
    Ok(())
}
