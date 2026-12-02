pub(super) fn fanout_mode_and_phase(
    fanout: &kiln_core::implementation::FanOutRun,
) -> (crate::runbooks::RunbookMode, &'static str) {
    let mode = match fanout.mode {
        kiln_core::implementation::FanoutMode::ReadOnly => crate::runbooks::RunbookMode::ReadOnly,
        kiln_core::implementation::FanoutMode::Mutating => crate::runbooks::RunbookMode::Mutating,
    };
    let phase = match fanout.phase {
        kiln_core::implementation::FanoutPhase::Active => "active",
        kiln_core::implementation::FanoutPhase::Paused => "paused",
        kiln_core::implementation::FanoutPhase::Completed => "completed",
        kiln_core::implementation::FanoutPhase::Cancelled => "cancelled",
    };
    (mode, phase)
}

impl crate::engine::Engine {
    pub(crate) fn get_dispatch_rollup(
        &self,
        run_id: &str,
        params: &std::collections::BTreeMap<&str, &str>,
        impl_work: &crate::rollups::ImplementationWorkIndex,
    ) -> Result<crate::engine::ApiResponse, String> {
        if !crate::profile::identifier(run_id) {
            return crate::engine::api::error(400, "run_id_invalid");
        }
        let Some(run) = self.state.runs.get(run_id) else {
            return crate::engine::api::error(404, "run_missing");
        };
        let Some(rb) = &run.runbook else {
            return crate::engine::api::error(404, "runbook_dispatch_not_found");
        };
        let target = crate::rollups::build_dispatch_target_view(run, &self.state.runs, impl_work)?;
        let query = match super::paging::parse_rollup_query(params, "dispatch", &run.id, |c| {
            c.index == target.index && c.target == target.target
        })? {
            Ok(q) => q,
            Err(resp) => return Ok(resp),
        };
        let counts = crate::rollups::compute_counts(std::slice::from_ref(&target));
        let (targets, next_cursor, total) =
            super::paging::paginate_targets(vec![target], "dispatch", &run.id, &query)?;
        let registry = self.current_runbooks().ok().flatten();
        let notification = crate::rollups::summarize_notification_status(
            "dispatch",
            &run.id,
            &rb.runbook_id,
            &self.state.runbook_notifications,
            registry.as_ref(),
        );
        let outcome = run.outcome();
        let has_unknown = outcome == kiln_core::domain::Outcome::Unknown;
        crate::engine::api::json_response(
            200,
            crate::rollups::RunbookRollupPage {
                schema: crate::rollups::RUNBOOK_ROLLUP_SCHEMA,
                subject_kind: "dispatch",
                subject_id: run.id.clone(),
                runbook_id: rb.runbook_id.clone(),
                mode: rb.mode,
                run_id: Some(run.id.clone()),
                fanout_id: run.fanout_run_id.clone(),
                principal: None,
                phase: run.phase.clone(),
                overall_outcome: Some(outcome),
                has_unknown,
                admission: None,
                stop_reason: None,
                lattice_bundle_id: rb.lattice_bundle_id.clone(),
                lattice_bundle_identity: rb.lattice_bundle_identity.clone(),
                lattice_workflow_name: rb.lattice_workflow_name.clone(),
                lattice_workflow_revision: rb.lattice_workflow_revision.clone(),
                params_identity: rb.params_identity.clone(),
                counts,
                notification,
                targets,
                next_cursor,
                total,
                bounded: true,
                grants_authority: false,
                non_claims: crate::rollups::ROLLUP_NON_CLAIMS.to_vec(),
            },
        )
    }

    pub(crate) fn get_fanout_rollup(
        &self,
        fanout_id: &str,
        params: &std::collections::BTreeMap<&str, &str>,
        impl_work: &crate::rollups::ImplementationWorkIndex,
    ) -> Result<crate::engine::ApiResponse, String> {
        if !crate::fanouts::valid_fanout_id(fanout_id) {
            return crate::engine::api::error(400, "fanout_id_invalid");
        }
        let Some(fanout) = self.state.fanouts.get(fanout_id) else {
            return crate::engine::api::error(404, "fanout_not_found");
        };
        let all_targets =
            crate::rollups::build_fanout_target_views(fanout, &self.state.runs, impl_work);
        let query = match super::paging::parse_rollup_query(params, "fanout", &fanout.id, |c| {
            all_targets
                .iter()
                .any(|t| t.index == c.index && t.target == c.target)
        })? {
            Ok(q) => q,
            Err(resp) => return Ok(resp),
        };
        let counts = crate::rollups::compute_counts(&all_targets);
        let has_unknown = counts.unknown > 0;
        let (targets, next_cursor, total) =
            super::paging::paginate_targets(all_targets, "fanout", &fanout.id, &query)?;
        let registry = self.current_runbooks().ok().flatten();
        let notification = crate::rollups::summarize_notification_status(
            "fanout",
            &fanout.id,
            &fanout.runbook_id,
            &self.state.runbook_notifications,
            registry.as_ref(),
        );
        let (mode, phase) = fanout_mode_and_phase(fanout);
        crate::engine::api::json_response(
            200,
            crate::rollups::RunbookRollupPage {
                schema: crate::rollups::RUNBOOK_ROLLUP_SCHEMA,
                subject_kind: "fanout",
                subject_id: fanout.id.clone(),
                runbook_id: fanout.runbook_id.clone(),
                mode,
                run_id: None,
                fanout_id: Some(fanout.id.clone()),
                principal: Some(fanout.principal_id.clone()),
                phase: phase.to_owned(),
                overall_outcome: None,
                has_unknown,
                admission: Some(fanout.admission),
                stop_reason: fanout.stop_reason.clone(),
                lattice_bundle_id: fanout.lattice_bundle_id.clone(),
                lattice_bundle_identity: fanout.lattice_bundle_identity.clone(),
                lattice_workflow_name: fanout.lattice_workflow_name.clone(),
                lattice_workflow_revision: fanout.lattice_workflow_revision.clone(),
                params_identity: fanout.params_identity.clone(),
                counts,
                notification,
                targets,
                next_cursor,
                total,
                bounded: true,
                grants_authority: false,
                non_claims: crate::rollups::ROLLUP_NON_CLAIMS.to_vec(),
            },
        )
    }
}
