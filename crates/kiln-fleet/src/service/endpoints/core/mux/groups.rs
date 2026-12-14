//! Sub-dispatch helpers for root GET and read/write route groups.

impl crate::gateway::core::Service {
    pub(super) fn d_get_root(
        &self,
        segments: &[&str],
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let machine = c.principal.machine.as_str();
        let query = c.request.query.as_deref();
        let now_ms = c.now_ms;
        match segments.first().copied() {
            Some("health") => {
                let mut body = serde_json::json!({
                    "machine": self.config.machine,
                    "version": env!("CARGO_PKG_VERSION"),
                    "api": crate::gateway::core::API_VERSION,
                    "peer": machine,
                });
                if let (Some(plane), Some(object)) =
                    (self.control_plane_snapshot(), body.as_object_mut())
                {
                    object.insert("control_plane".to_owned(), plane);
                }
                Ok(crate::http::Response::new(200, body))
            }
            Some("whoami") => Ok(crate::http::Response::new(
                200,
                serde_json::json!(c.principal.to_whoami_dto()),
            )),
            Some("snapshot") => self.snapshot(c.principal, c.request, now_ms),
            Some("watch") => self.watch(query, now_ms),
            Some("machines") => self.machines(now_ms),
            Some("windows") => self.bulk_windows(c.principal, c.request, now_ms),
            Some("fairness") => self.fairness_status(now_ms),
            Some("repositories") => self.repositories(query, now_ms),
            Some("version") => self.state_version(machine, query, now_ms),
            Some("work") => self.work(c.principal, c.request, now_ms),
            Some("attempts") => self.attempts(now_ms),
            Some("decisions") => self.decisions(),
            Some("metrics") => self.metrics(now_ms),
            Some("finalizers") => self.list_finalizers(),
            Some("approvals") => self.list_approvals(),
            Some("projects") => self.list_projects(c.request),
            Some(_) | None => Err(super::replicated::no_route()),
        }
    }

    pub(super) fn d_rw_root(
        &self,
        method: &str,
        segments: &[&str],
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let now_ms = c.now_ms;
        match (method, segments.first().copied()) {
            ("GET", Some("disruption-budgets")) => self.get_disruption_budgets(),
            ("POST", Some("disruption-budgets")) => self.d_disruption_budgets_set(c),
            ("GET", Some("presence")) => self.presence_list(now_ms),
            ("POST", Some("presence")) => self.d_presence_heartbeat(c),
            ("GET", Some("swarms")) => self.list_swarms(),
            ("POST", Some("swarms")) => self.d_swarm_create(c),
            ("GET", Some("tokens")) => self.list_tokens(),
            ("POST", Some("tokens")) => self.d_token_create(c),
            (_, Some(_) | None) => Err(super::replicated::no_route()),
        }
    }
}
