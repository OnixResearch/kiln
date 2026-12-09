//! Attempt recovery, claim expiry sweeps, foreign-claim snapshot caching, and periodic Cairn auto-import.

/// Default bounded staleness TTL for cached foreign swarm claims during a
/// transient `swarm-news` outage (10 minutes).
pub(crate) const DEFAULT_FOREIGN_CLAIM_STALE_TTL_MS: u64 = crate::swarm::WINDOW_MAX_AGE_MS;

/// Last-known-good snapshot of foreign swarm claims with its fetch timestamp.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CachedForeignClaims {
    pub(crate) claims: Vec<kiln_fleet_core::ForeignClaim>,
    pub(crate) fetched_at_ms: u64,
}

impl CachedForeignClaims {
    pub(crate) fn active_claims(&self, now_ms: u64) -> Vec<kiln_fleet_core::ForeignClaim> {
        self.claims
            .iter()
            .filter(|claim| {
                now_ms.saturating_sub(claim.date_unix_ms) <= kiln_fleet_core::FOREIGN_CLAIM_STALE_MS
            })
            .cloned()
            .collect()
    }
}

impl super::Dispatcher {
    /// Override the bounded staleness TTL (milliseconds) for cached foreign
    /// swarm claims when `swarm-news` is unreachable.
    pub fn set_foreign_stale_ttl_ms(&mut self, ttl_ms: u64) {
        self.foreign_stale_ttl_ms = ttl_ms;
    }

    /// Control whether cold outages (no cached foreign snapshot since startup)
    /// allow locally-fenced dispatch with degraded telemetry (`true` by default).
    pub fn set_allow_local_fence_on_cold_outage(&mut self, allow: bool) {
        self.allow_local_fence_on_cold_outage = allow;
    }

    /// Seed or update the cached foreign claim snapshot directly.
    pub fn seed_foreign_cache(
        &mut self,
        claims: Vec<kiln_fleet_core::ForeignClaim>,
        fetched_at_ms: u64,
    ) {
        self.foreign_cache = Some(CachedForeignClaims {
            claims,
            fetched_at_ms,
        });
    }

    /// Count of dispatch evaluations that proceeded or degraded due to
    /// foreign-swarm mirror unavailability.
    #[must_use]
    pub const fn foreign_degraded_count(&self) -> u64 {
        self.foreign_degraded_count
    }

    pub(super) fn recover_expired(&mut self, now_ms: u64) -> Result<(), String> {
        if let Some(response) = self.service.replicate_internal(
            "INTERNAL",
            "/_cluster/dispatch/recover-expired",
            b"{}",
            now_ms,
        )? {
            if !(200..300).contains(&response.status) {
                return Err(format!(
                    "replicated recover-expired failed (HTTP {}): {}",
                    response.status, response.body
                ));
            }
            return Ok(());
        }
        let recovery = self.store.recover(now_ms)?;
        if !recovery.expired.is_empty() {
            self.service.notify_watch();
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
        &mut self,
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
            (Some(swarm), Some(articles)) => {
                let claims = swarm.foreign_in(articles, now_ms);
                self.foreign_cache = Some(CachedForeignClaims {
                    claims: claims.clone(),
                    fetched_at_ms: now_ms,
                });
                Some(claims)
            }
            (Some(_), None) => None,
            (None, _) => Some(Vec::new()),
        };
        (window, foreign)
    }

    pub(super) fn effective_foreign_claims(
        &self,
        live: Option<&[kiln_fleet_core::ForeignClaim]>,
        now_ms: u64,
    ) -> Vec<kiln_fleet_core::ForeignClaim> {
        if let Some(claims) = live {
            return claims.to_vec();
        }
        if let Some(cached) = &self.foreign_cache
            && now_ms.saturating_sub(cached.fetched_at_ms) <= self.foreign_stale_ttl_ms
        {
            return cached.active_claims(now_ms);
        }
        Vec::new()
    }

    pub(super) fn claim_expiry_pass(
        &mut self,
        now_ms: u64,
        coordinator: &str,
        foreign: &[kiln_fleet_core::ForeignClaim],
    ) -> Result<(), String> {
        if let Some(response) = self.service.replicate_internal(
            "INTERNAL",
            "/_cluster/dispatch/sweep-claims",
            b"{}",
            now_ms,
        )? {
            if !(200..300).contains(&response.status) {
                return Err(format!(
                    "replicated sweep-claims failed (HTTP {}): {}",
                    response.status, response.body
                ));
            }
            if let Some(swept_vals) = response.body.get("swept").and_then(|v| v.as_array())
                && !swept_vals.is_empty()
            {
                let swept: Vec<kiln_types::ContentId> = swept_vals
                    .iter()
                    .filter_map(|v| serde_json::from_value(v.clone()).ok())
                    .collect();
                if !swept.is_empty() {
                    self.mirror_swept_claims_to_linear(&swept);
                }
            }
            return Ok(());
        }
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
        self.service.notify_watch();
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
        run_cairn_auto_import_step(&self.service, &mut self.last_cairn_import_ms, now_ms);
    }
}

/// Run a bounded periodic Cairn auto-import across enrolled projects using an
/// independent pooled SQLite connection, notifying `WatchHub` on imports.
pub(super) fn run_cairn_auto_import_step(
    service: &crate::api::Service,
    last_cairn_import_ms: &mut Option<u64>,
    now_ms: u64,
) {
    let interval_ms = service
        .config
        .dispatch
        .cairn_auto_import_interval_ms
        .max(crate::config::MIN_CAIRN_AUTO_IMPORT_INTERVAL_MS);
    if let Some(last_ms) = *last_cairn_import_ms
        && now_ms.saturating_sub(last_ms) < interval_ms
    {
        return;
    }
    *last_cairn_import_ms = Some(now_ms);
    if service.cluster().is_some() {
        match service.replicate_cairn_auto_import(now_ms) {
            Ok(Some(resp)) if resp.total_imported > 0 => {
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
                    serde_json::json!({ "error": error }),
                );
            }
        }
        return;
    }
    let mut store = service.store.clone();
    store.enrollment = service
        .projects
        .effective_enrollment(&service.store.enrollment);
    let Ok(mut implementer) = store.open_pooled(&std::collections::BTreeSet::new()) else {
        return;
    };
    let Ok(inner) = implementer.implementer_mut() else {
        return;
    };
    match crate::cairn_dag_slurm::sync_all_enrolled_cairns(
        &service.projects,
        inner,
        crate::cairn_dag_slurm::CairnSyncOptions {
            enrolled_actors: &service.store.enrollment.actors,
            caller_actor: &service.config.machine,
            include_incomplete: false,
            now_ms,
            capture: service.config.capture.as_ref(),
        },
    ) {
        Ok(resp) if resp.total_imported > 0 => {
            service.notify_watch();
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
