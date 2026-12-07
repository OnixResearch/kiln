#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct RerunRequest {
    request_id: String,
    mode: String,
}

struct PreparedRerun {
    project: crate::profile::ProjectProfile,
    source: kiln_ci_core::source::SourceResolution,
    dirty_snapshot: Option<crate::snapshot::SnapshotProvenance>,
    selected: std::collections::BTreeSet<String>,
    affected: Option<crate::monorepo::RunAffected>,
    untrusted: Option<kiln_ci_core::untrusted::UntrustedGate>,
    runbook: Option<crate::runbooks::RunbookRunBinding>,
}

fn resolve_rerun_source(
    snapshots: &std::collections::BTreeMap<String, crate::snapshot::SnapshotRecord>,
    project: &crate::profile::ProjectProfile,
    prior: &crate::engine::model::RunRecord,
    mode: &str,
) -> Result<
    (
        kiln_ci_core::source::SourceResolution,
        Option<crate::snapshot::SnapshotProvenance>,
    ),
    Result<crate::engine::ApiResponse, String>,
> {
    let source = if mode == "latest" {
        match super::git::resolve_source(project, &project.reference, None) {
            Ok(v) => v,
            Err(code) => return Err(crate::engine::api::error(503, &code)),
        }
    } else {
        prior.source.clone()
    };
    let dirty_snapshot = if mode == "latest" {
        None
    } else {
        prior.dirty_snapshot.clone()
    };
    if let Some(provenance) = &dirty_snapshot {
        let Some(record) = snapshots.get(&provenance.manifest_id) else {
            return Err(crate::engine::api::error(409, "snapshot_missing"));
        };
        match crate::engine::model::store::snap::resolve_snapshot(project, record) {
            Ok(resolved) if resolved == source => {}
            _ => {
                return Err(crate::engine::api::error(
                    409,
                    "snapshot_retry_source_unavailable",
                ));
            }
        }
    }
    Ok((source, dirty_snapshot))
}

fn validate_rerun_mode(
    project: &crate::profile::ProjectProfile,
    prior: &crate::engine::model::RunRecord,
    mode: &str,
) -> Result<std::collections::BTreeSet<String>, Result<crate::engine::ApiResponse, String>> {
    let mut selected = std::collections::BTreeSet::new();
    if mode == "failed" {
        match super::recover::failed_selection(project, prior) {
            Ok(nodes) => selected = nodes,
            Err(code) => return Err(crate::engine::api::error(409, code)),
        }
    }
    if mode == "latest" && prior.dirty_snapshot.is_some() {
        return Err(crate::engine::api::error(
            409,
            "dirty_retry_requires_exact_source",
        ));
    }
    if mode == "latest" && prior.runbook.is_some() {
        return Err(crate::engine::api::error(
            409,
            "runbook_retry_requires_exact_source",
        ));
    }
    // r[impl kiln.untrusted.execution]
    // Retries of untrusted runs stay untrusted at the exact commit; there is
    // no way to regain secrets, cache or trusted placement by retrying.
    if let Some(gate) = &prior.untrusted {
        if mode == "latest" {
            return Err(crate::engine::api::error(
                409,
                "untrusted_retry_requires_exact_source",
            ));
        }
        if gate.state() == kiln_ci_core::untrusted::UntrustedState::Superseded {
            return Err(crate::engine::api::error(409, "untrusted_run_superseded"));
        }
    }
    Ok(selected)
}

impl crate::engine::Engine {
    fn prepare_rerun(
        &self,
        id: &str,
        mode: &str,
    ) -> Result<PreparedRerun, Result<crate::engine::ApiResponse, String>> {
        let prior = match self.state.runs.get(id) {
            Some(run) => run,
            None => return Err(Err("run missing".into())),
        };
        if prior.is_engine_owned_execution() {
            return Err(crate::engine::api::error(
                409,
                "engine_owned_run_requires_new_canonical_action",
            ));
        }
        if !prior.outcome().is_terminal() {
            return Err(crate::engine::api::error(
                409,
                "rerun_outcome_unknown_or_active",
            ));
        }
        let project = match self
            .profile
            .projects
            .iter()
            .find(|p| p.id == prior.project_id)
            .cloned()
        {
            Some(project) => project,
            None => return Err(Err("project missing".into())),
        };
        let selected = validate_rerun_mode(&project, prior, mode)?;
        let (source, dirty_snapshot) =
            resolve_rerun_source(&self.state.snapshots, &project, prior, mode)?;
        let affected = if mode == "latest" {
            match crate::monorepo::manual_affected(&project) {
                Ok(affected) => affected,
                Err(err) => return Err(Err(err)),
            }
        } else {
            prior.affected.clone()
        };
        Ok(PreparedRerun {
            project,
            source,
            dirty_snapshot,
            selected,
            affected,
            untrusted: prior.untrusted.clone(),
            runbook: prior.runbook.clone(),
        })
    }

    pub(crate) fn rerun(
        &mut self,
        id: &str,
        body: &[u8],
        principal: &crate::access::Principal,
    ) -> Result<crate::engine::ApiResponse, String> {
        let prior = self.state.runs.get(id).ok_or("run missing")?.clone();
        let is_runbook = prior.runbook.is_some();
        if let Some(rb) = prior.runbook.as_ref() {
            let project = self
                .profile
                .projects
                .iter()
                .find(|p| p.id == prior.project_id)
                .cloned()
                .ok_or("project missing")?;
            if let Some(denied) = self.authorize_runbook_rerun(principal, &project, &prior, rb)? {
                return Ok(denied);
            }
        }
        let req: RerunRequest = match serde_json::from_slice(body) {
            Ok(v) => v,
            Err(_) => return crate::engine::api::error(400, "rerun_invalid"),
        };
        if !crate::profile::identifier(&req.request_id)
            || !matches!(req.mode.as_str(), "exact" | "latest" | "failed")
        {
            return crate::engine::api::error(400, "rerun_invalid");
        }
        let fingerprint = if is_runbook {
            crate::engine::identity(&("rerun", id, &principal.id, &req))?
        } else {
            crate::engine::identity(&("rerun", id, &req))?
        };
        if let Some(response) = self.request_replay(&req.request_id, &fingerprint)? {
            return Ok(response);
        }
        let prepared = match self.prepare_rerun(id, &req.mode) {
            Ok(prepared) => prepared,
            Err(response) => return response,
        };
        self.pending_untrusted = prepared.untrusted;
        let result = self.enqueue(crate::engine::queue::RunSubmission {
            project: &prepared.project,
            request_id: &req.request_id,
            fingerprint,
            candidate: crate::engine::queue::CandidateSource {
                resolution: prepared.source,
                dirty_snapshot: prepared.dirty_snapshot,
            },
            parent: Some(id.to_owned()),
            selected: prepared.selected.into_iter().collect(),
            affected: prepared.affected,
            requested_reference: None,
            requested_pull_request: None,
            requested_trigger: None,
            auto_retry: None,
            runbook: prepared.runbook,
            request_kind: crate::engine::model::RequestKind::Start,
        });
        self.pending_untrusted = None;
        result
    }
}
