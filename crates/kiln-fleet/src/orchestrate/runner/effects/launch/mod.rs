//! Binding a reserved attempt to a Herdr session.

mod rebind;

pub(crate) struct PlaceTarget<'a> {
    pub(crate) attempt: &'a kiln_types::ContentId,
    pub(crate) fence: u64,
}

pub(super) struct ResolvedPlacement<'a> {
    pub(super) record: kiln_impl_core::ImplementationAttempt,
    pub(super) reservation: kiln_impl_core::DispatchReservation,
    pub(super) machine: &'a kiln_adapter_herdr::HerdrMachine,
}

struct BindContext<'a> {
    target: &'a PlaceTarget<'a>,
    context: &'a super::EffectContext<'a>,
    config: &'a crate::config::FleetConfig,
    pressure_policy: &'a kiln_adapter_herdr::PressurePolicy,
    work_id: Option<String>,
}

impl super::super::cycle::Dispatcher {
    pub(crate) fn place(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        target: &PlaceTarget<'_>,
        context: &super::EffectContext<'_>,
        deferred: &mut super::super::cycle::DeferredQueue,
    ) -> Result<bool, String> {
        let config = std::sync::Arc::clone(&self.service.config);
        let record = self
            .store
            .attempt(target.attempt)?
            .ok_or("attempt is not retained")?;
        let work_id = Some(record.work_identity.as_str().to_owned());
        let work = self
            .store
            .active_work(target.attempt, target.fence, context.now_ms)?;
        let Some(plan) = self.store.dispatch_plan(target.attempt)? else {
            return self.defer_place(
                target.attempt,
                deferred,
                work_id,
                "attempt has no dispatch plan",
            );
        };
        let Some(reservation) = record.dispatch.clone() else {
            return self.defer_place(
                target.attempt,
                deferred,
                work_id,
                "attempt has no reservation",
            );
        };
        if !kiln_impl_core::admit_dispatch_plan(&work, &record, &plan)
            .is_ok_and(|identity| identity == reservation.plan)
        {
            return self.defer_place(
                target.attempt,
                deferred,
                work_id,
                "reservation changed during placement",
            );
        }
        let is_explicit_placement = match self.store.fleet_check_explicit_launch(
            target.attempt,
            target.fence,
            context.now_ms,
        ) {
            Ok(explicit) => explicit.is_some(),
            Err(error) => return self.defer_place(target.attempt, deferred, work_id, &error),
        };
        let inventory = herdr.inventory();
        let Some(initial_machine) =
            super::super::helpers::blueprint::planned_machine(inventory, &plan, &record, &work)
        else {
            return self.defer_place(
                target.attempt,
                deferred,
                work_id,
                "no inventory machine matches the planned workspace",
            );
        };
        let pressure_policy = super::super::helpers::constants::default_pressure_policy();
        let resolved = match self.maybe_rebalance_placement(
            &work,
            ResolvedPlacement {
                record,
                reservation,
                machine: initial_machine,
            },
            is_explicit_placement,
            &rebind::RebalanceContext {
                inventory,
                target,
                context,
                config: &config,
                pressure_policy: &pressure_policy,
            },
        )? {
            Ok(resolved) => resolved,
            Err(reason) => return self.defer_place(target.attempt, deferred, work_id, &reason),
        };
        self.bind_reserved_session(
            herdr,
            &resolved,
            &BindContext {
                target,
                context,
                config: &config,
                pressure_policy: &pressure_policy,
                work_id,
            },
            deferred,
        )
    }

    fn defer_place(
        &mut self,
        attempt: &kiln_types::ContentId,
        deferred: &mut super::super::cycle::DeferredQueue,
        work_id: Option<String>,
        reason: &str,
    ) -> Result<bool, String> {
        crate::log::info(
            "dispatch.place_deferred",
            serde_json::json!({ "attempt": attempt, "reason": reason }),
        );
        deferred.push(crate::controls::DeferredItem {
            work: work_id,
            reason: reason.to_owned(),
        });
        let clear_op = crate::gateway::core::mux::dispatch_op::InternalDispatchOp::ClearPlacing {
            attempt: attempt.clone(),
        };
        match self
            .service
            .replicate_dispatch_op::<bool>(&clear_op, (self.service.clock)())?
        {
            Some(_) => {}
            None => {
                self.store.fleet_clear_placing(attempt)?;
            }
        }
        Ok(false)
    }

    fn bind_reserved_session(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        resolved: &ResolvedPlacement<'_>,
        bind_ctx: &BindContext<'_>,
        deferred: &mut super::super::cycle::DeferredQueue,
    ) -> Result<bool, String> {
        if self.service.is_machine_draining(&resolved.machine.label) {
            return self.defer_place(
                bind_ctx.target.attempt,
                deferred,
                bind_ctx.work_id.clone(),
                &format!("planned machine {} is draining", resolved.machine.label),
            );
        }
        let only = single_machine_occupancy(bind_ctx.context.occupancy, &resolved.machine.label);
        let Some(chosen) = kiln_adapter_herdr::place_with_policy(
            herdr.inventory(),
            &only,
            &bind_ctx.config.dispatch.kinds,
            bind_ctx.context.now_ms,
            bind_ctx.pressure_policy,
        ) else {
            return self.defer_place(
                bind_ctx.target.attempt,
                deferred,
                bind_ctx.work_id.clone(),
                "the planned machine has no free slot within resource ceilings",
            );
        };
        let placement = kiln_fleet_core::Placement {
            attempt: bind_ctx.target.attempt.clone(),
            fence: bind_ctx.target.fence,
            work: resolved.record.work_identity.clone(),
            work_revision: resolved.record.work_revision,
            machine: chosen.machine.clone(),
            kind: chosen.kind.as_str().to_owned(),
        };
        let bind_op =
            crate::gateway::core::mux::dispatch_op::InternalDispatchOp::BindReservedSession {
                placement: placement.clone().into(),
                reservation_id: resolved.reservation.effect_id.clone(),
            };
        let bind_result = match self
            .service
            .replicate_dispatch_op::<kiln_fleet_core::FleetSession>(
                &bind_op,
                bind_ctx.context.now_ms,
            ) {
            Ok(Some(session)) => Ok(session),
            Ok(None) => self.store.fleet_bind_reserved_session(
                placement,
                &resolved.reservation.effect_id,
                bind_ctx.context.now_ms,
            ),
            Err(error) => Err(error),
        };
        let session = match bind_result {
            Ok(session) => session,
            Err(error) => {
                return self.defer_place(
                    bind_ctx.target.attempt,
                    deferred,
                    bind_ctx.work_id.clone(),
                    &error,
                );
            }
        };
        crate::log::info(
            "dispatch.placed",
            serde_json::json!({ "attempt": bind_ctx.target.attempt, "session": session.identity, "machine": chosen.machine, "kind": chosen.kind.as_str() }),
        );
        self.advance_placing(herdr, &session.identity, bind_ctx.context.now_ms);
        Ok(true)
    }
}

fn single_machine_occupancy(
    occupancy: &kiln_adapter_herdr::Occupancy,
    machine_label: &str,
) -> kiln_adapter_herdr::Occupancy {
    kiln_adapter_herdr::Occupancy {
        machines: occupancy
            .machines
            .iter()
            .filter(|(label, _)| label.as_str() == machine_label)
            .map(|(label, load)| (label.clone(), load.clone()))
            .collect(),
        pressure: occupancy
            .pressure
            .iter()
            .filter(|(label, _)| label.as_str() == machine_label)
            .map(|(label, reading)| (label.clone(), reading.clone()))
            .collect(),
    }
}
