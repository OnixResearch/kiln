pub(super) struct RenderState<'a> {
    pub(super) config: Option<&'a super::RecoveryConfig>,
    pub(super) database: &'a std::path::Path,
    pub(super) work: Option<&'a kiln_core::implementation::WorkLedger>,
    pub(super) ledger: &'a kiln_core::implementation::AttemptLedger,
    pub(super) attempt: &'a kiln_core::implementation::ImplementationAttempt,
    pub(super) is_admitted: bool,
}

pub(super) fn execute_command(
    config: Option<&super::RecoveryConfig>,
    database: &std::path::Path,
    attempt: &kiln_core::implementation::ImplementationAttempt,
    command: &super::RecoveryCommand,
    is_admitted: bool,
) -> crate::engine::ApiResponse {
    let Some(config) = config else {
        return super::error(503, "dispatch_recovery_input_not_configured");
    };
    if !is_admitted || command.request_digest != config.request_digest {
        return super::error(409, "dispatch_recovery_not_admitted");
    }
    let Some(reservation) = attempt.dispatch.as_ref() else {
        return super::error(409, "dispatch_recovery_not_admitted");
    };
    super::replay::recover_original(&super::replay::RecoverInput {
        config,
        database,
        identity: &attempt.identity,
        fence: attempt.fence,
        work: &attempt.work_identity,
        plan: &reservation.plan,
    })
}

pub(super) fn render_observation(state: &RenderState<'_>) -> crate::engine::ApiResponse {
    let mut value = match super::observe::observation(state.work, state.ledger, state.attempt) {
        Ok(value) => value,
        Err(code) => return super::error(503, code),
    };
    if let Some(object) = value.as_object_mut() {
        object.insert(
            "can_recover".to_owned(),
            serde_json::json!(state.is_admitted),
        );
        if let Some(config) = state.config.filter(|_| state.is_admitted) {
            object.insert(
                "request_digest".to_owned(),
                serde_json::json!(config.request_digest),
            );
        }
    }
    if let Some(config) = state.config {
        let ctx = super::admit::AdmissionContext {
            config,
            database: state.database,
            work: state.work,
            ledger: state.ledger,
            attempt: state.attempt,
        };
        if super::admit::pinned_request_admitted(&ctx) {
            attach_planned_graph(&mut value, config);
        }
    }
    let body = match serde_json::to_vec(&value) {
        Ok(body) if body.len() <= super::MAX_RESPONSE_BYTES => body,
        Ok(_) => return super::error(503, "dispatch_recovery_byte_bound"),
        Err(_) => return super::error(503, "dispatch_recovery_malformed"),
    };
    crate::engine::ApiResponse {
        status: 200,
        content_type: "application/json",
        body,
        download_name: None,
        headers: Vec::new(),
    }
}

fn attach_planned_graph(value: &mut serde_json::Value, config: &super::RecoveryConfig) {
    let graph = serde_json::json!({
        "nodes": config.request.graph.nodes.iter().map(|node| serde_json::json!({
            "id": node.id, "kind": node.kind,
        })).collect::<Vec<_>>(),
        "edges": config.request.graph.edges.iter().map(|edge| serde_json::json!({
            "source": edge.source, "target": edge.target,
        })).collect::<Vec<_>>(),
    });
    if serde_json::to_vec(&graph).is_ok_and(|bytes| bytes.len() <= super::MAX_RESPONSE_BYTES / 2) {
        value["planned_graph"] = graph;
        value["planned_graph_source"] = serde_json::json!("operator_pinned_request");
    } else {
        value["planned_graph_status"] = serde_json::json!("exceeds_response_bound");
    }
}
