//! Queued auto-rebalancing for automatic (non-pinned) reservations.

pub(super) struct RebalanceContext<'a> {
    pub(super) inventory: &'a kiln_adapter_herdr::HerdrInventory,
    pub(super) target: &'a super::PlaceTarget<'a>,
    pub(super) context: &'a super::super::EffectContext<'a>,
    pub(super) config: &'a crate::config::FleetConfig,
    pub(super) pressure_policy: &'a kiln_adapter_herdr::PressurePolicy,
}

struct RebalanceInput<'a> {
    inventory: &'a kiln_adapter_herdr::HerdrInventory,
    attempt: &'a kiln_types::ContentId,
    fence: u64,
    reservation_id: &'a kiln_types::EffectId,
    destination: &'a str,
    now_ms: u64,
}

impl super::super::super::cycle::Dispatcher {
    pub(super) fn maybe_rebalance_placement<'a>(
        &mut self,
        work: &kiln_impl_core::ImplementationWork,
        current: super::ResolvedPlacement<'a>,
        is_explicit_placement: bool,
        rebalance_ctx: &RebalanceContext<'a>,
    ) -> Result<Result<super::ResolvedPlacement<'a>, String>, String> {
        // Respect explicit operator placement pins (move/split); only auto-rebalance
        // Kiln-owned automatic reservations.
        if is_explicit_placement {
            return Ok(Ok(current));
        }
        let controls = self.service.controls_snapshot();
        let draining_set: std::collections::BTreeSet<String> =
            controls.draining_machines().into_iter().collect();
        let Some(decision) = kiln_adapter_herdr::evaluate_queued_rebalance(
            &current.machine.label,
            &work.repository,
            rebalance_ctx.inventory,
            rebalance_ctx.context.occupancy,
            &rebalance_ctx.config.dispatch.kinds,
            &draining_set,
            rebalance_ctx.context.now_ms,
            rebalance_ctx.pressure_policy,
        ) else {
            return Ok(Ok(current));
        };
        let input = RebalanceInput {
            inventory: rebalance_ctx.inventory,
            attempt: rebalance_ctx.target.attempt,
            fence: rebalance_ctx.target.fence,
            reservation_id: &current.reservation.effect_id,
            destination: &decision.to,
            now_ms: rebalance_ctx.context.now_ms,
        };
        match self.auto_rebalance_queued(&input) {
            Ok(()) => {
                crate::log::info(
                    "dispatch.auto_rebalanced",
                    serde_json::json!({
                        "attempt": rebalance_ctx.target.attempt,
                        "from": decision.from,
                        "to": decision.to,
                        "reason": decision.reason,
                        "from_score": decision.from_score,
                        "to_score": decision.to_score,
                    }),
                );
                self.reload_rebalanced_placement(
                    rebalance_ctx.inventory,
                    rebalance_ctx.target.attempt,
                    work,
                )
            }
            Err(error) => {
                crate::log::warn(
                    "dispatch.auto_rebalance_skipped",
                    serde_json::json!({
                        "attempt": rebalance_ctx.target.attempt,
                        "from": decision.from,
                        "to": decision.to,
                        "reason": decision.reason,
                        "error": error,
                    }),
                );
                Ok(Ok(current))
            }
        }
    }

    fn reload_rebalanced_placement<'a>(
        &mut self,
        inventory: &'a kiln_adapter_herdr::HerdrInventory,
        attempt: &kiln_types::ContentId,
        work: &kiln_impl_core::ImplementationWork,
    ) -> Result<Result<super::ResolvedPlacement<'a>, String>, String> {
        let record = self
            .store
            .attempt(attempt)?
            .ok_or("attempt disappeared after auto-rebalance")?;
        let Some(new_plan) = self.store.dispatch_plan(attempt)? else {
            return Ok(Err("rebalanced attempt has no dispatch plan".to_owned()));
        };
        let Some(new_res) = record.dispatch.clone() else {
            return Ok(Err("rebalanced attempt has no reservation".to_owned()));
        };
        let Some(new_machine) = super::super::super::helpers::blueprint::planned_machine(
            inventory, &new_plan, &record, work,
        ) else {
            return Ok(Err(
                "rebalanced workspace has no matching inventory machine".to_owned(),
            ));
        };
        Ok(Ok(super::ResolvedPlacement {
            record,
            reservation: new_res,
            machine: new_machine,
        }))
    }

    fn auto_rebalance_queued(&mut self, input: &RebalanceInput<'_>) -> Result<(), String> {
        let dest_machine = input
            .inventory
            .machine(input.destination)
            .ok_or_else(|| format!("destination {} is not in inventory", input.destination))?;
        let request = kiln_fleet_core::placement::MoveRequest {
            attempt: input.attempt.clone(),
            fence: input.fence,
            reservation: input.reservation_id.clone(),
            destination: input.destination.to_owned(),
        };
        let resolved_ws: std::cell::RefCell<Option<(String, kiln_types::ContentId)>> =
            std::cell::RefCell::new(None);
        let preview =
            self.store
                .fleet_prepare_move(&request, None, input.now_ms, |work, att, old| {
                    let pair =
                        prepare_rebalance_workspace(input.inventory, dest_machine, work, att, old)?;
                    resolved_ws.replace(Some(pair.clone()));
                    Ok(pair)
                })?;
        let expected = preview.plan.identity;
        if self.service.cluster().is_some() {
            let Some((source_machine, dest_workspace)) = resolved_ws.into_inner() else {
                return Err("cluster rebalance preview did not resolve destination workspace".to_owned());
            };
            let move_op =
                crate::gateway::core::mux::dispatch_op::InternalDispatchOp::PrepareMove {
                    request,
                    expected: Some(expected),
                    source_machine,
                    dest_workspace,
                };
            self.service
                .replicate_dispatch_op::<bool>(&move_op, input.now_ms)?;
            return Ok(());
        }
        self.store.fleet_prepare_move(
            &request,
            Some(&expected),
            input.now_ms,
            |work, att, old| {
                prepare_rebalance_workspace(input.inventory, dest_machine, work, att, old)
            },
        )?;
        Ok(())
    }
}

fn prepare_rebalance_workspace(
    inventory: &kiln_adapter_herdr::HerdrInventory,
    dest_machine: &kiln_adapter_herdr::HerdrMachine,
    work: &kiln_impl_core::ImplementationWork,
    attempt: &kiln_impl_core::ImplementationAttempt,
    old: &kiln_impl_core::ImplementationDispatchPlan,
) -> Result<(String, kiln_types::ContentId), String> {
    let source =
        super::super::super::helpers::blueprint::planned_machine(inventory, old, attempt, work)
            .ok_or("no enrolled host matches old reservation")?;
    let workspace =
        super::super::super::helpers::blueprint::interactive_plan(work, attempt, dest_machine)
            .map_err(|error| format!("rebalance workspace: {error}"))?
            .workspace
            .identity;
    Ok((source.label.clone(), workspace))
}
