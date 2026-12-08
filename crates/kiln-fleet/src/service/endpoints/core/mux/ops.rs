//! Sub-dispatch helpers for dispatch, placement, swarm, remediation, rail, project, cairn, and hc routes.

impl crate::gateway::core::Service {
    pub(super) fn d_dispatch_post(
        &self,
        segments: &[&str],
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        match segments.get(1).copied() {
            Some("pause") => self.d_dispatch_pause(c),
            Some("resume") => self.d_dispatch_resume(c),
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
        match segments.get(1).copied() {
            Some("split") => self.d_place_split(c),
            Some("move") => self.d_place_move(c),
            Some("guest-move") => self.d_place_guest_move(c),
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
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        match segments.get(2).copied() {
            Some("members") => self.d_swarm_member(id, c),
            Some("board") => self.d_swarm_board(id, c),
            Some("verdicts") => self.d_swarm_verdict(id, c),
            Some("watchdog") => self.d_swarm_watchdog(id, c),
            Some("failover") => self.d_swarm_failover(id, c),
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
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        match segments.get(1).copied() {
            Some("plan") => self.remediate_plan(&c.request.body, c.now_ms),
            Some("apply") => self.d_remediate_apply(c),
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
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        match segments.get(2).copied() {
            Some("plan") => self.compute_scale_plan(&c.request.body, c.now_ms),
            Some("apply") => self.d_scale_apply(c),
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
        match segments.get(1).copied() {
            Some("enqueue") => self.d_merge_train_enqueue(c),
            Some("dequeue") => self.d_merge_train_dequeue(c),
            Some("pause") => self.d_merge_train_pause(c),
            Some("resume") => self.d_merge_train_resume(c),
            Some("reorder") => self.d_merge_train_reorder(c),
            Some("flush") => self.d_merge_train_flush(c),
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
            Some("create") => self.d_cairn_create(c),
            Some("artifact") => self.d_cairn_artifact(c),
            Some("validate") => self.cairn_validate(c.principal, body),
            Some("depend") => self.d_cairn_depend(c),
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
            Some("register") => self.d_hc_register(c),
            Some("remove") => self.d_hc_remove(c),
            Some(_) | None => Err(crate::gateway::core::err_reply(
                404,
                "fleet_route",
                "no such route",
            )),
        }
    }
}
