//! Inline confirmation prompt execution for witness-backed operator mutations.

type ActionFormatter = fn(&serde_json::Value) -> String;
type ActionOutcome = (Result<serde_json::Value, String>, Option<ActionFormatter>);

pub(super) fn handle_pending(
    client: &ureq::Agent,
    state: &mut crate::cockpit::core::store::UiState,
    pending: crate::cockpit::core::model::PendingConfirm,
    key: crossterm::event::KeyEvent,
    context: &crate::runtime::ProcessContext,
) -> super::LoopControl {
    if key.code == crossterm::event::KeyCode::Esc {
        state.pending = None;
        state.notice = Some("Cancelled.".to_owned());
        return super::LoopControl::Continue;
    }
    let crossterm::event::KeyCode::Char(ch) = key.code else {
        return super::LoopControl::Continue;
    };
    match ch {
        'y' | 'Y' => execute_pending(client, state, pending, context),
        'n' | 'N' => {
            state.pending = None;
            state.notice = Some("Cancelled.".to_owned());
            super::LoopControl::Continue
        }
        _ => super::LoopControl::Continue,
    }
}

fn execute_pending(
    client: &ureq::Agent,
    state: &mut crate::cockpit::core::store::UiState,
    pending: crate::cockpit::core::model::PendingConfirm,
    context: &crate::runtime::ProcessContext,
) -> super::LoopControl {
    state.pending = None;
    let now_ms = context.clock.unix_now_ms();
    if !state.is_fresh(now_ms) {
        state.notice = Some(format!(
            "BLOCKED (kiln-ui-core): snapshot stale (> {}ms); press r to refresh",
            kiln_ui_core::safety::CONTROL_FRESHNESS_MS
        ));
        return super::LoopControl::Continue;
    }
    let (result, custom_formatter) = run_action(client, &state.url, pending);
    match result {
        Ok(val) => {
            state.notice = Some(match custom_formatter {
                Some(format_fn) => format_fn(&val),
                None => "Operator action applied.".to_owned(),
            });
            super::LoopControl::RefreshNow
        }
        Err(err) => {
            state.notice = Some(format!("Action failed: {err}"));
            super::LoopControl::Continue
        }
    }
}

fn post_plain(
    client: &ureq::Agent,
    url: &str,
    path: &str,
    payload: &serde_json::Value,
) -> ActionOutcome {
    (
        crate::cockpit::sync::http::post_fleet_action(client, url, path, payload),
        None,
    )
}

fn run_action(
    client: &ureq::Agent,
    url: &str,
    pending: crate::cockpit::core::model::PendingConfirm,
) -> ActionOutcome {
    match pending {
        crate::cockpit::core::model::PendingConfirm::Drain(witness) => {
            run_drain(client, url, witness)
        }
        crate::cockpit::core::model::PendingConfirm::Pause(witness) => {
            let inner = witness.into_inner();
            let path = format!("/machines/{}/pause", inner.machine.as_str());
            let body = serde_json::json!({ "reason": "kiln cockpit operator pause" });
            post_plain(client, url, &path, &body)
        }
        crate::cockpit::core::model::PendingConfirm::Resume(witness) => {
            let inner = witness.into_inner();
            let path = format!("/machines/{}/resume", inner.machine.as_str());
            post_plain(client, url, &path, &serde_json::json!({}))
        }
        crate::cockpit::core::model::PendingConfirm::DispatchPause(witness) => {
            run_dispatch_toggle(client, url, witness)
        }
        crate::cockpit::core::model::PendingConfirm::RenewClaim { witness, .. } => {
            run_claim_renew(client, url, witness)
        }
        crate::cockpit::core::model::PendingConfirm::ReleaseClaim { witness, .. } => {
            run_claim_release(client, url, witness)
        }
        crate::cockpit::core::model::PendingConfirm::CairnSyncAll(_witness) => (
            crate::cockpit::sync::http::post_fleet_action(
                client,
                url,
                "/projects/sync-cairns",
                &serde_json::json!({}),
            ),
            Some(crate::cockpit::parse::cairn::format_sync_response),
        ),
        crate::cockpit::core::model::PendingConfirm::SlurmCairnDagPlan(witness) => {
            run_dag_plan(client, url, witness)
        }
        crate::cockpit::core::model::PendingConfirm::SlurmCairnDagLaunch(witness) => {
            run_dag_launch(client, url, witness)
        }
        crate::cockpit::core::model::PendingConfirm::MergeTrainPause(witness) => {
            let body = serde_json::json!({
                "actor": witness.into_inner().actor,
                "reason": "operator pause"
            });
            post_plain(client, url, "/merge-train/pause", &body)
        }
        crate::cockpit::core::model::PendingConfirm::MergeTrainResume(witness) => {
            let body = serde_json::json!({ "actor": witness.into_inner().actor });
            post_plain(client, url, "/merge-train/resume", &body)
        }
        crate::cockpit::core::model::PendingConfirm::MergeTrainFlush(_witness) => {
            let body = serde_json::json!({ "actor": "kiln-cockpit-tui" });
            post_plain(client, url, "/merge-train/flush", &body)
        }
    }
}

