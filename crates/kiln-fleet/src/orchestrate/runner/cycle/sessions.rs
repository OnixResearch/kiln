//! Live Herdr agent polling and session observation recording.

const MAX_CONCURRENT_SESSION_PROBES: usize = 8;

impl super::Dispatcher {
    pub(crate) fn record_observation(
        &mut self,
        session: &kiln_types::ContentId,
        observation: kiln_fleet_core::Observation,
        now_ms: u64,
    ) -> Option<kiln_fleet_core::FleetSession> {
        let label = format!("{observation:?}");
        let op = crate::gateway::core::mux::dispatch_op::InternalDispatchOp::Observe {
            session_id: session.clone(),
            observation: observation.clone(),
        };
        let result = match self
            .service
            .replicate_dispatch_op::<kiln_fleet_core::FleetSession>(&op, now_ms)
        {
            Ok(Some(observed)) => Ok(observed),
            Ok(None) => self.store.fleet_observe(session, observation, now_ms),
            Err(error) => Err(error),
        };
        match result {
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

    /// Probe active non-Placing sessions concurrently (bounded to
    /// [`MAX_CONCURRENT_SESSION_PROBES`]) before recording observations.
    pub(super) fn poll_active_agents(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        now_ms: u64,
    ) -> Result<(), String> {
        self.poll_active_agents_with(herdr, now_ms, |session| {
            Self::query_agent_status(herdr, session)
        })
    }

    fn poll_active_agents_with<F>(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        now_ms: u64,
        probe: F,
    ) -> Result<(), String>
    where
        F: Fn(&kiln_fleet_core::FleetSession) -> Option<kiln_adapter_herdr::AgentObservation> + Sync,
    {
        let state = self.store.fleet_state()?;
        let mut placing_ids = Vec::new();
        let mut probe_targets = Vec::new();
        for session in state.sessions.sessions.values() {
            if session.state.is_ended() || session.stop_requested {
                continue;
            }
            match &session.state {
                kiln_fleet_core::SessionState::Placing => {
                    placing_ids.push(session.identity.clone());
                }
                kiln_fleet_core::SessionState::HandoffReceived { .. }
                | kiln_fleet_core::SessionState::Captured
                | kiln_fleet_core::SessionState::Failed { .. }
                | kiln_fleet_core::SessionState::Cancelled { .. } => {}
                kiln_fleet_core::SessionState::Starting
                | kiln_fleet_core::SessionState::Prompted
                | kiln_fleet_core::SessionState::Working
                | kiln_fleet_core::SessionState::Blocked { .. }
                | kiln_fleet_core::SessionState::Ready { .. } => {
                    probe_targets.push(session.clone());
                }
            }
        }

        let observations = probe_sessions_concurrently(&probe_targets, &probe);
        for (idx, observation) in observations {
            let Some(session) = probe_targets.get(idx) else {
                continue;
            };
            match &session.state {
                kiln_fleet_core::SessionState::Starting => {
                    self.apply_starting_observation(herdr, session, observation, now_ms);
                }
                kiln_fleet_core::SessionState::Prompted
                | kiln_fleet_core::SessionState::Working
                | kiln_fleet_core::SessionState::Blocked { .. }
                | kiln_fleet_core::SessionState::Ready { .. } => {
                    self.apply_active_observation(session, observation, now_ms);
                }
                kiln_fleet_core::SessionState::Placing
                | kiln_fleet_core::SessionState::HandoffReceived { .. }
                | kiln_fleet_core::SessionState::Captured
                | kiln_fleet_core::SessionState::Failed { .. }
                | kiln_fleet_core::SessionState::Cancelled { .. } => {}
            }
        }

        for session_id in placing_ids {
            self.advance_placing(herdr, &session_id, now_ms);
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

    fn apply_active_observation(
        &mut self,
        session: &kiln_fleet_core::FleetSession,
        observation: Option<kiln_adapter_herdr::AgentObservation>,
        now_ms: u64,
    ) {
        let Some(observation) = observation else {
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
    fn apply_starting_observation(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        session: &kiln_fleet_core::FleetSession,
        observation: Option<kiln_adapter_herdr::AgentObservation>,
        now_ms: u64,
    ) {
        match observation {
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

fn probe_sessions_concurrently<F>(
    sessions: &[kiln_fleet_core::FleetSession],
    probe: &F,
) -> Vec<(usize, Option<kiln_adapter_herdr::AgentObservation>)>
where
    F: Fn(&kiln_fleet_core::FleetSession) -> Option<kiln_adapter_herdr::AgentObservation> + Sync,
{
    if sessions.is_empty() {
        return Vec::new();
    }
    if sessions.len() == 1 {
        return sessions
            .first()
            .map(|session| vec![(0, probe(session))])
            .unwrap_or_default();
    }

    let worker_count = sessions.len().min(MAX_CONCURRENT_SESSION_PROBES);
    let next_index = std::sync::atomic::AtomicUsize::new(0);
    let results = std::sync::Mutex::new(Vec::with_capacity(sessions.len()));

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| {
                loop {
                    let idx = next_index.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(session) = sessions.get(idx) else {
                        break;
                    };
                    let observation = probe(session);
                    if let Ok(mut guard) = results.lock() {
                        guard.push((idx, observation));
                    }
                }
            });
        }
    });

    let mut ordered = match results.into_inner() {
        Ok(rows) => rows,
        Err(poisoned) => poisoned.into_inner(),
    };
    ordered.sort_by_key(|(idx, _)| *idx);
    ordered
}

#[cfg(test)]
mod tests {
    fn content(hex_char: char, index: u8) -> Result<kiln_types::ContentId, String> {
        let mut s = hex_char.to_string().repeat(62);
        s.push_str(&format!("{index:02x}"));
        kiln_types::ContentId::from_blake3_hex(s).map_err(|err| err.message)
    }

    fn build_dispatcher_for_sessions(
        root: &std::path::Path,
    ) -> Result<(super::super::Dispatcher, kiln_adapter_herdr::HerdrClient), String> {
        let db_path = root.join("implementer.sqlite");
        let enrollment_path = root.join("enrollment.json");
        let inventory_path = root.join("inventory.json");
        let enrollment = serde_json::json!({
            "repositories": ["onixresearch/alpha"],
            "actors": ["operator"]
        });
        std::fs::write(
            &enrollment_path,
            serde_json::to_vec(&enrollment).map_err(|err| err.to_string())?,
        )
        .map_err(|err| err.to_string())?;

        let inventory = serde_json::json!({
            "schema": kiln_adapter_herdr::INVENTORY_SCHEMA,
            "executable": "/run/current-system/sw/bin/herdr",
            "session": "kiln",
            "environment": { "home": "/home/kiln", "path": "/bin" },
            "timeout_ms": 1_000,
            "start_timeout_ms": 1_000,
            "max_output_bytes": 4_096,
            "machines": [{
                "label": "britton-desktop",
                "ssh_target": null,
                "worktree_root": root.join("worktrees"),
                "repositories": { "onixresearch/alpha": root.join("checkout") },
                "agents": [{ "kind": "omp", "slots": 16, "args": [] }]
            }]
        });
        let inventory_text = serde_json::to_string(&inventory).map_err(|err| err.to_string())?;
        std::fs::write(&inventory_path, inventory_text.as_bytes()).map_err(|err| err.to_string())?;

        let config_doc = serde_json::json!({
            "schema": "kiln.fleet.v1",
            "machine": "britton-desktop",
            "listen": ["127.0.0.1:8095"],
            "peers": {},
            "operators": ["britton-desktop"],
            "tailscale": root.join("tailscale"),
            "implementer": {
                "database": db_path,
                "enrollment": enrollment_path
            },
            "inventory": inventory_path,
            "policy": { "tick_ms": 15_000 },
            "dispatch": {
                "enabled": false,
                "kinds": ["omp"],
                "cairn_auto_import": false
            },
            "authority_operator": "britton-desktop"
        });
        let fleet_config = crate::config::FleetConfig::from_json(
            &serde_json::to_vec(&config_doc).map_err(|err| err.to_string())?,
        )?;
        let service = std::sync::Arc::new(crate::api::Service::new(fleet_config)?);
        let dispatcher = super::super::Dispatcher::new(service)?;
        let herdr = kiln_adapter_herdr::HerdrClient::new(
            kiln_adapter_herdr::HerdrInventory::from_json(&inventory_text)?,
        )?;
        Ok((dispatcher, herdr))
    }

    fn seed_active_sessions(
        dispatcher: &mut super::super::Dispatcher,
        count: u8,
    ) -> Result<Vec<kiln_types::ContentId>, String> {
        let mut session_ids = Vec::with_capacity(usize::from(count));
        for idx in 0..count {
            let work = kiln_impl_core::ImplementationWork {
                schema: kiln_impl_core::IMPLEMENTATION_WORK_SCHEMA.to_owned(),
                revision: 1,
                actor: "operator".to_owned(),
                repository: "onixresearch/alpha".to_owned(),
                project: "alpha".to_owned(),
                base: Some(
                    kiln_types::ExternalRef::new("git", "commit", &"a".repeat(40))
                        .map_err(|err| err.message)?,
                ),
                title: format!("session-work-{idx}"),
                requested_outcome: format!("done-{idx}"),
                acceptance: vec![kiln_impl_core::AcceptanceObligation {
                    id: "case".to_owned(),
                    statement: "passes".to_owned(),
                }],
                dependencies: Vec::new(),
                permitted_paths: vec![format!("crates/p{idx}")],
                permitted_effects: std::collections::BTreeSet::from([
                    kiln_impl_core::INTERACTIVE_AGENT_EFFECT.to_owned(),
                ]),
                verification_profile: content('b', idx)?,
                budget: kiln_impl_core::WorkBudget {
                    attempts: 2,
                    minutes_per_attempt: 15,
                },
                terminal_policy: kiln_impl_core::TerminalPolicy::VerifiedPullRequest,
                priority: 50_u8.saturating_sub(idx),
                aliases: vec![kiln_impl_core::SourceRef {
                    kind: kiln_impl_core::WorkSourceKind::CairnTask,
                    source: kiln_types::ExternalRef::new(
                        "cairn",
                        "task",
                        &format!("t-{idx}"),
                    )
                    .map_err(|err| err.message)?,
                    native_id: format!("t-{idx}"),
                    version: content('c', idx)?,
                }],
            };
            dispatcher.store.admit(&work, None)?;
            let attempt = dispatcher
                .store
                .claim_next(1_000 + u64::from(idx), 60_000)?
                .ok_or("failed to claim work for session seed")?;
            let placement = kiln_fleet_core::Placement {
                attempt: attempt.identity,
                fence: attempt.fence,
                work: attempt.work_identity,
                work_revision: 1,
                machine: "britton-desktop".to_owned(),
                kind: "omp".to_owned(),
            };
            let bound = dispatcher
                .store
                .fleet_bind_session(placement, 1_100 + u64::from(idx))?;
            let _started = dispatcher.store.fleet_observe(
                &bound.identity,
                kiln_fleet_core::Observation::Started {
                    agent_name: format!("agent-{idx}"),
                    workspace: kiln_fleet_core::SessionWorkspace::new(
                        &format!("ws-{idx}"),
                        &format!("pane-{idx}"),
                        &format!("/tmp/ws-{idx}"),
                        &format!("b-{idx}"),
                        &"a".repeat(40),
                    )
                    .map_err(|err| err.message)?,
                },
                1_200 + u64::from(idx),
            )?;
            let _prompted = dispatcher.store.fleet_observe(
                &bound.identity,
                kiln_fleet_core::Observation::Prompted,
                1_300 + u64::from(idx),
            )?;
            session_ids.push(bound.identity);
        }
        Ok(session_ids)
    }

    #[test]
    fn poll_active_agents_probes_concurrently_without_blocking_behind_slow_session()
    -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
        let (mut dispatcher, herdr) = build_dispatcher_for_sessions(dir.path())?;
        let session_ids = seed_active_sessions(&mut dispatcher, 10)?;

        let active_probes = std::sync::atomic::AtomicUsize::new(0);
        let peak_concurrency = std::sync::atomic::AtomicUsize::new(0);
        let fast_completed = std::sync::atomic::AtomicUsize::new(0);
        let slow_observed_fast_done = std::sync::atomic::AtomicBool::new(false);

        dispatcher.poll_active_agents_with(&herdr, 2_000, |session| {
            let current = active_probes.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            let mut prev = peak_concurrency.load(std::sync::atomic::Ordering::SeqCst);
            while current > prev {
                match peak_concurrency.compare_exchange_weak(
                    prev,
                    current,
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::Relaxed,
                ) {
                    Ok(_) => break,
                    Err(actual) => prev = actual,
                }
            }

            let obs = if session.agent_name.as_deref() == Some("agent-0") {
                // Slow session waits briefly until fast sessions complete concurrently.
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
                while std::time::Instant::now() < deadline {
                    if fast_completed.load(std::sync::atomic::Ordering::Acquire) >= 9 {
                        slow_observed_fast_done
                            .store(true, std::sync::atomic::Ordering::Release);
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Some(kiln_adapter_herdr::AgentObservation::Status(
                    kiln_adapter_herdr::AgentStatus::Blocked,
                ))
            } else {
                std::thread::sleep(std::time::Duration::from_millis(10));
                fast_completed.fetch_add(1, std::sync::atomic::Ordering::Release);
                Some(kiln_adapter_herdr::AgentObservation::Status(
                    kiln_adapter_herdr::AgentStatus::Working,
                ))
            };

            active_probes.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            obs
        })?;

        let peak = peak_concurrency.load(std::sync::atomic::Ordering::SeqCst);
        assert!(
            (2..=super::MAX_CONCURRENT_SESSION_PROBES).contains(&peak),
            "expected bounded concurrent probes in 2..={}, got {peak}",
            super::MAX_CONCURRENT_SESSION_PROBES
        );
        assert!(
            slow_observed_fast_done.load(std::sync::atomic::Ordering::Acquire),
            "fast sessions must complete without blocking behind slow session agent-0"
        );

        let state = dispatcher.store.fleet_state()?;
        for id in &session_ids {
            let session = state
                .sessions
                .sessions
                .get(id)
                .ok_or("missing seeded session")?;
            if session.agent_name.as_deref() == Some("agent-0") {
                assert!(matches!(
                    session.state,
                    kiln_fleet_core::SessionState::Blocked { .. }
                ));
            } else {
                assert_eq!(session.state, kiln_fleet_core::SessionState::Working);
            }
        }
        Ok(())
    }
}
