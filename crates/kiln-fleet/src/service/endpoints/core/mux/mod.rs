//! Fleet `/v1/*` request routing with exact RPC-registry match anchors.

pub(crate) mod dispatch_op;
pub(in crate::gateway) mod groups;
pub(in crate::gateway) mod known;
pub(in crate::gateway) mod ops;
pub(in crate::gateway) mod replicated;
pub(in crate::gateway) mod rollout;
pub(in crate::gateway) mod tier;
pub(in crate::gateway) mod triggers;

pub(in crate::gateway) struct DispatchCtx<'a> {
    pub(in crate::gateway) principal: &'a kiln_fleet_core::multi_user::PrincipalIdentity,
    pub(in crate::gateway) request: &'a crate::http::Request,
    pub(in crate::gateway) now_ms: u64,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::gateway) enum PlacementOp {
    SplitPlan,
    SplitSubmit,
    MovePlan,
    MoveSubmit,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::gateway) enum GuestMoveOp {
    Plan,
    Submit,
}

impl crate::gateway::core::Service {
    // r[impl kiln.fleet.unified_console_surface]
    /// Route one request from an authenticated `machine`.
    #[must_use]
    pub fn route(
        &self,
        machine: &str,
        request: &crate::http::Request,
        now_ms: u64,
    ) -> crate::http::Response {
        match self.resolve_principal_boxed(machine, None, request, now_ms) {
            Ok(principal) => {
                let response = self.route_with_principal(&principal, request, now_ms);
                self.maybe_forward_to_leader(machine, None, request, response)
            }
            Err(response) => response.into_response(),
        }
    }

    /// Route one request with an already-resolved [`kiln_fleet_core::multi_user::PrincipalIdentity`].
    #[must_use]
    pub fn route_with_principal(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        request: &crate::http::Request,
        now_ms: u64,
    ) -> crate::http::Response {
        let _auth_guard = crate::gateway::core::auth::ReplicatedApplyAuthGuard::enter_request(
            self.is_principal_operator_machine(principal),
            principal.token_id.is_some() && principal.is_admin(),
        );
        if matches!(request.path.as_str(), "/" | "/ui") {
            if request.method != "GET" {
                return crate::http::Response::error(
                    405,
                    "fleet_method",
                    "method not allowed on this route",
                );
            }
            return crate::gateway::core::diag::html::console_pointer_response(
                self.config.console_url.as_deref(),
            );
        }
        if request.path == "/metrics" {
            if request.method != "GET" {
                return crate::http::Response::error(
                    405,
                    "fleet_method",
                    "method not allowed on this route",
                );
            }
            if let Err(response) = self.preflight_metrics_request(principal) {
                return response.into_response();
            }
            return self
                .metrics(now_ms)
                .unwrap_or_else(crate::gateway::core::ReplyErr::into_response);
        }
        let Some(rest) = request.path.strip_prefix("/v1/") else {
            return crate::http::Response::error(404, "fleet_route", "no such route");
        };
        let method = request.method.as_str();
        if let Err(response) = self.preflight_v1_request(principal, method, request) {
            return response.into_response();
        }
        let ctx = DispatchCtx {
            principal,
            request,
            now_ms,
        };
        let response = self
            .dispatch_trigger_ingress(method, rest, &ctx)
            .or_else(|| self.dispatch_rollout_plan(method, rest, &ctx))
            .unwrap_or_else(|| self.dispatch_v1(method, rest, &ctx));
        if method != "GET" && (200..300).contains(&response.status) {
            self.notify_watch();
        }
        response
    }

    fn preflight_metrics_request(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
    ) -> Result<(), crate::gateway::core::ReplyErr> {
        if principal.token_id.is_some() {
            let action = tier::required_token_action("GET", "/v1/metrics");
            if !kiln_fleet_core::tokens::role_permits(principal.role, action) {
                return Err(crate::gateway::core::err_reply(
                    403,
                    "fleet_token",
                    format!(
                        "api token role `{:?}` does not permit `{:?}`",
                        principal.role, action
                    ),
                ));
            }
        }
        if let Some(spec) = crate::gateway::core::catalog::lookup_rpc_route("GET", "/v1/metrics") {
            self.enforce_rpc_access_tier(spec, principal)?;
        }
        Ok(())
    }

