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
        let total_attempt_slots =
            crate::orchestrate::runner::helpers::fairness::compute_total_attempt_slots(self)
                .map_err(|msg| {
                    crate::gateway::core::err_reply(500, "fleet_fairness_slots", msg)
                })?;
        let capacity = kiln_fleet_core::fairness::FleetCapacity {
            total_attempt_slots,
            total_gpu_slots: 0,
        };
        let usage = self.collect_tenant_usage(&snap, now_ms);
        let candidates = self.collect_fair_candidates(&snap.work);
        let quotas = crate::orchestrate::runner::helpers::fairness::build_tenant_quotas(
            self,
            &[],
            &candidates,
            &usage,
            total_attempt_slots,
        );
        let plan =
            kiln_fleet_core::fairness::rank_work_fair_share(&candidates, &quotas, &usage, capacity);
        Ok(crate::http::Response::new(
            200,
            serde_json::json!(plan.status),
        ))
    }

    fn collect_tenant_usage(
        &self,
        snap: &kiln_implementer::FleetSnapshot,
        now_ms: u64,
    ) -> Vec<kiln_fleet_core::fairness::TenantUsage> {
        crate::orchestrate::runner::helpers::fairness::collect_tenant_usage(
            snap,
            now_ms,
            &|work_id| self.work_meta_for(work_id).and_then(|entry| entry.tenant),
        )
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
                    priority:
                        crate::orchestrate::runner::helpers::fairness::work_priority_to_fair_priority(
                            row.priority,
                        ),
                    needs_gpu: false,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn fairness_status_builds_non_empty_configured_quotas_for_enrolled_repos() -> Result<(), String>
    {
        let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
        let enrollment = kiln_impl_core::Enrollment {
            repositories: std::collections::BTreeSet::from(["onixresearch/kiln".to_owned()]),
            actors: std::collections::BTreeSet::from(["operator".to_owned()]),
        };
        let enrollment_path = dir.path().join("enrollment.json");
        std::fs::write(
            &enrollment_path,
            serde_json::to_vec(&enrollment).map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())?;
        let doc = serde_json::json!({
            "schema": "kiln.fleet.v1",
            "machine": "britton-desktop",
            "listen": ["127.0.0.1:8095"],
            "peers": {},
            "operators": ["britton-desktop"],
            "tailscale": dir.path().join("tailscale"),
            "implementer": {
                "database": dir.path().join("implementer.sqlite"),
                "enrollment": enrollment_path,
            },
            "inventory": dir.path().join("inventory.json"),
            "swarm": null,
            "capture": null,
            "policy": {},
            "dispatch": { "enabled": false, "kinds": [] },
            "authority_operator": "britton-desktop",
        });
        let config = crate::config::FleetConfig::from_json(
            &serde_json::to_vec(&doc).map_err(|error| error.to_string())?,
        )?;
        let service = crate::gateway::core::Service::new(config)?;
        let resp = service
            .fairness_status(10_000)
            .map_err(|err| err.into_response().body.to_string())?;
        assert_eq!(resp.status, 200);
        let tenants = resp
            .body
            .get("tenants")
            .and_then(serde_json::Value::as_array)
            .ok_or("missing tenants array")?;
        assert!(
            tenants
                .iter()
                .any(|entry| entry.get("tenant") == Some(&serde_json::json!("onixresearch/kiln"))),
            "expected enrolled repo quota in fairness status: {tenants:?}"
        );
        Ok(())
    }
}
