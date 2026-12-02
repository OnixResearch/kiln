//! Sub-dispatch helpers for dispatch, placement, swarm, remediation, rail, project, cairn, and hc routes.

impl crate::gateway::core::Service {
    pub(super) fn d_dispatch_post(
        &self,
        segments: &[&str],
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        match segments.get(1).copied() {
            Some("pause") => self.dispatch_pause(machine, body, now_ms),
            Some("resume") => self.dispatch_resume(machine, body, now_ms),
            Some(_) | None => Err(crate::gateway::core::err_reply(
                404,
                "fleet_route",
                "no such route",
            )),
        }
    }

    pub(super) fn d_place_get(
        &self,
        segments: &[&str],
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let machine = c.principal.machine.as_str();
        match segments.get(1).copied() {
            Some("capabilities") => self.placement_capabilities(machine, c.request),
            Some("guest-move") => self.guest_move_overview(machine, c.request),
            Some(_) | None => Err(crate::gateway::core::err_reply(
                404,
                "fleet_route",
                "no such route",
            )),
        }
    }

    pub(super) fn d_place_post(
        &self,
        segments: &[&str],
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let machine = c.principal.machine.as_str();
        match segments.get(1).copied() {
            Some("split") => self.placement_submit(machine, c.request, c.now_ms),
            Some("move") => self.move_submit(machine, c.request, c.now_ms),
            Some("guest-move") => self.guest_move_submit(machine, c.request, c.now_ms),
            Some(_) | None => Err(crate::gateway::core::err_reply(
                404,
                "fleet_route",
                "no such route",
            )),
        }
    }

    pub(super) fn d_place_plan(
        &self,
        segments: &[&str],
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let machine = c.principal.machine.as_str();
        match segments.get(1).copied() {
            Some("split") => self.placement_preview(machine, c.request, c.now_ms),
            Some("move") => self.move_preview(machine, c.request, c.now_ms),
            Some("guest-move") => self.guest_move_preview(machine, c.request, c.now_ms),
            Some(_) | None => Err(crate::gateway::core::err_reply(
                404,
                "fleet_route",
                "no such route",
            )),
        }
    }

    pub(super) fn d_place_id(
        &self,
        segments: &[&str],
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let machine = c.principal.machine.as_str();
        match segments.get(1).copied() {
            Some("split") => self.placement_status(machine, c.request, id, c.now_ms),
            Some("move") => self.move_status(machine, c.request, id, c.now_ms),
            Some("guest-move") => self.guest_move_status(machine, c.request, id),
            Some(_) | None => Err(crate::gateway::core::err_reply(
                404,
                "fleet_route",
                "no such route",
            )),
        }
    }

    pub(super) fn d_swarm_get(
        &self,
        segments: &[&str],
        id: &str,
        query: Option<&str>,
    ) -> crate::gateway::core::Handled {
        match segments.get(2).copied() {
            Some("board") => self.read_swarm_board(id, query),
            Some("graph") => self.swarm_graph(id, query),
            Some(_) | None => Err(crate::gateway::core::err_reply(
                404,
                "fleet_route",
                "no such route",
            )),
        }
    }

    pub(super) fn d_swarm_post(
        &self,
        segments: &[&str],
        id: &str,
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        match segments.get(2).copied() {
            Some("members") => self.swarm_member(machine, id, body, now_ms),
            Some("board") => self.post_swarm_board(machine, id, body, now_ms),
            Some("verdicts") => self.swarm_verdict(machine, id, body, now_ms),
            Some("watchdog") => self.swarm_watchdog(machine, id, body, now_ms),
            Some("failover") => self.swarm_failover(machine, id, body, now_ms),
            Some(_) | None => Err(crate::gateway::core::err_reply(
                404,
                "fleet_route",
                "no such route",
            )),
        }
    }

    pub(super) fn d_remediate(
        &self,
        segments: &[&str],
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        match segments.get(1).copied() {
            Some("plan") => self.remediate_plan(body, now_ms),
            Some("apply") => self.remediate_apply(machine, body, now_ms),
            Some(_) | None => Err(crate::gateway::core::err_reply(
                404,
                "fleet_route",
                "no such route",
            )),
        }
    }

    pub(super) fn d_scale(
        &self,
        segments: &[&str],
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        match segments.get(2).copied() {
            Some("plan") => self.compute_scale_plan(body, now_ms),
            Some("apply") => self.compute_scale_apply(machine, body, now_ms),
            Some(_) | None => Err(crate::gateway::core::err_reply(
                404,
                "fleet_route",
                "no such route",
            )),
        }
    }

    pub(super) fn d_rail_post(
        &self,
        segments: &[&str],
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let machine = c.principal.machine.as_str();
        let body = &c.request.body;
        let now_ms = c.now_ms;
        match segments.get(1).copied() {
            Some("enqueue") => self.merge_train_enqueue(machine, body, now_ms),
            Some("dequeue") => self.merge_train_dequeue(machine, body, now_ms),
            Some("pause") => self.merge_train_pause(machine, body, now_ms),
            Some("resume") => self.merge_train_resume(machine, body, now_ms),
            Some("reorder") => self.merge_train_reorder(machine, body, now_ms),
            Some("flush") => self.merge_train_flush(c.principal, body, now_ms),
            Some(_) | None => Err(crate::gateway::core::err_reply(
                404,
                "fleet_route",
                "no such route",
            )),
        }
    }

    pub(super) fn d_proj_post(
        &self,
        segments: &[&str],
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let body = &c.request.body;
        match segments.get(1).copied() {
            Some("enroll") => self.enroll_project(c.principal, body, c.now_ms),
            Some("remove") => self.remove_project(c.principal, body, c.now_ms),
            Some("sync-cairns") => self.projects_sync_cairns(c.principal, body, c.now_ms),
            Some(_) | None => Err(crate::gateway::core::err_reply(
                404,
                "fleet_route",
                "no such route",
            )),
        }
    }

    pub(super) fn d_cairn_get(
        &self,
        segments: &[&str],
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        match segments.get(1).copied() {
            Some("changes") => self.cairn_changes(c.request),
            Some("detail") => self.cairn_detail(c.request.query.as_deref()),
            Some(_) | None => Err(crate::gateway::core::err_reply(
                404,
                "fleet_route",
                "no such route",
            )),
        }
    }

    pub(super) fn d_cairn_post(
        &self,
        segments: &[&str],
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let body = &c.request.body;
        match segments.get(1).copied() {
            Some("create") => self.cairn_create(c.principal, body),
            Some("artifact") => self.cairn_artifact(c.principal, body),
            Some("validate") => self.cairn_validate(c.principal, body),
            Some("depend") => self.cairn_depend(c.principal, body),
            Some("promote") => self.cairn_promote(c.principal, body, c.now_ms),
            Some("archive") => self.cairn_archive(c.principal, body, c.now_ms),
            Some(_) | None => Err(crate::gateway::core::err_reply(
                404,
                "fleet_route",
                "no such route",
            )),
        }
    }

    pub(super) fn d_hc_post(
        &self,
        segments: &[&str],
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        match segments.get(2).copied() {
            Some("register") => self.register_hc_connection(c.principal, &c.request.body, c.now_ms),
            Some("remove") => self.remove_hc_connection(c.principal, &c.request.body),
            Some(_) | None => Err(crate::gateway::core::err_reply(
                404,
                "fleet_route",
                "no such route",
            )),
        }
    }
}