fn run_drain(
    client: &ureq::Agent,
    url: &str,
    witness: kiln_core::fleet::action_witnesses::VerifiedMachineDrain,
) -> ActionOutcome {
    let inner = witness.into_inner();
    let path = format!("/machines/{}/drain", inner.machine.as_str());
    let body = serde_json::json!({
        "draining": inner.draining,
        "reason": "kiln cockpit operator action"
    });
    post_plain(client, url, &path, &body)
}

fn run_dispatch_toggle(
    client: &ureq::Agent,
    url: &str,
    witness: kiln_core::fleet::action_witnesses::VerifiedDispatchToggle,
) -> ActionOutcome {
    let should_pause = witness.into_inner().pause;
    let path = if should_pause {
        "/dispatch/pause"
    } else {
        "/dispatch/resume"
    };
    let body = serde_json::json!({ "reason": "kiln cockpit operator action" });
    post_plain(client, url, path, &body)
}

fn run_claim_renew(
    client: &ureq::Agent,
    url: &str,
    witness: kiln_core::fleet::action_witnesses::VerifiedClaimRenew,
) -> ActionOutcome {
    let inner = witness.into_inner();
    let path = format!("/claims/{}/renew", inner.identity.as_str());
    let body = serde_json::json!({
        "fence": inner.fence,
        "lease_minutes": crate::cockpit::core::text::CLAIM_RENEW_MINUTES
    });
    post_plain(client, url, &path, &body)
}

fn run_claim_release(
    client: &ureq::Agent,
    url: &str,
    witness: kiln_core::fleet::action_witnesses::VerifiedClaimRelease,
) -> ActionOutcome {
    let inner = witness.into_inner();
    let path = format!("/claims/{}/release", inner.identity.as_str());
    let body = serde_json::json!({
        "fence": inner.fence,
        "note": "released from kiln cockpit"
    });
    post_plain(client, url, &path, &body)
}

fn run_dag_plan(
    client: &ureq::Agent,
    url: &str,
    witness: kiln_core::fleet::action_witnesses::VerifiedSlurmCairnDagPlan,
) -> ActionOutcome {
    let inner = witness.into_inner();
    let mut payload = serde_json::json!({
        "repository": inner.repository.as_str(),
        "agent_kind": inner.agent_kind,
        "dry_run": true,
    });
    if let Some(obj) = payload.as_object_mut() {
        if let Some(cid) = inner.root_change_id {
            obj.insert(
                "root_change_id".to_owned(),
                serde_json::Value::String(cid.into_inner()),
            );
        }
        if let Some(part) = inner.partition {
            obj.insert("partition".to_owned(), serde_json::Value::String(part));
        }
    }
    let result = crate::cockpit::sync::http::post_fleet_action(
        client,
        url,
        "/slurm/cairn-dag/launch",
        &payload,
    );
    (
        result,
        Some(crate::cockpit::parse::slurm::format_dag_response),
    )
}

fn run_dag_launch(
    client: &ureq::Agent,
    url: &str,
    witness: kiln_core::fleet::action_witnesses::VerifiedSlurmCairnDagLaunch,
) -> ActionOutcome {
    let inner = witness.into_inner();
    let mut payload = serde_json::json!({
        "repository": inner.repository.as_str(),
        "agent_kind": inner.agent_kind,
        "partition": inner.partition,
        "dry_run": false,
    });
    if let Some(obj) = payload.as_object_mut()
        && let Some(cid) = inner.root_change_id
    {
        obj.insert(
            "root_change_id".to_owned(),
            serde_json::Value::String(cid.into_inner()),
        );
    }
    let result = crate::cockpit::sync::http::post_fleet_action(
        client,
        url,
        "/slurm/cairn-dag/launch",
        &payload,
    );
    (
        result,
        Some(crate::cockpit::parse::slurm::format_dag_response),
    )
}
