//! Advancing a `Placing` session to a started, prompted Herdr agent.

mod handover;

pub(super) struct PlacingSpec {
    pub(super) session: kiln_fleet_core::FleetSession,
    pub(super) attempt: kiln_impl_core::ImplementationAttempt,
    pub(super) work: kiln_impl_core::ImplementationWork,
    pub(super) explicit: Option<bool>,
    pub(super) base: String,
    pub(super) machine: kiln_adapter_herdr::HerdrMachine,
    pub(super) kind: kiln_adapter_herdr::AgentKind,
    pub(super) name: String,
    pub(super) branch: String,
    pub(super) path: String,
    pub(super) boot_env: super::super::helpers::blueprint::WorkerBootEnvironment,
}

/// Build the merged environment entries for a booted worker agent from the
/// inventory's explicit base environment and the worktree's Cargo isolation spec.
#[must_use]
pub(crate) fn agent_boot_env_entries(
    inventory: &kiln_adapter_herdr::HerdrInventory,
    boot_env: &super::super::helpers::blueprint::WorkerBootEnvironment,
) -> Vec<(String, String)> {
    let base = inventory.environment.entries();
    boot_env.merge_env_entries(&base)
}

impl super::super::cycle::Dispatcher {
    /// Bring a `Placing` session to a started, prompted agent. Every step is
    /// reconciled first, so a retry after an unknown outcome never creates a
    /// second worktree or agent.
    pub(crate) fn advance_placing(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        session_id: &kiln_types::ContentId,
        now_ms: u64,
    ) {
        if let Err(error) = self.try_advance_placing(herdr, session_id, now_ms) {
            crate::log::warn(
                "dispatch.placing_pending",
                serde_json::json!({ "session": session_id, "error": error }),
            );
        }
    }

    fn try_advance_placing(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        session_id: &kiln_types::ContentId,
        now_ms: u64,
    ) -> Result<(), String> {
        let Some(spec) = self.load_placing_spec(herdr, session_id, now_ms)? else {
            return Ok(());
        };
        // Admit the exact Dispatch request again before any credentialed launch.
        let auth_op = crate::gateway::core::mux::dispatch_op::InternalDispatchOp::AuthorizeLaunch {
            session_id: spec.session.identity.clone(),
        };
        match self.service.replicate_dispatch_op::<bool>(&auth_op, now_ms)? {
            Some(_) => {}
            None => {
                self.store
                    .fleet_authorize_launch(&spec.session.identity, now_ms)?;
            }
        }
        let agents = herdr
            .list_agents(&spec.machine.label)
            .map_err(|failure| failure.to_string())?;
        if let Some(agent) = agents.iter().find(|agent| {
            agent.name.as_deref() == Some(spec.name.as_str())
                && (spec.explicit.is_some() || agent.kind.is_some())
        }) {
            return self.adopt_existing_agent(herdr, &spec, agent, now_ms);
        }
        self.check_explicit_launch_preconditions(&spec, &agents)?;
        let worktrees = herdr
            .list_worktrees(&spec.machine.label, &spec.work.repository)
            .map_err(|failure| failure.to_string())?;
        if worktrees.iter().any(|worktree| worktree.path == spec.path) {
            self.record_observation(
                &spec.session.identity,
                kiln_fleet_core::Observation::StartFailed {
                    reason: "an unconfirmed worktree exists without a recorded pane".to_owned(),
                },
                now_ms,
            );
            return Ok(());
        }
        if spec.explicit.is_some() {
            let begin_op =
                crate::gateway::core::mux::dispatch_op::InternalDispatchOp::BeginExplicitLaunch {
                    session: Box::new(spec.session.clone()),
                };
            let began = match self
                .service
                .replicate_dispatch_op::<bool>(&begin_op, now_ms)?
            {
                Some(began) => began,
                None => self.store.fleet_begin_explicit_launch(&spec.session, now_ms)?,
            };
            if !began {
                return Err(
                    "explicit launch outcome requires exact provider observation before any retry"
                        .into(),
                );
            }
        }
        self.create_and_start_agent(herdr, &spec, now_ms)
    }

