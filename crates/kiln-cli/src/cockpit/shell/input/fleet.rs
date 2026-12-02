//! Machine, dispatch, and claim operator action staging.

const OPERATOR_ACTOR: &str = "kiln-cockpit-tui";
const OPERATOR_ROLE: &str = "tui-operator";

pub(super) fn handle_action(
    state: &mut crate::cockpit::core::store::UiState,
    code: crossterm::event::KeyCode,
    context: &crate::runtime::ProcessContext,
) -> Option<super::LoopControl> {
    let crossterm::event::KeyCode::Char(ch) = code else {
        return None;
    };
    match ch {
        'd' => {
            request_drain(state);
            Some(super::LoopControl::Continue)
        }
        'P' => {
            request_machine_pause_toggle(state);
            Some(super::LoopControl::Continue)
        }
        'p' => {
            request_dispatch_toggle(state);
            Some(super::LoopControl::Continue)
        }
        'R' => {
            request_claim_renew(state, context);
            Some(super::LoopControl::Continue)
        }
        'x' => {
            request_claim_release(state);
            Some(super::LoopControl::Continue)
        }
        _ => None,
    }
}

fn operator_auth() -> kiln_core::fleet::action_witnesses::CallerAuthContext<'static> {
    kiln_core::fleet::action_witnesses::CallerAuthContext::peer_operator(
        OPERATOR_ACTOR,
        OPERATOR_ROLE,
    )
}

fn request_drain(state: &mut crate::cockpit::core::store::UiState) {
    if state.view != crate::cockpit::core::args::Tab::Machines {
        return;
    }
    let Some((machine, should_drain)) = state
        .filtered_machines()
        .get(state.selected())
        .map(|row| (row.name.clone(), !row.draining))
    else {
        return;
    };
    let auth = operator_auth();
    match kiln_core::fleet::action_witnesses::prove_machine_drain(&auth, &machine, should_drain) {
        Ok(witness) => {
            let label = witness.as_inner().machine.as_str().to_owned();
            state.pending = Some(crate::cockpit::core::model::PendingConfirm::Drain(witness));
            state.notice = Some(format!(
                "Confirm {} {label}? [y/n]",
                if should_drain { "DRAIN" } else { "UNDRAIN" },
            ));
        }
        Err(block) => {
            state.notice = Some(block.reason());
        }
    }
}

fn request_machine_pause_toggle(state: &mut crate::cockpit::core::store::UiState) {
    if state.view != crate::cockpit::core::args::Tab::Machines {
        return;
    }
    let Some((machine, should_pause, is_degraded)) =
        state.filtered_machines().get(state.selected()).map(|row| {
            let is_degraded = row.drift_state.as_deref() == Some("degraded")
                || state
                    .machine_drift
                    .get(&row.name)
                    .and_then(|drift| drift.drift_state.as_deref())
                    == Some("degraded");
            (row.name.clone(), row.pause_reason.is_none(), is_degraded)
        })
    else {
        return;
    };
    if should_pause {
        stage_machine_pause(state, &machine);
    } else {
        stage_machine_resume(state, &machine, is_degraded);
    }
}

fn stage_machine_pause(state: &mut crate::cockpit::core::store::UiState, machine: &str) {
    let auth = operator_auth();
    let unavailable: std::collections::BTreeSet<String> = state
        .snapshot
        .machines
        .iter()
        .filter(|row| row.pause_reason.is_some() || row.draining || row.health != "available")
        .map(|row| row.name.clone())
        .collect();
    match kiln_core::fleet::action_witnesses::prove_machine_pause(
        &auth,
        machine,
        &state.extras.disruption_budgets,
        &unavailable,
    ) {
        Ok(witness) => {
            let label = witness.as_inner().machine.as_str().to_owned();
            state.pending = Some(crate::cockpit::core::model::PendingConfirm::Pause(witness));
            state.notice = Some(format!("Confirm PAUSE {label}? [y/n]"));
        }
        Err(block) => {
            state.notice = Some(block.reason());
        }
    }
}

