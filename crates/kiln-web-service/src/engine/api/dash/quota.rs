fn is_near_limit(used: usize, maximum: usize) -> Result<bool, String> {
    if maximum == 0 {
        return Ok(false);
    }
    let used_wide = u128::try_from(used).map_err(|_| "usage counter overflow")?;
    let max_wide = u128::try_from(maximum).map_err(|_| "usage maximum overflow")?;
    Ok(used_wide.saturating_mul(100) >= max_wide.saturating_mul(80))
}

struct UsageLists {
    usage: Vec<serde_json::Value>,
    warnings: Vec<serde_json::Value>,
}

fn append_run_usage(
    run: &crate::engine::model::RunRecord,
    bounds: &crate::profile::ServiceBounds,
    lists: &mut UsageLists,
) -> Result<(), String> {
    let resources = [
        ("run_artifacts", run.artifacts.len(), bounds.max_artifacts),
        (
            "run_artifact_bytes",
            run.artifacts.iter().map(|a| a.bytes).sum(),
            bounds.max_run_artifact_bytes,
        ),
        (
            "run_log_chunks",
            run.logs.len(),
            run.plan.bounds.max_log_references,
        ),
        (
            "run_log_bytes",
            run.logs.iter().map(|c| c.bytes).sum(),
            run.plan.bounds.max_total_log_bytes,
        ),
        ("run_events", run.events.len(), bounds.max_events_per_run),
        (
            "run_reports",
            run.reports.len(),
            crate::reports::MAX_REPORTS,
        ),
    ];
    for (resource, used, maximum) in resources {
        if is_near_limit(used, maximum)? {
            lists.warnings.push(serde_json::json!({
                "code": "retention_near_limit",
                "resource": resource,
                "run_id": run.id,
                "used": used,
                "maximum": maximum,
            }));
        }
        lists.usage.push(serde_json::json!({
            "resource": resource,
            "run_id": run.id,
            "used": used,
            "maximum": maximum,
        }));
    }
    Ok(())
}

impl crate::engine::Engine {
    pub(super) fn operations(&self) -> Result<crate::engine::ApiResponse, String> {
        let queue = self.collect_queue_entries();
        let providers = self.collect_provider_statuses();
        let (usage, warnings) = self.collect_usage_and_warnings()?;
        let active = self
            .state
            .runs
            .values()
            .filter(|r| !r.outcome().is_terminal() && !r.waiting())
            .count();
        let max_active = self.profile.projects.len();
        crate::engine::api::json_response(
            200,
            serde_json::json!({
                "queue": queue,
                "capacity": {
                    "maximum_active": max_active,
                    "active": active,
                    "available": max_active.saturating_sub(active),
                    "per_project": 1,
                },
                "providers": providers,
                "usage": usage,
                "warnings": warnings,
                "retention_policy": "Admission bounds; canonical runs and retained blobs are not automatically pruned; audit is a bounded latest-record window",
                "storage_failed": self.storage_failed,
                "access_policy_identity": self.state.access_policy_identity,
            }),
        )
    }

    fn collect_queue_entries(&self) -> Vec<serde_json::Value> {
        let mut queue: Vec<_> = self
            .state
            .runs
            .values()
            .filter(|r| r.phase == "queued")
            .collect();
        queue.sort_by_key(|r| r.ordinal);
        let mut positions = std::collections::BTreeMap::<&str, usize>::new();
        queue
            .iter()
            .map(|r| {
                let position = positions.entry(&r.project_id).or_insert(0);
                *position = position.saturating_add(1);
                serde_json::json!({
                    "run_id": r.id,
                    "project_id": r.project_id,
                    "position": *position,
                    "created_at_ms": r.created_at_ms,
                })
            })
            .collect()
    }

    fn collect_provider_statuses(&self) -> Vec<serde_json::Value> {
        self.profile
            .projects
            .iter()
            .map(|p| {
                let latest = self
                    .state
                    .runs
                    .values()
                    .filter(|r| r.project_id == p.id && !r.waiting())
                    .max_by_key(|r| r.ordinal);
                let status = latest.map_or("unobserved", |r| {
                    if r.error_code.is_some() || r.phase == "unknown" {
                        "unavailable"
                    } else if r.observation.is_some() {
                        "observed"
                    } else {
                        "unavailable"
                    }
                });
                serde_json::json!({
                    "project_id": p.id,
                    "provider_profile_id": p.workflow.provider_profile_id,
                    "status": status,
                    "run_id": latest.map(|r| &r.id),
                    "error_code": latest.and_then(|r| r.error_code.as_deref()),
                    "sequence": latest.and_then(|r| r.observation.as_ref().map(|o| o.sequence)),
                })
            })
            .collect()
    }

    fn base_usage_entries(&self) -> Result<[(&'static str, usize, usize); 6], String> {
        let bounds = &self.profile.bounds;
        let artifact_bytes: usize = self
            .state
            .runs
            .values()
            .flat_map(|r| &r.artifacts)
            .map(|a| a.bytes)
            .sum();
        let log_bytes: usize = self
            .state
            .runs
            .values()
            .flat_map(|r| &r.logs)
            .map(|a| a.bytes)
            .sum();
        let log_limit: usize = self
            .state
            .runs
            .values()
            .map(|r| r.plan.bounds.max_total_log_bytes)
            .sum();
        let state_bytes = serde_json::to_vec(&self.state)
            .map_err(|_| "state size unavailable")?
            .len();
        Ok([
            ("runs", self.state.runs.len(), bounds.max_runs),
            ("requests", self.state.requests.len(), bounds.max_requests),
            (
                "artifact_bytes",
                artifact_bytes,
                bounds.max_total_artifact_bytes,
            ),
            ("log_bytes", log_bytes, log_limit),
            ("state_bytes", state_bytes, bounds.max_state_bytes),
            (
                "audit_records",
                self.state.audit.len(),
                bounds.max_requests.saturating_mul(4).max(64),
            ),
        ])
    }

    fn collect_usage_and_warnings(
        &self,
    ) -> Result<(Vec<serde_json::Value>, Vec<serde_json::Value>), String> {
        let base_usage = self.base_usage_entries()?;
        let capacity = base_usage
            .len()
            .saturating_add(self.state.runs.len().saturating_mul(6));
        let mut lists = UsageLists {
            usage: Vec::with_capacity(capacity),
            warnings: Vec::with_capacity(capacity),
        };
        for (resource, used, maximum) in base_usage {
            if is_near_limit(used, maximum)? {
                lists.warnings.push(serde_json::json!({
                    "code": "retention_near_limit",
                    "resource": resource,
                    "used": used,
                    "maximum": maximum,
                }));
            }
            lists.usage.push(serde_json::json!({
                "resource": resource,
                "used": used,
                "maximum": maximum,
            }));
        }
        for run in self.state.runs.values() {
            append_run_usage(run, &self.profile.bounds, &mut lists)?;
        }
        Ok((lists.usage, lists.warnings))
    }
}