    fn preflight_v1_request(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        method: &str,
        request: &crate::http::Request,
    ) -> Result<(), crate::gateway::core::ReplyErr> {
        if principal.token_id.is_some() {
            let action = tier::required_token_action(method, &request.path);
            if !kiln_fleet_core::tokens::role_permits(principal.role, action) {
                return Err(crate::gateway::core::err_reply(
                    403,
                    "fleet_token",
                    format!(
                        "api token role `{:?}` does not permit `{:?}`",
                        principal.role, action
                    ),
                ));
            }
        }
        if let Some(spec) = crate::gateway::core::catalog::lookup_rpc_route(method, &request.path) {
            self.enforce_rpc_access_tier(spec, principal)?;
        }
        if let Err((status, code, message)) = crate::gateway::core::catalog::match_rpc_endpoint(
            method,
            &request.path,
            request.query.as_deref(),
        ) {
            return Err(crate::gateway::core::err_reply(status, code, message));
        }
        Ok(())
    }

    fn dispatch_v1(&self, method: &str, rest: &str, c: &DispatchCtx<'_>) -> crate::http::Response {
        let segments: Vec<&str> = rest.trim_end_matches('/').split('/').collect();
        let has_slash = rest.ends_with('/');
        let m = c.principal.machine.as_str();
        let b = &c.request.body;
        let q = c.request.query.as_deref();
        let t = c.now_ms;
        let outcome = match (method, segments.as_slice()) {
            // Every claim/work/project/promotion mutation is a replicated
            // command: it runs only under a sealed `CommitAuthority` minted by
            // leader fencing. Each arm dispatches through a route-specific
            // wrapper so static authority-coverage scanning keeps each route's
            // holder role isolated.
            ("POST", ["claims"]) => self.d_claim_acquire(c),
            ("POST", ["claims", "renew-session"]) => self.d_claim_renew_session(c),
            ("POST", ["claims", "release-session"]) => self.d_claim_release_session(c),
            ("POST", ["claims", "liveness"]) => self.d_claim_liveness(c),
            ("POST", ["claims", id, "renew"]) => self.d_claim_renew(id, c),
            ("POST", ["claims", id, "release"]) => self.d_claim_release(id, c),
            ("POST", ["claims", id, "widen"]) => self.d_claim_widen(id, c),
            ("POST", ["claims", id, "narrow"]) => self.d_claim_narrow(id, c),
            ("POST", ["claims", id, "touched"]) => self.d_claim_touched(id, c),
            ("POST", ["work", "admit"]) => self.d_work_admit(c),
            ("POST", ["work", id, "priority"]) => self.d_work_priority(id, c),
            ("POST", ["work", id, "reset-budget"]) => self.d_work_reset_budget(id, c),
            ("POST", ["work", id, "promote-fleet"]) => self.d_work_promote_fleet(id, c),
            ("POST", ["work", id, "cancel"]) => self.d_work_cancel(id, c),
            ("POST", ["cairn", "promote"]) => self.d_cairn_promote(c),
            ("POST", ["cairn", "archive"]) => self.d_cairn_archive(c),
            ("POST", ["projects", "enroll"]) => self.d_proj_enroll(c),
            ("POST", ["projects", "remove"]) => self.d_proj_remove(c),
            ("POST", ["projects", "sync-cairns"]) => self.d_proj_sync_cairns(c),
            (
                "GET",
                [
                    "health" | "whoami" | "snapshot" | "watch" | "machines" | "windows"
                    | "fairness" | "repositories" | "version" | "work" | "attempts" | "decisions"
                    | "metrics" | "finalizers" | "approvals" | "projects",
                ],
            ) => self.d_get_root(&segments, c),
            ("GET", ["claims"]) => self.list_claims(q, t),
            ("GET" | "POST", ["disruption-budgets" | "presence" | "swarms" | "tokens"]) => {
                self.d_rw_root(method, &segments, c)
            }
            ("GET", ["machines", "drift"]) => self.machines_drift(t),
            ("GET", ["machines", name, "windows"]) if !has_slash => {
                self.herdr_windows(c.principal, name, c.request, t)
            }
            ("POST", ["machines", name, "spec"]) => self.d_machine_spec(name, c),
            ("POST", ["machines", name, "status"]) => self.d_machine_status(name, c),
            ("POST", ["machines", name, "pause"]) => self.d_machine_pause(name, c),
            ("POST", ["machines", name, "resume"]) => self.d_machine_resume(name, c),
            ("POST", ["machines", name, "taints"]) => self.d_machine_taints(name, c),
            ("POST", ["machines", name, "drain"]) => self.d_machine_drain(name, c),
            ("POST", ["machines", name, "forget"]) => self.d_machine_forget(name, c),
            ("POST", ["machines", name, "windows", pane, "capture"]) if !has_slash => {
                self.d_win_capture(name, pane, c)
            }
            ("POST", ["machines", name, "windows", pane, "send"]) if !has_slash => {
                self.d_win_send(name, pane, c)
            }
            ("POST", ["machines", name, "windows", pane, "keys"]) if !has_slash => {
                self.d_win_keys(name, pane, c)
            }
            ("POST", ["machines", name, "windows", pane, "interrupt"]) if !has_slash => {
                self.d_win_interrupt(name, pane, c)
            }
            ("GET", ["machines", name, "windows", pane, "control"]) if !has_slash => {
                self.pane_control_get(c.principal, name, pane, t)
            }
            ("GET", ["machines", name, "windows", pane, "stream"]) if !has_slash => {
                self.pane_stream_sync_fallback(c.principal, name, pane, c.request, t)
            }
            ("POST", ["machines", name, "windows", pane, "control", "acquire"]) if !has_slash => {
                self.d_pane_control_acquire(name, pane, c)
            }
            ("POST", ["machines", name, "windows", pane, "control", "release"]) if !has_slash => {
                self.d_pane_control_release(name, pane, c)
            }
            ("POST", ["finalizers", id, "confirm"]) => self.d_finalizer_confirm(id, c),
            ("POST", ["finalizers", id, "force-clear"]) => self.d_finalizer_force_clear(id, c),
            ("GET", ["claims", "units"]) => self.claim_units(q),
            ("GET", ["attempts", id, "pane"]) => self.attempt_pane(id, q),
            ("POST", ["attempts", id, "prompt"]) => self.d_attempt_prompt(id, c),
            ("POST", ["attempts", id, "interrupt"]) => self.d_attempt_interrupt(id, c),
            ("POST", ["attempts", id, "handoff"]) => self.d_attempt_handoff(id, c),
            ("POST", ["attempts", id, "cancel"]) => self.d_attempt_cancel(id, c),
            ("POST", ["decisions", id, "answer"]) => self.d_decision_answer(id, c),
            ("GET", ["dispatch", "status"]) => Ok(self.dispatch_status()),
            ("POST", ["dispatch", "pause"]) => self.d_dispatch_pause(c),
            ("POST", ["dispatch", "resume"]) => self.d_dispatch_resume(c),
            ("GET", ["placement", "capabilities"]) => self.placement_capabilities(m, c.request),
            ("GET", ["placement", "guest-move"]) => self.guest_move_overview(m, c.request),
            ("POST", ["placement", "split"]) => self.d_place_split(c),
            ("POST", ["placement", "move"]) => self.d_place_move(c),
            ("POST", ["placement", "guest-move"]) => self.d_place_guest_move(c),
            ("POST", ["placement", "split", "plan"]) => {
                self.placement_op(PlacementOp::SplitPlan, m, c.request, t)
            }
            ("POST", ["placement", "move", "plan"]) => {
                self.placement_op(PlacementOp::MovePlan, m, c.request, t)
            }
            ("POST", ["placement", "guest-move", "plan"]) => {
                self.guest_move_op(GuestMoveOp::Plan, m, c.request, t)
            }
            ("GET", ["placement", "split", id]) if *id != "plan" => {
                self.placement_status_op(false, m, c.request, id, t)
            }
            ("GET", ["placement", "move", id]) if *id != "plan" => {
                self.placement_status_op(true, m, c.request, id, t)
            }
            ("GET", ["placement", "guest-move", id]) if *id != "plan" => {
                self.guest_move_status(m, c.request, id)
            }
            ("GET", ["swarms", id]) => self.get_swarm(id),
            ("GET", ["swarms", id, "board"]) => self.read_swarm_board(id, q),
            ("GET", ["swarms", id, "graph"]) => self.swarm_graph(id, q),
            ("POST", ["swarms", id, "members"]) => self.d_swarm_member(id, c),
            ("POST", ["swarms", id, "board"]) => self.d_swarm_board(id, c),
            ("POST", ["swarms", id, "verdicts"]) => self.d_swarm_verdict(id, c),
            ("POST", ["swarms", id, "watchdog"]) => self.d_swarm_watchdog(id, c),
            ("POST", ["swarms", id, "failover"]) => self.d_swarm_failover(id, c),
            ("GET", ["reconcile", "plan"]) => self.reconcile_plan(t),
            ("POST", ["workload-identity", "token"]) => self.d_workload_identity_token(c),
            ("POST", ["tokens", id, "revoke"]) => self.d_token_revoke(id, c),
            ("POST", ["approvals", id, "approve"]) => self.d_approval_approve(id, c),
            ("POST", ["remediate", "plan"]) => self.remediate_plan(b, t),
            ("POST", ["remediate", "apply"]) => self.d_remediate_apply(c),
            ("POST", ["config", "reload"]) => self.d_config_reload(c),
            ("POST", ["compute", "scale", "plan"]) => self.compute_scale_plan(b, t),
            ("POST", ["compute", "scale", "apply"]) => self.d_scale_apply(c),
            ("GET", ["merge-train", "status"]) => self.merge_train_status(c.request, t),
            (
                "POST",
                [
                    "merge-train",
                    "enqueue" | "dequeue" | "pause" | "resume" | "reorder" | "flush" | "derivation"
                    | "proof",
                ],
            ) => self.d_rail_post(&segments, c),
            ("GET", ["cairn", "changes"]) => self.cairn_changes(c.request),
            ("GET", ["cairn", "detail"]) => self.cairn_detail(q),
            ("POST", ["cairn", "create"]) => self.d_cairn_create(c),
            ("POST", ["cairn", "artifact"]) => self.d_cairn_artifact(c),
            ("POST", ["cairn", "validate"]) => self.cairn_validate(c.principal, b),
            ("POST", ["cairn", "depend"]) => self.d_cairn_depend(c),
            ("GET", ["slurm", "status"]) => self.slurm_status(c.principal, c.request, t),
            ("POST", ["slurm", "submit"]) => self.d_slurm_submit(c),
            ("GET", ["slurm", "jobs", id]) => self.slurm_job_detail(c.principal, id, t),
            ("POST", ["slurm", "jobs", id, "cancel"]) => self.d_slurm_job_cancel(id, c),
            ("POST", ["slurm", "cairn-dag", "launch"]) => self.d_slurm_cairn_dag_launch(c),
            ("GET", ["hc", "connections"]) => self.list_hc_connections(c.principal, c.request),
            ("POST", ["hc", "connections", "register"]) => self.d_hc_register(c),
            ("POST", ["hc", "connections", "remove"]) => self.d_hc_remove(c),
            ("GET", ["fleet", "rollout", "status"]) => self.rollout_status(q, t),
            ("POST", ["fleet", "watchdog-probe"]) => self.d_watchdog_probe(c),
            _ if known::has_v1_route_path(&segments) => Err(crate::gateway::core::err_reply(
                405,
                "fleet_method",
                "method not allowed on this route",
            )),
            _ => Err(crate::gateway::core::err_reply(
                404,
                "fleet_route",
                "no such route",
            )),
        };
        outcome.unwrap_or_else(crate::gateway::core::ReplyErr::into_response)
    }
}
