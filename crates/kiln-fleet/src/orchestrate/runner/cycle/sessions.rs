//! Live Herdr agent polling and session observation recording.

impl super::Dispatcher {
    pub(crate) fn record_observation(
        &mut self,
        session: &kiln_types::ContentId,
        observation: kiln_fleet_core::Observation,
        now_ms: u64,
    ) -> Option<kiln_fleet_core::FleetSession> {
        let label = format!("{observation:?}");
        match self.store.fleet_observe(session, observation, now_ms) {
            Ok(observed) => Some(observed),
            Err(error) => {
                crate::log::warn(
                    "dispatch.observe_failed",
                    serde_json::json!({ "session": session, "observation": label, "error": error }),
                );
                None
            }
        }
    }

    pub(super) fn poll_active_agents(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        now_ms: u64,
    ) -> Result<(), String> {
        let state = self.store.fleet_state()?;
        for session in state.sessions.sessions.values() {
            if session.state.is_ended() || session.stop_requested {
                continue;
            }
            match &session.state {
                kiln_fleet_core::SessionState::Placing => {
                    self.advance_placing(herdr, &session.identity, now_ms);
                }
                kiln_fleet_core::SessionState::HandoffReceived { .. }
                | kiln_fleet_core::SessionState::Captured
                | kiln_fleet_core::SessionState::Failed { .. }
                | kiln_fleet_core::SessionState::Cancelled { .. } => {}
                kiln_fleet_core::SessionState::Starting => {
                    self.reconcile_starting_agent(herdr, session, now_ms);
                }
                kiln_fleet_core::SessionState::Prompted
                | kiln_fleet_core::SessionState::Working
                | kiln_fleet_core::SessionState::Blocked { .. }
                | kiln_fleet_core::SessionState::Ready { .. } => {
                    self.handle_agent_status(herdr, session, now_ms);
                }
            }
        }
        Ok(())
    }

    fn query_agent_status(
        herdr: &kiln_adapter_herdr::HerdrClient,
        session: &kiln_fleet_core::FleetSession,
    ) -> Option<kiln_adapter_herdr::AgentObservation> {
        let agent = session.agent_name.as_deref()?;
        match herdr.status(&session.machine, agent) {
            Ok(observation) => Some(observation),
            Err(failure) => {
                crate::log::warn(
                    "herdr.status_failed",
                    serde_json::json!({ "session": session.identity, "failure": failure.to_string() }),
                );
                None
            }
        }
    }

    fn handle_agent_status(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        session: &kiln_fleet_core::FleetSession,
        now_ms: u64,
    ) {
        let Some(observation) = Self::query_agent_status(herdr, session) else {
            return;
        };
        match observation {
            kiln_adapter_herdr::AgentObservation::Gone => {
                self.record_observation(
                    &session.identity,
                    kiln_fleet_core::Observation::Gone,
                    now_ms,
                );
            }
            kiln_adapter_herdr::AgentObservation::Status(status) => {
                // A prompt whose delivery was unknown is settled by the next
                // known status: the agent either took the turn or is idle.
                if session.prompt_pending && status != kiln_adapter_herdr::AgentStatus::Unknown {
                    self.record_observation(
                        &session.identity,
                        kiln_fleet_core::Observation::Prompted,
                        now_ms,
                    );
                }
                self.record_observation(
                    &session.identity,
                    kiln_fleet_core::Observation::Status {
                        status: super::super::helpers::format::core_status(status),
                    },
                    now_ms,
                );
            }
        }
    }

    /// A started agent whose first prompt is unconfirmed: a working or
    /// blocked agent took it; an idle one did not and is prompted again.
    fn reconcile_starting_agent(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        session: &kiln_fleet_core::FleetSession,
        now_ms: u64,
    ) {
        match Self::query_agent_status(herdr, session) {
            Some(kiln_adapter_herdr::AgentObservation::Gone) => {
                self.record_observation(
                    &session.identity,
                    kiln_fleet_core::Observation::Gone,
                    now_ms,
                );
            }
            Some(kiln_adapter_herdr::AgentObservation::Status(
                status @ (kiln_adapter_herdr::AgentStatus::Working
                | kiln_adapter_herdr::AgentStatus::Blocked),
            )) => {
                self.record_observation(
                    &session.identity,
                    kiln_fleet_core::Observation::Prompted,
                    now_ms,
                );
                self.record_observation(
                    &session.identity,
                    kiln_fleet_core::Observation::Status {
                        status: super::super::helpers::format::core_status(status),
                    },
                    now_ms,
                );
            }
            Some(kiln_adapter_herdr::AgentObservation::Status(
                kiln_adapter_herdr::AgentStatus::Idle | kiln_adapter_herdr::AgentStatus::Done,
            )) => {
                self.send_first_prompt(herdr, &session.identity, now_ms);
            }
            Some(kiln_adapter_herdr::AgentObservation::Status(
                kiln_adapter_herdr::AgentStatus::Unknown,
            ))
            | None => {}
        }
    }

    pub(crate) fn load_record(
        &mut self,
        session: &kiln_types::ContentId,
    ) -> Result<kiln_fleet_core::FleetSession, String> {
        self.store
            .fleet_state()?
            .sessions
            .sessions
            .get(session)
            .cloned()
            .ok_or_else(|| "fleet_session_unknown: no such fleet session".to_owned())
    }
}
