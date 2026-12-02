//! Operator presence and fair-share scheduling status endpoints.

use std::borrow::ToOwned;

impl crate::gateway::core::Service {
    pub(in crate::gateway) fn presence_list(&self, now_ms: u64) -> crate::gateway::core::Handled {
        let registry = self.pane_leases.lock().map_err(|_| {
            crate::gateway::core::err_reply(
                500,
                "fleet_pane_lease_lock",
                "pane lease registry lock is poisoned",
            )
        })?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "entries": registry.all_presence(now_ms) }),
        ))
    }

    pub(in crate::gateway) fn presence_heartbeat(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let parsed: kiln_fleet_core::wire_types::PresenceHeartbeatRequest =
            crate::gateway::core::diag::parse_body(body)?;
        let view = parsed.view.trim();
        if view.is_empty()
            || view.len() > crate::gateway::core::MAX_PRESENCE_VIEW_BYTES
            || view.chars().any(char::is_control)
        {
            return Err(crate::gateway::core::err_reply(
                400,
                "fleet_body",
                format!(
                    "presence view must be non-empty single-line text within {} bytes",
                    crate::gateway::core::MAX_PRESENCE_VIEW_BYTES
                ),
            ));
        }
        let actor = principal.display_name();
        let mut registry = self.pane_leases.lock().map_err(|_| {
            crate::gateway::core::err_reply(
                500,
                "fleet_pane_lease_lock",
                "pane lease registry lock is poisoned",
            )
        })?;
        let entry = registry.record_presence(&actor, &principal.machine, &parsed, now_ms);
        Ok(crate::http::Response::new(200, serde_json::json!(entry)))
    }

    pub(in crate::gateway) fn fairness_status(&self, now_ms: u64) -> crate::gateway::core::Handled {
        let mut pool = self.open("GET /v1/fairness")?;
        let snap = crate::gateway::core::checked_out_mut(&mut pool)?
            .fleet_snapshot(now_ms)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let capacity = kiln_fleet_core::fairness::FleetCapacity {
            total_attempt_slots: self.compute_total_attempt_slots()?,
            total_gpu_slots: 0,
        };
        let usage = self.collect_tenant_usage(&snap);
        let candidates = self.collect_fair_candidates(&snap.work);
        let plan =
            kiln_fleet_core::fairness::rank_work_fair_share(&candidates, &[], &usage, capacity);
        Ok(crate::http::Response::new(
            200,
            serde_json::json!(plan.status),
        ))
    }

    fn compute_total_attempt_slots(&self) -> Result<usize, crate::gateway::core::ReplyErr> {
        let configured_slots =
            self.config
                .machines()
                .into_iter()
                .try_fold(0_usize, |acc, host| {
                    let slots =
                        usize::try_from(self.effective_machine_slots(host)).map_err(|_| {
                            crate::gateway::core::err_reply(
                                500,
                                "fleet_fairness_slots",
                                format!(
                                    "configured slots for machine {host} exceed platform capacity"
                                ),
                            )
                        })?;
                    Ok::<usize, crate::gateway::core::ReplyErr>(acc.saturating_add(slots))
                })?;
        if configured_slots > 0 {
            Ok(configured_slots)
        } else {
            Ok(self
                .config
                .machines()
                .len()
                .max(1)
                .saturating_mul(kiln_fleet_core::fairness::DEFAULT_MAX_ACTIVE_ATTEMPTS))
        }
    }

    fn collect_tenant_usage(
        &self,
        snap: &kiln_implementer::FleetSnapshot,
    ) -> Vec<kiln_fleet_core::fairness::TenantUsage> {
        let mut active_by_tenant: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        for view in &snap.attempt_views {
            if !view.held_by_fleet {
                continue;
            }
            let tenant = snap
                .attempts
                .get(&view.attempt)
                .and_then(|attempt| {
                    let meta = self.work_meta_for(attempt.work_identity.as_str());
                    if let Some(tenant) = meta.and_then(|entry| entry.tenant) {
                        return Some(tenant);
                    }
                    snap.work
                        .current()
                        .chain(snap.work.superseded())
                        .find(|work| work.identity().is_ok_and(|id| id == attempt.work_identity))
                        .map(|work| work.repository.to_ascii_lowercase())
                })
                .unwrap_or_else(|| "default".to_owned());
            *active_by_tenant.entry(tenant).or_insert(0) += 1;
        }
        active_by_tenant
            .into_iter()
            .map(
                |(tenant, active_attempts)| kiln_fleet_core::fairness::TenantUsage {
                    tenant,
                    active_attempts,
                    active_gpu_slots: 0,
                },
            )
            .collect()
    }

    fn collect_fair_candidates(
        &self,
        ledger: &kiln_impl_core::WorkLedger,
    ) -> Vec<kiln_fleet_core::fairness::FairWorkCandidate> {
        ledger
            .ranked()
            .iter()
            .filter_map(|row| {
                let work = ledger.get(&row.canonical_key)?;
                let tenant = self
                    .work_meta_for(row.identity.as_str())
                    .and_then(|entry| entry.tenant)
                    .unwrap_or_else(|| work.repository.to_ascii_lowercase());
                Some(kiln_fleet_core::fairness::FairWorkCandidate {
                    work_id: row.identity.as_str().to_owned(),
                    tenant,
                    repository: work.repository.clone(),
                    priority: row.priority,
                    needs_gpu: false,
                })
            })
            .collect()
    }
}
