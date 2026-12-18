//! Merge-train status, queue mutation, pause/resume, reorder, flush, derivation, and proof endpoints.

mod intake;
mod ops;

pub(super) fn into_derivation_ref(
    input: kiln_fleet_core::wire_types::MergeTrainDerivationInput,
) -> kiln_review_core::merge_train::TransformDerivationRef {
    kiln_review_core::merge_train::TransformDerivationRef {
        derivation_blake3: input.derivation_blake3,
        parent_tree_blake3: input.parent_tree_blake3,
        output_tree_blake3: input.output_tree_blake3,
        op_kind: input.op_kind,
        early_cutoff_hit: input.early_cutoff_hit,
    }
}

pub(super) fn validate_merge_train_actor(
    raw: Option<&str>,
) -> Result<String, crate::gateway::core::ReplyErr> {
    let Some(raw) = raw else {
        return Err(crate::gateway::core::err_reply(
            400,
            "merge_train_empty_actor",
            "caller actor identity is required for merge train mutations",
        ));
    };
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("anonymous")
        || trimmed.eq_ignore_ascii_case("anon")
        || trimmed.eq_ignore_ascii_case("unknown")
    {
        return Err(crate::gateway::core::err_reply(
            400,
            "merge_train_empty_actor",
            "caller actor identity must be a non-empty non-anonymous identity",
        ));
    }
    if trimmed.len() > kiln_review_core::merge_train::MAX_IDENT_BYTES
        || trimmed.chars().any(char::is_control)
    {
        return Err(crate::gateway::core::err_reply(
            400,
            "merge_train_invalid_actor",
            "caller actor identity exceeds bounds or contains control characters",
        ));
    }
    Ok(trimmed.to_owned())
}

pub(super) const fn empty_command_outcome() -> kiln_review_core::merge_train::CommandOutcome {
    kiln_review_core::merge_train::CommandOutcome {
        effects: Vec::new(),
        queue_position: None,
        planned_batch: None,
    }
}

pub(super) fn merge_train_reply(
    actor: &str,
    machine: &str,
    status: &kiln_review_core::merge_train::MergeTrainStatus,
    outcome: &kiln_review_core::merge_train::CommandOutcome,
) -> crate::http::Response {
    crate::http::Response::new(
        200,
        serde_json::json!({
            "actor": actor,
            "authenticated_as": machine,
            "status": status,
            "outcome": outcome,
        }),
    )
}
