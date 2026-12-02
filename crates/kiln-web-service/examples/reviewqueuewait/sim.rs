impl super::setup::Arm<'_> {
    pub(super) fn context(
        principal: &str,
        now_ms: i64,
    ) -> kiln_web_service::code_review::RequestContext<'_> {
        kiln_web_service::code_review::RequestContext {
            role: kiln_web_service::engine::Role::Viewer,
            principal,
            now_ms,
            ci: &[],
        }
    }

    pub(super) fn post(
        &self,
        actor: &str,
        now_ms: i64,
        request: &serde_json::Value,
    ) -> super::Result<kiln_web_service::engine::ApiResponse> {
        Ok(self.workspace.response(
            "POST",
            "/api/code-review/commands",
            &serde_json::to_vec(request)?,
            Self::context(actor, now_ms),
        ))
    }

    pub(super) fn command(
        &self,
        index: usize,
        actor: &str,
        request: &str,
        action: serde_json::Value,
        now_ms: i64,
    ) -> super::Result<kiln_web_service::engine::ApiResponse> {
        let change = self.changes.get(index).ok_or("change")?;
        let detail = super::accepted(self.workspace.response(
            "GET",
            &format!("/api/code-review/changes/{change}"),
            &[],
            Self::context(super::AUTHOR, now_ms),
        ))?;
        let version = detail
            .pointer("/change/version")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        self.post(
            actor,
            now_ms,
            &serde_json::json!({
                "request_id": request,
                "change_id": change,
                "expected_version": version,
                "action": action
            }),
        )
    }

    fn target(&self) -> super::Result<String> {
        Ok(git2::Repository::open_bare(&self.repository_path)?
            .refname_to_id(super::MAIN)?
            .to_string())
    }

    pub(super) fn run(
        mut self,
        mode: &kiln_web_service::code_review::queue_wait::ModeSpec,
    ) -> super::Result<kiln_web_service::code_review::queue_wait::ArmObservation> {
        for tick in 0..=self.load.horizon_ticks {
            let at_ms = u64::from(tick).saturating_mul(self.load.tick_ms);
            let now_ms = super::EPOCH_MS
                .checked_add(i64::try_from(at_ms)?)
                .ok_or("synthetic clock overflow")?;
            self.backend.lock().tick = tick;
            self.arrive(tick, at_ms, now_ms)?;
            self.withdraw(tick, at_ms, now_ms)?;
            self.report(tick);
            let _notifications = self.engine.poll()?;
            self.workspace.advance_queue(&mut self.engine, now_ms)?;
            self.observe(at_ms, now_ms)?;
        }
        Ok(kiln_web_service::code_review::queue_wait::ArmObservation {
            mode: mode.clone(),
            ci_slots: super::CI_SLOTS,
            max_candidate_builds: super::MAX_CANDIDATE_BUILDS,
            observed: self.observed,
        })
    }

    fn arrive(&mut self, tick: u32, at_ms: u64, now_ms: i64) -> super::Result {
        let arrivals: Vec<usize> = self
            .load
            .candidates
            .iter()
            .enumerate()
            .filter(|(_, candidate)| candidate.arrival_tick == tick)
            .map(|(index, _)| index)
            .collect();
        for index in arrivals {
            let target = self.target()?;
            let response = self.command(
                index,
                super::SUBMITTER,
                &format!("enqueue-{index}"),
                serde_json::json!({"type": "enqueue", "expected_target": target}),
                now_ms,
            )?;
            let observed = self.observed.get_mut(index).ok_or("candidate")?;
            observed.arrival_ms = at_ms;
            if response.status == 200 {
                observed.enqueue_ms = Some(at_ms);
            } else {
                let code = super::body(&response)
                    .get("code")
                    .and_then(serde_json::Value::as_str)
                    .map_or_else(|| format!("http_{}", response.status), str::to_owned);
                observed.refusal = Some(code);
                observed.terminal_ms = Some(at_ms);
            }
        }
        Ok(())
    }

    /// The synthetic submitter withdraws a still-active entry once its deadline passes.
    fn withdraw(&mut self, tick: u32, at_ms: u64, now_ms: i64) -> super::Result {
        let due: Vec<usize> = self
            .load
            .candidates
            .iter()
            .zip(&self.observed)
            .enumerate()
            .filter(|(_, (candidate, observed))| {
                let deadline = candidate
                    .deadline_ticks
                    .map(|ticks| u64::from(ticks).saturating_mul(self.load.tick_ms));
                match (observed.enqueue_ms, deadline) {
                    (Some(enqueued), Some(deadline)) => {
                        observed.withdrawn_ms.is_none()
                            && observed.terminal_ms.is_none()
                            && at_ms >= enqueued.saturating_add(deadline)
                    }
                    _ => false,
                }
            })
            .map(|(index, _)| index)
            .collect();
        for index in due {
            let response = self.command(
                index,
                super::SUBMITTER,
                &format!("withdraw-{index}-{tick}"),
                serde_json::json!({"type": "dequeue"}),
                now_ms,
            )?;
            // A refused withdrawal (reserved operation) is retried next tick.
            if response.status == 200 {
                let observed = self.observed.get_mut(index).ok_or("candidate")?;
                observed.withdrawn_ms = Some(at_ms);
            }
        }
        Ok(())
    }

    /// Report the declared CI result of every execution that has run its `ci_ticks`.
    fn report(&self, tick: u32) {
        let mut backend = self.backend.lock();
        for execution in backend.executions.values_mut() {
            if execution.reported != super::port::Reported::Running {
                continue;
            }
            let Some(commit) = super::port::candidate_commit(&execution.plan) else {
                continue;
            };
            let Some(candidate) = self
                .observed
                .iter()
                .position(|observed| {
                    observed
                        .candidate_commits
                        .iter()
                        .any(|known| known == &commit)
                })
                .and_then(|index| self.load.candidates.get(index))
            else {
                continue;
            };
            if execution.dispatched_tick.saturating_add(candidate.ci_ticks) <= tick {
                execution.sequence += 1;
                execution.reported = match candidate.ci {
                    kiln_web_service::code_review::queue_wait::CiResult::Pass => {
                        super::port::Reported::Passed
                    }
                    kiln_web_service::code_review::queue_wait::CiResult::Fail => {
                        super::port::Reported::Failed
                    }
                    kiln_web_service::code_review::queue_wait::CiResult::Unknown => {
                        super::port::Reported::Unknown
                    }
                };
            }
        }
    }
}
