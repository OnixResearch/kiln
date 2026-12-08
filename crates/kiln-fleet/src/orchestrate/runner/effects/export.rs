//! Candidate handoff capture and asynchronous verification command launch.

impl super::super::cycle::Dispatcher {
    // r[impl kiln.fleet.capture]
    pub(super) fn capture(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        session_id: &kiln_types::ContentId,
        commit: &str,
        now_ms: u64,
    ) -> Result<bool, String> {
        let outcome = self.try_capture(herdr, session_id, commit, now_ms);
        let observation = match &outcome {
            Ok(_) => kiln_fleet_core::Observation::Captured,
            Err(error) => kiln_fleet_core::Observation::CaptureFailed {
                reason: super::super::helpers::format::bounded_reason(error),
            },
        };
        crate::log::event(
            if outcome.is_ok() { "info" } else { "warn" },
            "dispatch.capture",
            serde_json::json!({ "session": session_id, "commit": commit, "error": outcome.as_ref().err() }),
        );
        let obs_op = crate::gateway::core::mux::dispatch_op::InternalDispatchOp::Observe {
            session_id: session_id.clone(),
            observation: observation.clone(),
        };
        match self
            .service
            .replicate_dispatch_op::<kiln_fleet_core::FleetSession>(&obs_op, now_ms)?
        {
            Some(_) => {}
            None => {
                self.store.fleet_observe(session_id, observation, now_ms)?;
            }
        }
        if let (Ok(placeholders), Some(capturer)) = (outcome, self.capturer.clone()) {
            let config = std::sync::Arc::clone(&self.service.config);
            let spawned = std::thread::Builder::new()
                .name("kiln-fleet-verify".into())
                .spawn(move || capturer.run_commands(&config, &placeholders));
            if let Err(error) = spawned {
                crate::log::warn(
                    "dispatch.verify_spawn_failed",
                    serde_json::json!({ "error": error.to_string() }),
                );
            }
        }
        Ok(true)
    }

    fn try_capture(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        session_id: &kiln_types::ContentId,
        commit: &str,
        now_ms: u64,
    ) -> Result<crate::capture::Placeholders, String> {
        let capturer = self.capturer.clone().ok_or("capture is not configured")?;
        let session = self.load_record(session_id)?;
        let workspace = session
            .workspace
            .clone()
            .ok_or("session has no workspace")?;
        let attempt = self
            .store
            .attempt(&session.attempt)?
            .ok_or("attempt is not retained")?;
        if attempt.fence != session.fence {
            return Err("the attempt fence moved past this session".to_owned());
        }
        let work = self
            .store
            .active_work(&attempt.identity, attempt.fence, now_ms)?;
        let plan = self
            .store
            .dispatch_plan(&attempt.identity)?
            .ok_or("attempt has no dispatch plan")?;
        let machine = herdr
            .inventory()
            .machine(&session.machine)
            .ok_or("session machine left the inventory")?;
        let location = super::super::helpers::format::fetch_location(
            machine,
            &self.service.config.machine,
            &workspace.path,
        )?;
        let source = crate::capture::HandoffSource {
            location,
            branch: workspace.branch.clone(),
            commit: commit.to_owned(),
            session: session.identity.clone(),
        };
        let prepared = capturer.prepare(&work, &attempt, &plan, &source)?;
        crate::log::info(
            "dispatch.exported",
            serde_json::json!({ "session": session_id, "export": prepared.candidate_root.display().to_string() }),
        );
        let handoff = crate::capture::Capturer::materialize(&prepared, &work, &attempt, &plan)?;
        let handoff_op =
            crate::gateway::core::mux::dispatch_op::InternalDispatchOp::AdmitCandidateHandoff {
                work: Box::new(work.clone()),
                attempt: attempt.identity.clone(),
                fence: attempt.fence,
                handoff: Box::new(handoff.clone()),
            };
        match self
            .service
            .replicate_dispatch_op::<bool>(&handoff_op, now_ms)?
        {
            Some(_) => {}
            None => {
                self.store.admit_candidate_handoff(
                    &work,
                    &attempt.identity,
                    attempt.fence,
                    now_ms,
                    &handoff,
                )?;
            }
        }
        Ok(crate::capture::Placeholders {
            attempt: attempt.identity.as_str().to_owned(),
            fence: attempt.fence,
            verification_profile: prepared.profile_path,
            authority: prepared.authority_path,
            handoff: prepared.handoff_path,
            repository: work.repository,
        })
    }
}
