//! Attempt recovery, claim expiry sweeps, and periodic Cairn auto-import.

impl super::Dispatcher {
    pub(super) fn recover_expired(&mut self, now_ms: u64) -> Result<(), String> {
        let recovery = self.store.recover(now_ms)?;
        if !recovery.expired.is_empty() {
            let max_logged = super::super::helpers::constants::MAX_LOGGED_TICK_ITEMS;
            crate::log::info(
                "dispatch.expired",
                serde_json::json!({
                    "total": recovery.expired.len(),
                    "truncated": recovery.expired.len() > max_logged,
                    "attempts": recovery.expired.iter().take(max_logged).collect::<Vec<_>>(),
                }),
            );
        }
        Ok(())
    }

    pub(super) fn read_swarm_foreign(
        &self,
        now_ms: u64,
    ) -> (
        Option<std::sync::Arc<[kiln_adapter_swarm::Article]>>,
        Option<Vec<kiln_fleet_core::ForeignClaim>>,
    ) {
        let window = match &self.service.swarm {
            Some(swarm) => match swarm.refresh(now_ms) {
                Ok(articles) => Some(articles),
                Err(error) => {
                    crate::log::warn("swarm.read_failed", serde_json::json!({ "error": error }));
                    None
                }
            },
            None => None,
        };
        let foreign = match (&self.service.swarm, &window) {
            (Some(swarm), Some(articles)) => Some(swarm.foreign_in(articles, now_ms)),
            (Some(_), None) => None,
            (None, _) => Some(Vec::new()),
        };
        (window, foreign)
    }

    pub(super) fn claim_expiry_pass(
        &mut self,
        now_ms: u64,
        coordinator: &str,
        foreign: &[kiln_fleet_core::ForeignClaim],
    ) -> Result<(), String> {
        let (outcome, _) = self.store.fleet_claim(
            kiln_fleet_core::ClaimCommand::Sweep,
            now_ms,
            coordinator,
            foreign,
        )?;
        let kiln_fleet_core::ClaimOutcome::Swept(swept) = &outcome else {
            return Ok(());
        };
        if swept.is_empty() {
            return Ok(());
        }
        self.mirror_swept_claims_to_linear(swept);
        let max_logged = super::super::helpers::constants::MAX_LOGGED_TICK_ITEMS;
        crate::log::info(
            "claims.swept",
            serde_json::json!({
                "total": swept.len(),
                "truncated": swept.len() > max_logged,
                "claims": swept.iter().take(max_logged).collect::<Vec<_>>(),
            }),
        );
        Ok(())
    }

    fn mirror_swept_claims_to_linear(&mut self, swept: &[kiln_types::ContentId]) {
        if self.service.linear_mirror.is_none() {
            return;
        }
        let Ok(state) = self.store.fleet_state() else {
            return;
        };
        for claim_id in swept {
            if let Some(claim) = state.claims.claims.get(claim_id)
                && let Some(issue_identifier) = self
                    .service
                    .resolve_linear_issue_for_claim(claim, &mut self.store)
            {
                self.service.mirror_linear_event(
                    kiln_adapter_linear::mirror::LinearClaimMirrorEvent::Release {
                        issue_identifier,
                        holder: format!(
                            "{}@{}/{}",
                            claim.holder.tool, claim.holder.host, claim.holder.session
                        ),
                        scope: claim.scope.text(),
                        fence: claim.fence,
                        reason: "lease expired".to_owned(),
                        expired: true,
                    },
                );
            }
        }
    }

    /// Run a bounded periodic Cairn auto-import across enrolled projects
    /// at most once per `dispatch.cairn_auto_import_interval_ms`.
    pub(super) fn cairn_auto_import_step(&mut self, now_ms: u64) {
        let interval_ms = self
            .service
            .config
            .dispatch
            .cairn_auto_import_interval_ms
            .max(crate::config::MIN_CAIRN_AUTO_IMPORT_INTERVAL_MS);
        if let Some(last_ms) = self.last_cairn_import_ms
            && now_ms.saturating_sub(last_ms) < interval_ms
        {
            return;
        }
        self.last_cairn_import_ms = Some(now_ms);
        let mut store = self.service.store.clone();
        store.enrollment = self
            .service
            .projects
            .effective_enrollment(&self.service.store.enrollment);
        let Ok(mut implementer) = store.open_pooled(&std::collections::BTreeSet::new()) else {
            return;
        };
        let Ok(inner) = implementer.implementer_mut() else {
            return;
        };
        match crate::cairn_dag_slurm::sync_all_enrolled_cairns(
            &self.service.projects,
            inner,
            crate::cairn_dag_slurm::CairnSyncOptions {
                enrolled_actors: &self.service.store.enrollment.actors,
                caller_actor: &self.service.config.machine,
                include_incomplete: false,
                now_ms,
            },
        ) {
            Ok(resp) if resp.total_imported > 0 => {
                self.service.notify_watch();
                crate::log::info(
                    "dispatch.cairn_auto_import",
                    serde_json::json!({
                        "total_imported": resp.total_imported,
                        "total_skipped": resp.total_skipped,
                        "total_failed": resp.total_failed,
                        "repositories": resp.summaries.len(),
                    }),
                );
            }
            Ok(_) => {}
            Err(error) => {
                crate::log::warn(
                    "dispatch.cairn_auto_import_failed",
                    serde_json::json!({ "error": error.message() }),
                );
            }
        }
    }
}
