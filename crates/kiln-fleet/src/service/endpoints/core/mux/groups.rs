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
        let machine = c.principal.machine.as_str();
        let body = &c.request.body;
        let query = c.request.query.as_deref();
        let now_ms = c.now_ms;
        match (method, segments.first().copied()) {
            ("GET", Some("disruption-budgets")) => self.get_disruption_budgets(),
            ("POST", Some("disruption-budgets")) => {
                self.set_disruption_budgets(machine, body, now_ms)
            }
            ("GET", Some("presence")) => self.presence_list(now_ms),
            ("POST", Some("presence")) => self.presence_heartbeat(c.principal, body, now_ms),
            ("GET", Some("claims")) => self.list_claims(query, now_ms),
            ("POST", Some("claims")) => self.acquire(machine, body, now_ms),
            ("GET", Some("swarms")) => self.list_swarms(),
            ("POST", Some("swarms")) => self.create_swarm(machine, body, now_ms),
            ("GET", Some("tokens")) => self.list_tokens(),
            ("POST", Some("tokens")) => self.create_token(machine, body, now_ms),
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
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        match segments.get(2).copied() {
            Some("spec") => self.set_machine_spec(machine, name, body, now_ms),
            Some("status") => self.report_machine_status(machine, name, body, now_ms),
            Some("pause") => self.pause_machine(machine, name, body, now_ms),
            Some("resume") => self.resume_machine(machine, name, body, now_ms),
            Some("taints") => self.set_machine_taints(machine, name, body, now_ms),
            Some("drain") => self.drain_machine(machine, name, body, now_ms),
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
            Some("capture") => self.capture_herdr_window(c.principal, name, pane, c.request),
            Some("send") => self.send_herdr_window(c.principal, name, pane, c.request, c.now_ms),
            Some("keys") => self.keys_herdr_window(c.principal, name, pane, c.request, c.now_ms),
            Some("interrupt") => {
                self.interrupt_herdr_window(c.principal, name, pane, c.request, c.now_ms)
            }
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
            Some("acquire") => {
                self.pane_control_acquire(c.principal, name, pane, &c.request.body, c.now_ms)
            }
            Some("release") => {
                self.pane_control_release(c.principal, name, pane, &c.request.body, c.now_ms)
            }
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
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        match segments.get(2).copied() {
            Some("confirm") => self.confirm_finalizer(machine, id, body, now_ms),
            Some("force-clear") => self.force_clear_finalizer(machine, id, body, now_ms),
            Some(_) | None => Err(crate::gateway::core::err_reply(
                404,
                "fleet_route",
                "no such route",
            )),
        }
    }

    pub(super) fn d_claim_post(
        &self,
        segments: &[&str],
        id: &str,
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        match segments.get(2).copied() {
            Some("renew") => self.renew(machine, id, body, now_ms),
            Some("release") => self.release(machine, id, body, now_ms),
            Some("widen") => self.widen(machine, id, body, now_ms),
            Some("narrow") => self.narrow(machine, id, body, now_ms),
            Some("touched") => self.touch_claim(machine, id, body, now_ms),
            Some(_) | None => Err(crate::gateway::core::err_reply(
                404,
                "fleet_route",
                "no such route",
            )),
        }
    }

    pub(super) fn d_work_post(
        &self,
        segments: &[&str],
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        match segments.get(2).copied() {
            Some("priority") => self.reprioritize_work(c.principal, id, &c.request.body, c.now_ms),
            Some("reset-budget") => {
                self.reset_work_budget(c.principal, id, &c.request.body, c.now_ms)
            }
            Some("promote-fleet") => {
                self.promote_work_fleet(c.principal, id, &c.request.body, c.now_ms)
            }
            Some("cancel") => self.cancel_work(c.principal, id, &c.request.body, c.now_ms),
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
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        match segments.get(2).copied() {
            Some("prompt") => self.attempt_prompt(machine, id, body, now_ms),
            Some("interrupt") => self.attempt_interrupt(machine, id, body, now_ms),
            Some("handoff") => self.handoff(machine, id, body, now_ms),
            Some("cancel") => self.cancel(machine, id, body, now_ms),
            Some(_) | None => Err(crate::gateway::core::err_reply(
                404,
                "fleet_route",
                "no such route",
            )),
        }
    }
}