fn stage_machine_resume(
    state: &mut crate::cockpit::core::store::UiState,
    machine: &str,
    is_degraded: bool,
) {
    let auth = operator_auth();
    match kiln_core::fleet::action_witnesses::prove_machine_resume(&auth, machine, is_degraded) {
        Ok(witness) => {
            let label = witness.as_inner().machine.as_str().to_owned();
            state.pending = Some(crate::cockpit::core::model::PendingConfirm::Resume(witness));
            state.notice = Some(format!("Confirm RESUME {label}? [y/n]"));
        }
        Err(block) => {
            state.notice = Some(block.reason());
        }
    }
}

fn request_dispatch_toggle(state: &mut crate::cockpit::core::store::UiState) {
    let should_pause = state.snapshot.dispatch_state != "paused";
    let auth = operator_auth();
    match kiln_core::fleet::action_witnesses::prove_dispatch_toggle(
        &auth,
        &state.snapshot.dispatch_state,
        should_pause,
    ) {
        Ok(witness) => {
            state.pending = Some(crate::cockpit::core::model::PendingConfirm::DispatchPause(
                witness,
            ));
            state.notice = Some(format!(
                "Confirm {} fleet dispatch? [y/n]",
                if should_pause { "PAUSE" } else { "RESUME" }
            ));
        }
        Err(block) => {
            state.notice = Some(block.reason());
        }
    }
}

fn request_claim_renew(
    state: &mut crate::cockpit::core::store::UiState,
    context: &crate::runtime::ProcessContext,
) {
    if state.view != crate::cockpit::core::args::Tab::Claims {
        return;
    }
    let Some((identity, fence, scope, is_open, expires_ms)) =
        state.filtered_claims().get(state.selected()).map(|claim| {
            let is_open = claim
                .state
                .as_deref()
                .is_none_or(|status| status.eq_ignore_ascii_case("open"));
            (
                claim.identity.clone(),
                claim.fence,
                claim.scope.clone(),
                is_open,
                claim.expires_ms,
            )
        })
    else {
        return;
    };
    let auth = operator_auth();
    let now_ms = if state.snapshot.observed_at_ms > 0 {
        state.snapshot.observed_at_ms
    } else {
        context.clock.unix_now_ms()
    };
    match kiln_core::fleet::action_witnesses::prove_claim_renew(
        &auth,
        &kiln_core::fleet::action_witnesses::ClaimRenewInput {
            identity: &identity,
            fence,
            is_open,
            expires_ms,
            now_ms,
            holder_host: None,
        },
    ) {
        Ok(witness) => {
            state.pending = Some(crate::cockpit::core::model::PendingConfirm::RenewClaim {
                witness,
                scope: scope.clone(),
            });
            state.notice = Some(format!(
                "Confirm RENEW +{}m on {scope} (fence {fence})? [y/n]",
                crate::cockpit::core::text::CLAIM_RENEW_MINUTES
            ));
        }
        Err(block) => {
            state.notice = Some(block.reason());
        }
    }
}

fn request_claim_release(state: &mut crate::cockpit::core::store::UiState) {
    if state.view != crate::cockpit::core::args::Tab::Claims {
        return;
    }
    let Some((identity, fence, scope, is_open)) =
        state.filtered_claims().get(state.selected()).map(|claim| {
            let is_open = claim
                .state
                .as_deref()
                .is_none_or(|status| status.eq_ignore_ascii_case("open"));
            (
                claim.identity.clone(),
                claim.fence,
                claim.scope.clone(),
                is_open,
            )
        })
    else {
        return;
    };
    let auth = operator_auth();
    match kiln_core::fleet::action_witnesses::prove_claim_release(
        &auth, &identity, fence, is_open, None,
    ) {
        Ok(witness) => {
            state.pending = Some(crate::cockpit::core::model::PendingConfirm::ReleaseClaim {
                witness,
                scope: scope.clone(),
            });
            state.notice = Some(format!(
                "Confirm RELEASE claim {scope} (fence {fence})? [y/n]"
            ));
        }
        Err(block) => {
            state.notice = Some(block.reason());
        }
    }
}