    fn load_placing_spec(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        session_id: &kiln_types::ContentId,
        now_ms: u64,
    ) -> Result<Option<PlacingSpec>, String> {
        let state = self.store.fleet_state()?;
        let session = state
            .sessions
            .sessions
            .get(session_id)
            .ok_or("session is not recorded")?
            .clone();
        if session.state != kiln_fleet_core::SessionState::Placing {
            return Ok(None);
        }
        let attempt = self
            .store
            .attempt(&session.attempt)?
            .ok_or("attempt is not retained")?;
        let work = self
            .store
            .active_work(&attempt.identity, attempt.fence, now_ms)?;
        let explicit =
            self.store
                .fleet_check_explicit_launch(&attempt.identity, attempt.fence, now_ms)?;
        let base = super::super::helpers::blueprint::git_base(&work)
            .ok_or("work has no exact git base commit")?;
        let machine = herdr
            .inventory()
            .machine(&session.machine)
            .cloned()
            .ok_or("session machine left the inventory")?;
        if explicit.is_some() {
            self.verify_explicit_reservation(herdr.inventory(), &machine, &attempt, &work)?;
        }
        let kind = kiln_adapter_herdr::AgentKind::parse(&session.kind)
            .ok_or("session kind is not admitted")?;
        let name = kiln_adapter_herdr::agent_name(&attempt.identity)?;
        let branch = kiln_fleet_core::branch_name(
            &work.identity().map_err(|error| error.message)?,
            &attempt.identity,
        );
        let path = super::super::helpers::blueprint::worktree_path(&machine, &attempt.identity)?;
        let boot_env = super::super::helpers::blueprint::worker_boot_environment(&path, None)?;
        Ok(Some(PlacingSpec {
            session,
            attempt,
            work,
            explicit,
            base,
            machine,
            kind,
            name,
            branch,
            path,
            boot_env,
        }))
    }

    fn verify_explicit_reservation(
        &mut self,
        inventory: &kiln_adapter_herdr::HerdrInventory,
        machine: &kiln_adapter_herdr::HerdrMachine,
        attempt: &kiln_impl_core::ImplementationAttempt,
        work: &kiln_impl_core::ImplementationWork,
    ) -> Result<(), String> {
        let plan = self
            .store
            .dispatch_plan(&attempt.identity)?
            .ok_or("native reservation is missing")?;
        if machine.checkout(&work.repository).is_none()
            || !super::super::helpers::blueprint::planned_machine(inventory, &plan, attempt, work)
                .is_some_and(|planned| planned.label == machine.label)
        {
            return Err(
                "explicit destination checkout or workspace no longer matches its reservation"
                    .into(),
            );
        }
        Ok(())
    }

    fn adopt_existing_agent(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        spec: &PlacingSpec,
        agent: &kiln_adapter_herdr::HerdrAgent,
        now_ms: u64,
    ) -> Result<(), String> {
        if let Some(is_issued) = spec.explicit {
            if !is_issued || agent.admitted_kind() != Some(spec.kind) {
                return Err("listed agent has no matching explicit launch intent or kind".into());
            }
            let worktrees = herdr
                .list_worktrees(&spec.machine.label, &spec.work.repository)
                .map_err(|failure| failure.to_string())?;
            let is_hc = herdr.inventory().effective_backend()
                == kiln_adapter_herdr::HerdrBackend::Hc;
            if !worktrees.iter().any(|tree| {
                tree.path == spec.path
                    && tree.branch.as_deref() == Some(spec.branch.as_str())
                    && (is_hc
                        || tree.open_workspace_id.as_deref()
                            == Some(agent.workspace_id.as_str()))
            }) {
                return Err(
                    "listed agent has no matching explicit worktree and workspace observation"
                        .into(),
                );
            }
        }
        let workspace = kiln_fleet_core::SessionWorkspace::new(
            &agent.workspace_id,
            &agent.pane_id,
            &spec.path,
            &spec.branch,
            &spec.base,
        )
        .map_err(|error| error.message)?;
        self.started(herdr, &spec.session, spec.name.clone(), workspace, now_ms)
    }

    fn check_explicit_launch_preconditions(
        &self,
        spec: &PlacingSpec,
        agents: &[kiln_adapter_herdr::HerdrAgent],
    ) -> Result<(), String> {
        let Some(is_issued) = spec.explicit else {
            return Ok(());
        };
        let controls = self.service.controls_snapshot();
        if controls.dispatch_pause.paused || controls.is_draining(&spec.machine.label) {
            return Err("explicit destination is draining or dispatch is paused".into());
        }
        let counts = kiln_adapter_herdr::count_occupancy(agents);
        if counts.get(&spec.kind).copied().unwrap_or(0) >= spec.machine.slots(spec.kind) {
            return Err(
                "explicit destination no longer has capacity for the selected agent kind".into(),
            );
        }
        if is_issued {
            return Err(
                "explicit launch outcome requires exact provider observation before any retry"
                    .into(),
            );
        }
        Ok(())
    }
}
