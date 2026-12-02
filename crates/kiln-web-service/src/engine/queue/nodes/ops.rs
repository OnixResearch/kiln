impl crate::engine::Engine {
    pub fn configure_worker_status(
        &mut self,
        profile: super::WorkerStatusProfile,
    ) -> Result<(), String> {
        profile.preflight_for(&self.profile)?;
        self.worker_status = Some(super::Store::open(
            &self.profile.state_directory.join("worker-status.sqlite"),
            profile,
        )?);
        Ok(())
    }

    pub(crate) fn worker_heartbeat(
        &mut self,
        principal: &crate::access::Principal,
        bytes: &[u8],
        now_ms: u64,
    ) -> Result<crate::engine::ApiResponse, String> {
        if principal.role != crate::engine::Role::Worker {
            return crate::engine::api::error(403, "worker_heartbeat_role");
        }
        if bytes.len() > super::spec::MAX_HEARTBEAT_BYTES {
            return crate::engine::api::error(400, "worker_heartbeat_bound");
        }
        let Ok(heartbeat) = serde_json::from_slice::<super::spec::Heartbeat>(bytes) else {
            return crate::engine::api::error(400, "worker_heartbeat_invalid");
        };
        let Some(store) = &self.worker_status else {
            return crate::engine::api::error(409, "worker_heartbeat_not_configured");
        };
        let Some(binding) = store
            .profile
            .workers
            .iter()
            .find(|w| w.worker_id == heartbeat.worker_id)
        else {
            return crate::engine::api::error(403, "worker_heartbeat_binding");
        };
        if binding.principal != principal.id || !self.state.enrolled.contains(&binding.project_id) {
            return crate::engine::api::error(403, "worker_heartbeat_binding");
        }
        let prior = store.prior(&heartbeat.worker_id)?;
        let Ok(should_update) = super::spec::admit_heartbeat(
            &store.profile,
            binding,
            &heartbeat,
            prior.as_ref(),
            now_ms,
        ) else {
            return crate::engine::api::error(409, "worker_heartbeat_stale_or_conflicting");
        };
        if should_update {
            let record = super::spec::Retained {
                heartbeat,
                received_at_ms: now_ms,
                principal: principal.id.clone(),
            };
            if !store.persist_retained(&record, prior.is_none())? {
                return crate::engine::api::error(409, "worker_heartbeat_retention_full");
            }
        }
        crate::engine::api::json_response(
            200,
            serde_json::json!({"accepted": true, "duplicate": !should_update}),
        )
    }

    pub(crate) fn worker_capacity_available(
        &self,
        project_id: &str,
        now_ms: u64,
    ) -> Result<Option<bool>, String> {
        let Some(store) = &self.worker_status else {
            return Ok(None);
        };
        let Some(binding) = store
            .profile
            .workers
            .iter()
            .find(|w| w.project_id == project_id)
        else {
            return Ok(None);
        };
        let observation = store
            .observe_target(&binding.target_id, now_ms)?
            .ok_or("configured worker observation unavailable")?;
        let project = self
            .profile
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .ok_or("worker capacity project missing")?;
        let projects: std::collections::BTreeSet<_> = self
            .profile
            .projects
            .iter()
            .filter(|p| {
                p.workflow.provider_profile_id == project.workflow.provider_profile_id
                    && p.workflow.socket_path == project.workflow.socket_path
                    && p.workflow.platform == project.workflow.platform
            })
            .map(|p| p.id.as_str())
            .collect();
        // Dispatch reserves capacity before the next daemon observation. Do not
        // double-count locks already reflected by nonterminal durable runs.
        let reserved = self
            .state
            .runs
            .values()
            .filter(|run| {
                projects.contains(run.project_id.as_str())
                    && !run.waiting()
                    && !run.outcome().is_terminal()
            })
            .count();
        Ok(Some(
            observation.is_online
                && observation.observed_slots > observation.active_slots.max(reserved),
        ))
    }
}
