//! Creating worktrees, starting Herdr agents, and delivering the first prompt.

impl super::super::super::cycle::Dispatcher {
    pub(super) fn create_and_start_agent(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        spec: &super::PlacingSpec,
        now_ms: u64,
    ) -> Result<(), String> {
        let created = match herdr.create_worktree(
            &spec.machine.label,
            &spec.work.repository,
            &spec.branch,
            &spec.base,
            &spec.attempt.identity,
        ) {
            Ok(created) => created,
            Err(failure) => return self.start_failure(&spec.session, &failure, now_ms),
        };
        let mut created_boot_env =
            super::super::super::helpers::blueprint::worker_boot_environment(
                &created.path,
                spec.boot_env.rustc_wrapper(),
            )?;
        if let Some(mantle_env) = spec.boot_env.mantle_env().cloned() {
            created_boot_env = created_boot_env.with_mantle_env(mantle_env);
        }
        let boot_env_entries = super::agent_boot_env_entries(herdr.inventory(), &created_boot_env);
        let agent_extra_env: Vec<(String, String)> = created_boot_env
            .env_entries()
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        crate::log::info(
            "dispatch.worktree_boot_env",
            serde_json::json!({
                "session": spec.session.identity,
                "cargo_target_dir": created_boot_env.cargo_target_dir(),
                "cargo_incremental": created_boot_env.cargo_incremental(),
                "mantle_rust_cache_enabled": created_boot_env
                    .mantle_env()
                    .is_some_and(|env| env.rust_cache_enabled),
                "env_count": boot_env_entries.len(),
            }),
        );
        let started = match herdr.start_agent_with_env(
            &spec.machine.label,
            &created.pane_id,
            &spec.name,
            spec.kind,
            &agent_extra_env,
        ) {
            Ok(started) => started,
            Err(failure) => {
                // Clean up the newly created worktree on Rejected, Unavailable, and Unknown
                // failures alike so failed boots do not leak worktrees on disk.
                if let Err(close_error) = herdr.close_workspace_with_worktree(
                    &spec.machine.label,
                    &created.workspace_id,
                    Some(&created.path),
                    Some(&spec.work.repository),
                ) {
                    crate::log::warn(
                        "dispatch.workspace_cleanup_failed",
                        serde_json::json!({
                            "machine": spec.machine.label,
                            "workspace": created.workspace_id,
                            "worktree_path": created.path,
                            "failure_class": failure.class.as_str(),
                            "error": close_error.to_string(),
                        }),
                    );
                }
                return self.start_failure(&spec.session, &failure, now_ms);
            }
        };
        let workspace_id = if started.agent.workspace_id.is_empty() {
            created.workspace_id.as_str()
        } else {
            started.agent.workspace_id.as_str()
        };
        let pane_id = if started.agent.pane_id.is_empty() {
            created.pane_id.as_str()
        } else {
            started.agent.pane_id.as_str()
        };
        let workspace = kiln_fleet_core::SessionWorkspace::new(
            workspace_id,
            pane_id,
            &created.path,
            &created.branch,
            &spec.base,
        )
        .map_err(|error| error.message)?;
        self.started(herdr, &spec.session, spec.name.clone(), workspace, now_ms)
    }

    fn start_failure(
        &mut self,
        session: &kiln_fleet_core::FleetSession,
        failure: &kiln_adapter_herdr::HerdrFailure,
        now_ms: u64,
    ) -> Result<(), String> {
        if failure.class == kiln_adapter_herdr::FailureClass::Rejected {
            self.record_observation(
                &session.identity,
                kiln_fleet_core::Observation::StartFailed {
                    reason: super::super::super::helpers::format::bounded_reason(
                        &failure.to_string(),
                    ),
                },
                now_ms,
            );
            return Ok(());
        }
        Err(failure.to_string())
    }

    pub(super) fn started(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        session: &kiln_fleet_core::FleetSession,
        name: String,
        workspace: kiln_fleet_core::SessionWorkspace,
        now_ms: u64,
    ) -> Result<(), String> {
        if self
            .record_observation(
                &session.identity,
                kiln_fleet_core::Observation::Started {
                    agent_name: name,
                    workspace,
                },
                now_ms,
            )
            .is_none()
        {
            return Err("the started agent could not be recorded".to_owned());
        }
        let reference = kiln_types::ExternalRef::new(
            super::super::super::helpers::constants::SESSION_REFERENCE_NAMESPACE,
            super::super::super::helpers::constants::SESSION_REFERENCE_KIND,
            session.identity.as_str(),
        )
        .map_err(|error| error.message)?;
        if let Err(error) =
            self.store
                .start_execution(&session.attempt, session.fence, now_ms, &reference)
        {
            crate::log::warn(
                "dispatch.execution_failed",
                serde_json::json!({ "session": session.identity, "error": error }),
            );
        }
        self.send_first_prompt(herdr, &session.identity, now_ms);
        Ok(())
    }

    /// Deliver a started agent's first prompt after re-authorizing the exact
    /// Dispatch request.
    pub(crate) fn send_first_prompt(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        session_id: &kiln_types::ContentId,
        now_ms: u64,
    ) {
        match self.try_send_first_prompt(herdr, session_id, now_ms) {
            Ok(()) => {
                self.record_observation(session_id, kiln_fleet_core::Observation::Prompted, now_ms);
            }
            Err(error) => crate::log::warn(
                "dispatch.first_prompt_failed",
                serde_json::json!({ "session": session_id, "error": error }),
            ),
        }
    }

    fn try_send_first_prompt(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        session_id: &kiln_types::ContentId,
        now_ms: u64,
    ) -> Result<(), String> {
        let auth_op = crate::gateway::core::mux::dispatch_op::InternalDispatchOp::AuthorizeLaunch {
            session_id: session_id.clone(),
        };
        match self
            .service
            .replicate_dispatch_op::<bool>(&auth_op, now_ms)?
        {
            Some(_) => {}
            None => {
                self.store.fleet_authorize_launch(session_id, now_ms)?;
            }
        }
        let state = self.store.fleet_state()?;
        let session = state
            .sessions
            .sessions
            .get(session_id)
            .ok_or("session is not recorded")?;
        let _explicit =
            self.store
                .fleet_check_explicit_launch(&session.attempt, session.fence, now_ms)?;
        let workspace = session
            .workspace
            .as_ref()
            .ok_or("session has no workspace")?;
        let agent = session
            .agent_name
            .as_deref()
            .ok_or("session has no agent")?;
        let attempt = self
            .store
            .attempt(&session.attempt)?
            .ok_or("attempt is not retained")?;
        let work = self
            .store
            .active_work(&attempt.identity, attempt.fence, now_ms)?;
        let instructions = super::super::super::helpers::constants::default_handoff_instructions();
        let base_prompt =
            kiln_fleet_core::render_attempt_prompt(&work, &attempt, workspace, &instructions)
                .map_err(|error| error.message)?;
        let target_machine = herdr.inventory().machine(&session.machine);
        let boot_env = super::build_attempt_boot_environment_for_machine(
            &workspace.path,
            herdr.inventory(),
            target_machine,
        )?;
        let text = super::super::super::helpers::blueprint::append_boot_environment_prompt(
            &base_prompt,
            &boot_env,
        )?;
        herdr
            .prompt(&session.machine, agent, &text)
            .map_err(|failure| failure.to_string())
    }
}
