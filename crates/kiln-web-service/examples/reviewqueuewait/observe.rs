impl super::setup::Arm<'_> {
    pub(super) fn observe(&mut self, at_ms: u64, now_ms: i64) -> super::Result {
        let snapshot = super::accepted(self.workspace.response(
            "GET",
            "/api/code-review",
            &[],
            Self::context(super::AUTHOR, now_ms),
        ))?;
        let entries = snapshot
            .get("queue")
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default();
        let dispatches = self.backend.lock().dispatches.clone();
        for index in 0..self.changes.len() {
            let change = self.changes.get(index).ok_or("change")?.clone();
            let Some(entry) = entries.iter().rev().find(|entry| {
                entry.get("change").and_then(serde_json::Value::as_str) == Some(change.as_str())
            }) else {
                continue;
            };
            self.observe_entry(index, entry, &dispatches, at_ms)?;
        }
        Ok(())
    }

    fn any_run_unknown(&mut self, status: &str, runs: &[String]) -> super::Result<bool> {
        let mut is_unknown = false;
        if super::ACTIVE.contains(&status) {
            for run in runs {
                let view = super::accepted(self.engine.api(
                    "GET",
                    &format!("/api/runs/{run}"),
                    &[],
                    kiln_web_service::engine::Role::Operator,
                )?)?;
                is_unknown |=
                    view.get("phase").and_then(serde_json::Value::as_str) == Some("unknown");
            }
        }
        Ok(is_unknown)
    }

    fn observe_entry(
        &mut self,
        index: usize,
        entry: &serde_json::Value,
        dispatches: &[(String, u32)],
        at_ms: u64,
    ) -> super::Result {
        let status = super::text(entry, "/status")?;
        let runs: Vec<String> = match (entry.get("ci_runs"), entry.get("ci_run")) {
            (Some(serde_json::Value::Array(runs)), _) => runs
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_owned)
                .collect(),
            (_, Some(serde_json::Value::String(run))) => vec![run.clone()],
            _ => Vec::new(),
        };
        let is_unknown = self.any_run_unknown(&status, &runs)?;
        let observed = self.observed.get_mut(index).ok_or("candidate")?;
        if observed.transitions.last().map(|last| last.status.as_str()) != Some(status.as_str()) {
            observed
                .transitions
                .push(kiln_web_service::code_review::queue_wait::Transition {
                    at_ms,
                    status: status.clone(),
                });
        }
        if super::STARTED.contains(&status.as_str()) && observed.start_ms.is_none() {
            observed.start_ms = Some(at_ms);
        }
        if super::TERMINAL.contains(&status.as_str()) && observed.terminal_ms.is_none() {
            observed.terminal_ms = Some(at_ms);
        }
        if let Some(candidate) = entry
            .get("candidate_commit")
            .and_then(serde_json::Value::as_str)
            && !observed.candidate_commits.iter().any(|k| k == candidate)
        {
            observed.candidate_commits.push(candidate.to_owned());
        }
        if !runs.is_empty() && observed.ci_requested_ms.is_none() {
            observed.ci_requested_ms = Some(at_ms);
        }
        for run in &runs {
            if !observed.ci_runs.iter().any(|known| known == run) {
                observed.ci_runs.push(run.clone());
            }
        }
        observed.ci_dispatches_ms = dispatches
            .iter()
            .filter(|(commit, _)| observed.candidate_commits.iter().any(|k| k == commit))
            .map(|(_, tick)| u64::from(*tick).saturating_mul(self.load.tick_ms))
            .collect();
        observed.ci_unknown = is_unknown;
        observed.detail = entry
            .get("detail")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        observed.status = Some(status);
        Ok(())
    }
}
