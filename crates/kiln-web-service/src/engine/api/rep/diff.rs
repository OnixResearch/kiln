fn record_run_case_statuses(
    run: &crate::engine::model::RunRecord,
    statuses: &mut std::collections::BTreeMap<super::check::TestKey, (usize, usize, Vec<String>)>,
) {
    for (key, status) in super::check::extract_cases(run) {
        let entry = statuses
            .entry(key)
            .or_insert_with(|| (0, 0, Vec::with_capacity(1)));
        match status {
            crate::reports::CaseStatus::Passed => entry.0 = entry.0.saturating_add(1),
            crate::reports::CaseStatus::Failed | crate::reports::CaseStatus::Error => {
                entry.1 = entry.1.saturating_add(1);
            }
            crate::reports::CaseStatus::Skipped => continue,
        }
        if entry.2.len() < 100 {
            entry.2.push(run.id.clone());
        }
    }
}

fn changed_test_cases(
    run: &crate::engine::model::RunRecord,
    other: &crate::engine::model::RunRecord,
) -> Vec<serde_json::Value> {
    let left = super::check::extract_cases(run);
    let right = super::check::extract_cases(other);
    let keys: std::collections::BTreeSet<_> = left.keys().chain(right.keys()).collect();
    keys.into_iter()
        .filter(|k| left.get(*k) != right.get(*k))
        .take(1000)
        .map(|key| {
            serde_json::json!({
                "node_id": key.0,
                "report_name": key.1,
                "suite": key.2,
                "class_name": key.3,
                "name": key.4,
                "current": left.get(key),
                "other": right.get(key),
            })
        })
        .collect()
}

impl crate::engine::Engine {
    fn flaky_history(&self, run: &crate::engine::model::RunRecord) -> Vec<serde_json::Value> {
        let mut history: Vec<_> = self
            .state
            .runs
            .values()
            .filter(|r| {
                r.project_id == run.project_id
                    && r.ordinal <= run.ordinal
                    && r.source.exact_revision == run.source.exact_revision
                    && r.pipeline_identity == run.pipeline_identity
            })
            .collect();
        history.sort_by_key(|r| std::cmp::Reverse(r.ordinal));
        let mut statuses =
            std::collections::BTreeMap::<super::check::TestKey, (usize, usize, Vec<String>)>::new();
        for past in history.into_iter().take(100) {
            record_run_case_statuses(past, &mut statuses);
        }
        statuses
            .into_iter()
            .filter(|(_, v)| v.0 > 0 && v.1 > 0)
            .take(100)
            .map(
                |((node_id, report_name, suite, class_name, name), (passed, failed, run_ids))| {
                    serde_json::json!({
                        "source_revision": run.source.exact_revision.native_id,
                        "node_id": node_id,
                        "report_name": report_name,
                        "suite": suite,
                        "class_name": class_name,
                        "name": name,
                        "passed": passed,
                        "failed": failed,
                        "observations": passed.saturating_add(failed),
                        "run_ids": run_ids,
                    })
                },
            )
            .collect()
    }

    pub(crate) fn run_reports(&self, id: &str) -> Result<crate::engine::ApiResponse, String> {
        let run = self.state.runs.get(id).ok_or("run missing")?;
        crate::engine::api::json_response(
            200,
            serde_json::json!({
                "run_id": id,
                "reports": run.reports,
                "summary": super::check::build_summary(run),
                "flaky_history": self.flaky_history(run),
            }),
        )
    }

    pub(crate) fn compare_runs(
        &self,
        id: &str,
        params: &std::collections::BTreeMap<&str, &str>,
    ) -> Result<crate::engine::ApiResponse, String> {
        let Some(raw_other) = params.get("other") else {
            return crate::engine::api::error(400, "comparison_invalid");
        };
        if params.len() != 1 {
            return crate::engine::api::error(400, "comparison_invalid");
        }
        let other = match crate::engine::api::decoded(raw_other) {
            Ok(v) => v,
            Err(_) => return crate::engine::api::error(400, "comparison_invalid"),
        };
        let run = self.state.runs.get(id).ok_or("run missing")?;
        let Some(other) = self.state.runs.get(&other) else {
            return crate::engine::api::error(404, "comparison_run_missing");
        };
        if run.project_id != other.project_id {
            return crate::engine::api::error(409, "comparison_project_mismatch");
        }
        let tests = changed_test_cases(run, other);
        let current_duration =
            crate::engine::model::duration(run.started_at_ms, run.completed_at_ms);
        let other_duration =
            crate::engine::model::duration(other.started_at_ms, other.completed_at_ms);
        let delta = current_duration
            .zip(other_duration)
            .map(|(a, b)| i128::from(a) - i128::from(b));
        crate::engine::api::json_response(
            200,
            serde_json::json!({
                "run_id": id,
                "other_run_id": other.id,
                "source": {
                    "current": run.source.exact_revision.native_id,
                    "other": other.source.exact_revision.native_id,
                },
                "outcome": {"current": run.outcome(), "other": other.outcome()},
                "duration_ms": {
                    "current": current_duration,
                    "other": other_duration,
                    "delta": delta,
                },
                "reports": {
                    "current": super::check::build_summary(run),
                    "other": super::check::build_summary(other),
                },
                "test_changes": tests,
                "test_changes_bounded": true,
                "flaky_history": self.flaky_history(run),
            }),
        )
    }
}
