fn project_health(latest: Option<&&crate::engine::model::RunRecord>) -> &'static str {
    let Some(run) = latest else {
        return "unavailable";
    };
    if run.waiting() {
        return "queued";
    }
    let outcome = run.outcome();
    if outcome == kiln_ci_core::domain::Outcome::Success {
        return "healthy";
    }
    if super::criteria::is_failed(outcome) {
        return "failing";
    }
    if outcome == kiln_ci_core::domain::Outcome::Unknown {
        return "unknown";
    }
    if !outcome.is_terminal() {
        return "active";
    }
    "cancelled"
}

impl crate::engine::Engine {
    pub(crate) fn dashboard_route(
        &self,
        path: &str,
        params: &std::collections::BTreeMap<&str, &str>,
    ) -> Result<Option<crate::engine::ApiResponse>, String> {
        // r[impl kiln.dashboard.workers.inventory.scenario.denied]
        // Role, method and GET-body admission remain in the existing API layer.
        if path == "/api/workers" {
            if !params.is_empty() {
                return crate::engine::api::error(400, "query_invalid").map(Some);
            }
            return self.workers().map(Some);
        }
        if path == "/api/activity" {
            return self.activity(None, params).map(Some);
        }
        if path == "/api/overview" || path == "/api/operations" {
            if !params.is_empty() {
                return crate::engine::api::error(400, "query_invalid").map(Some);
            }
            return if path.ends_with("overview") {
                self.overview()
            } else {
                self.operations()
            }
            .map(Some);
        }
        if let Some(id) = path
            .strip_prefix("/api/projects/")
            .and_then(|p| p.strip_suffix("/refs"))
        {
            return self.project_refs(id, params).map(Some);
        }
        Ok(None)
    }

    fn project_refs(
        &self,
        id: &str,
        params: &std::collections::BTreeMap<&str, &str>,
    ) -> Result<crate::engine::ApiResponse, String> {
        if id.contains('/') || !params.is_empty() {
            return crate::engine::api::error(400, "query_invalid");
        }
        let Some(project) = self.profile.projects.iter().find(|p| p.id == id) else {
            return crate::engine::api::error(404, "project_missing");
        };
        let references: Vec<_> = std::iter::once(&project.reference)
            .chain(project.admitted_references.iter())
            .map(|reference| {
                let revision = git2::Repository::open(&project.repository_path)
                    .ok()
                    .and_then(|r| {
                        r.find_reference(reference)
                            .ok()
                            .and_then(|v| v.peel_to_commit().ok())
                            .map(|v| v.id().to_string())
                    });
                serde_json::json!({"reference": reference, "source_revision": revision})
            })
            .collect();
        crate::engine::api::json_response(
            200,
            serde_json::json!({
                "project_id": id,
                "references": references,
                "exact_revision_selection": true,
            }),
        )
    }

    fn overview(&self) -> Result<crate::engine::ApiResponse, String> {
        let runs: Vec<_> = self.state.runs.values().collect();
        let projects: Vec<_> = self
            .profile
            .projects
            .iter()
            .map(|p| {
                let latest = runs
                    .iter()
                    .filter(|r| r.project_id == p.id)
                    .max_by_key(|r| r.ordinal);
                Ok(serde_json::json!({
                    "id": p.id,
                    "label": p.label,
                    "health": project_health(latest),
                    "latest_run": latest.map(|r| r.view()),
                    "scope": p.scope_view()?,
                    "repository_key": p.repository_key(),
                }))
            })
            .collect::<Result<_, String>>()?;
        let mut completed: Vec<_> = runs
            .iter()
            .filter(|r| {
                crate::engine::model::duration(r.started_at_ms, r.completed_at_ms).is_some()
            })
            .collect();
        completed.sort_by_key(|r| (r.completed_at_ms, r.ordinal));
        let trend: Vec<_> = completed
            .iter()
            .rev()
            .take(100)
            .map(|r| {
                serde_json::json!({
                    "run_id": r.id,
                    "project_id": r.project_id,
                    "outcome": r.outcome(),
                    "completed_at_ms": r.completed_at_ms,
                    "duration_ms": crate::engine::model::duration(r.started_at_ms, r.completed_at_ms),
                })
            })
            .collect();
        crate::engine::api::json_response(
            200,
            serde_json::json!({
                "totals": {
                    "runs": runs.len(),
                    "active": runs.iter().filter(|r| !r.outcome().is_terminal() && !r.waiting()).count(),
                    "queued": runs.iter().filter(|r| r.waiting()).count(),
                    "succeeded": runs.iter().filter(|r| r.outcome() == kiln_ci_core::domain::Outcome::Success).count(),
                    "failed": runs.iter().filter(|r| super::criteria::is_failed(r.outcome())).count(),
                    "cancelled": runs.iter().filter(|r| r.outcome() == kiln_ci_core::domain::Outcome::Cancelled).count(),
                    "unknown": runs.iter().filter(|r| r.outcome() == kiln_ci_core::domain::Outcome::Unknown).count(),
                },
                "projects": projects,
                "duration_trend": trend,
                "timing": {"recorded": completed.len(), "total": runs.len()},
            }),
        )
    }

    pub(crate) fn evidence(&self, id: &str) -> Result<crate::engine::ApiResponse, String> {
        let run = self.state.runs.get(id).ok_or("run missing")?;
        let reports: Vec<_> = run
            .reports
            .iter()
            .filter(|r| r.report.as_ref().is_some_and(|r| r.evidence.is_some()))
            .collect();
        crate::engine::api::json_response(
            200,
            serde_json::json!({
                "run_id": id,
                "source": run.source,
                "pipeline": {
                    "identity": run.pipeline_identity,
                    "revision_id": run.plan.pipeline_revision_id,
                    "nodes": run.plan.nodes,
                    "edges": run.plan.edges,
                },
                "execution": {
                    "attempt_id": run.plan.attempt_id,
                    "candidate_id": run.plan.candidate_id,
                    "effect_id": run.plan.effect_id,
                    "observation": run.observation,
                },
                "artifacts": run.artifacts,
                "reports": reports,
                "parent_run_id": run.parent_run_id,
                "claim_boundary": "Recorded source, execution and report evidence is not gate acceptance, review approval or release authority",
            }),
        )
    }
}
