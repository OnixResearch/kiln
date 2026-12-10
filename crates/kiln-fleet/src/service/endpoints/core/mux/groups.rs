//! Sub-dispatch helpers for root, machine, window, claim, work, and attempt route groups.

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
            Some(_) | None => Err(crate::gateway::core::err_reply(
                404,
                "fleet_route",
                "no such route",
            )),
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
            (_, Some(_) | None) => Err(crate::gateway::core::err_reply(
                404,
                "fleet_route",
                "no such route",
            )),
        }
    }

    pub(super) fn d_machine_post(
        &self,
        segments: &[&str],
        name: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        match segments.get(2).copied() {
            Some("spec") => self.d_machine_spec(name, c),
            Some("status") => self.d_machine_status(name, c),
            Some("pause") => self.d_machine_pause(name, c),
            Some("resume") => self.d_machine_resume(name, c),
            Some("taints") => self.d_machine_taints(name, c),
            Some("drain") => self.d_machine_drain(name, c),
            Some("forget") => self.d_machine_forget(name, c),
            Some(_) | None => Err(crate::gateway::core::err_reply(
                404,
                "fleet_route",
                "no such route",
            )),
        }
    }

    pub(super) fn d_win_post(
        &self,
        segments: &[&str],
        name: &str,
        pane: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        match segments.get(4).copied() {
            Some("capture") => self.d_win_capture(name, pane, c),
            Some("send") => self.d_win_send(name, pane, c),
            Some("keys") => self.d_win_keys(name, pane, c),
            Some("interrupt") => self.d_win_interrupt(name, pane, c),
            Some(_) | None => Err(crate::gateway::core::err_reply(
                404,
                "fleet_route",
                "no such route",
            )),
        }
    }

    pub(super) fn d_win_get(
        &self,
        segments: &[&str],
        name: &str,
        pane: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        match segments.get(4).copied() {
            Some("control") => self.pane_control_get(c.principal, name, pane, c.now_ms),
            Some("stream") => {
                self.pane_stream_sync_fallback(c.principal, name, pane, c.request, c.now_ms)
            }
            Some(_) | None => Err(crate::gateway::core::err_reply(
                404,
                "fleet_route",
                "no such route",
            )),
        }
    }

    pub(super) fn d_win_ctl(
        &self,
        segments: &[&str],
        name: &str,
        pane: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        match segments.get(5).copied() {
            Some("acquire") => self.d_pane_control_acquire(name, pane, c),
            Some("release") => self.d_pane_control_release(name, pane, c),
            Some(_) | None => Err(crate::gateway::core::err_reply(
                404,
                "fleet_route",
                "no such route",
            )),
        }
    }

    pub(super) fn d_finalizer_post(
        &self,
        segments: &[&str],
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        match segments.get(2).copied() {
            Some("confirm") => self.d_finalizer_confirm(id, c),
            Some("force-clear") => self.d_finalizer_force_clear(id, c),
            Some(_) | None => Err(crate::gateway::core::err_reply(
                404,
                "fleet_route",
                "no such route",
            )),
        }
    }

    pub(super) fn d_attempt_post(
        &self,
        segments: &[&str],
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        match segments.get(2).copied() {
            Some("prompt") => self.d_attempt_prompt(id, c),
            Some("interrupt") => self.d_attempt_interrupt(id, c),
            Some("handoff") => self.d_attempt_handoff(id, c),
            Some("cancel") => self.d_attempt_cancel(id, c),
            Some(_) | None => Err(crate::gateway::core::err_reply(
                404,
                "fleet_route",
                "no such route",
            )),
        }
    }
}
