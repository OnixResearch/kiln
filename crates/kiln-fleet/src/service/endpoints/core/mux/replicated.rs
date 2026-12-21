//! Replicated control-plane commands and leader-fenced external action gates.
//!
//! [`Service::apply_replicated`](crate::gateway::core::Service) is the
//! replicated state machine. It takes a sealed [`CommitAuthority`] by value,
//! which only [`authorize_commit`] (single-node plane) or the cluster's replica
//! apply path (a quorum-committed, fence-checked log entry) mints. A follower,
//! a deposed leader, or a leader holding a stale fence therefore cannot reach
//! any control-plane mutation handler through the API, while every replica
//! executes every committed command, in log order, against its own stores.

use crate::orchestrate::plane::cluster::fence::{
    AuthorizedCommit, CommitAuthority, CommitIntent, CommitRefusal, authorize_commit,
};
use crate::orchestrate::plane::cluster::{
    MAX_SNAPSHOT_IMAGE_BYTES, RaftClusterError, ReplicaApplier, ReplicaSnapshotter,
    SnapshotPayloads,
};

const MAX_MERGE_TRAIN_SNAPSHOT_BYTES: usize = 2 * 1024 * 1024;

fn refusal_reply(refusal: &CommitRefusal) -> crate::gateway::core::ReplyErr {
    let mut response =
        crate::http::Response::error(refusal.http_status(), refusal.code(), refusal.to_string());
    if let Some(object) = response.body.as_object_mut() {
        object.insert("cluster".to_owned(), serde_json::json!(refusal));
    }
    crate::gateway::core::ReplyErr::from(response)
}

pub(super) fn no_route() -> crate::gateway::core::ReplyErr {
    crate::gateway::core::err_reply(404, "fleet_route", "no such route")
}

macro_rules! replicated_dispatch {
    (machine_body { $($fn_name:ident => $target:ident),* $(,)? }) => {
        $(
            pub(super) fn $fn_name(
                &self,
                c: &super::DispatchCtx<'_>,
            ) -> crate::gateway::core::Handled {
                let m = c.principal.machine.as_str();
                self.admit_replicated(c, |_| self.$target(m, &c.request.body, c.now_ms))
            }
        )*
    };
    (machine_id_body { $($fn_name:ident => $target:ident),* $(,)? }) => {
        $(
            pub(super) fn $fn_name(
                &self,
                id: &str,
                c: &super::DispatchCtx<'_>,
            ) -> crate::gateway::core::Handled {
                let m = c.principal.machine.as_str();
                self.admit_replicated(c, |_| self.$target(m, id, &c.request.body, c.now_ms))
            }
        )*
    };
    (principal_body { $($fn_name:ident => $target:ident),* $(,)? }) => {
        $(
            pub(super) fn $fn_name(
                &self,
                c: &super::DispatchCtx<'_>,
            ) -> crate::gateway::core::Handled {
                self.admit_replicated(c, |_| self.$target(c.principal, &c.request.body, c.now_ms))
            }
        )*
    };
    (principal_id_body { $($fn_name:ident => $target:ident),* $(,)? }) => {
        $(
            pub(super) fn $fn_name(
                &self,
                id: &str,
                c: &super::DispatchCtx<'_>,
            ) -> crate::gateway::core::Handled {
                self.admit_replicated(c, |_| {
                    self.$target(c.principal, id, &c.request.body, c.now_ms)
                })
            }
        )*
    };
    (fenced_principal_body { $($fn_name:ident => $target:ident),* $(,)? }) => {
        $(
            pub(super) fn $fn_name(
                &self,
                c: &super::DispatchCtx<'_>,
            ) -> crate::gateway::core::Handled {
                let _fence = self.require_leader_fence()?;
                self.$target(c.principal, &c.request.body)
            }
        )*
    };
    (prepared_principal_body { $($fn_name:ident => $prepare:ident, $apply:ident),* $(,)? }) => {
        $(
            pub(super) fn $fn_name(
                &self,
                c: &super::DispatchCtx<'_>,
            ) -> crate::gateway::core::Handled {
                self.admit_replicated_prepared(
                    c,
                    || self.$prepare(c.principal, &c.request.body, c.now_ms),
                    || self.$apply(c.principal, &c.request.body, c.now_ms),
                )
            }
        )*
    };
    (replicated_pane_body { $($fn_name:ident => $target:ident),* $(,)? }) => {
        $(
            pub(super) fn $fn_name(
                &self,
                name: &str,
                pane: &str,
                c: &super::DispatchCtx<'_>,
            ) -> crate::gateway::core::Handled {
                self.admit_replicated(c, |_| {
                    self.$target(c.principal, name, pane, &c.request.body, c.now_ms)
                })
            }
        )*
    };
    (fenced_window_now { $($fn_name:ident => $target:ident),* $(,)? }) => {
        $(
            pub(super) fn $fn_name(
                &self,
                name: &str,
                pane: &str,
                c: &super::DispatchCtx<'_>,
            ) -> crate::gateway::core::Handled {
                let _fence = self.require_leader_fence()?;
                self.$target(c.principal, name, pane, c.request, c.now_ms)
            }
        )*
    };
    (fenced_placement { $($fn_name:ident => $method:ident($op:expr)),* $(,)? }) => {
        $(
            pub(super) fn $fn_name(
                &self,
                c: &super::DispatchCtx<'_>,
            ) -> crate::gateway::core::Handled {
                let _fence = self.require_leader_fence()?;
                self.$method($op, c.principal.machine.as_str(), c.request, c.now_ms)
            }
        )*
    };
}

impl crate::gateway::core::Service {
    /// Enforce that this node is the ready fenced cluster leader before
    /// executing a non-replicated live external action (Herdr PTY, Slurm,
    /// placement, deploy remediation, workload identity, CI trigger ingress).
    /// Returns the sealed [`VerifiedLeaderFence`] proof (never discarded).
    pub(super) fn require_leader_fence(
        &self,
    ) -> Result<
        crate::orchestrate::plane::cluster::fence::VerifiedLeaderFence,
        crate::gateway::core::ReplyErr,
    > {
        let Some(cluster) = self.cluster() else {
            return Ok(
                crate::orchestrate::plane::cluster::fence::VerifiedLeaderFence::single_node(
                    &self.config.machine,
                ),
            );
        };
        cluster
            .verify_leader()
            .map_err(|refusal| refusal_reply(&refusal))
    }

    /// Execute one Aspen Wave 3 durable scheduled tick (`cairn-intake`,
    /// `github-poll`, `spec-sync`, `status-reporter`) strictly behind
    /// `require_leader_fence()`. Standby voters refuse execution with zero
    /// side effects; leadership failover transfers ticks cleanly.
    pub(crate) fn run_fenced_schedule_tick<T>(
        &self,
        kind: crate::orchestrate::plane::cluster::schedule::ScheduledTickKind,
        now_ms: u64,
        tick_fn: impl FnOnce(&crate::orchestrate::plane::cluster::schedule::DurableScheduleClaim) -> T,
    ) -> crate::orchestrate::plane::cluster::schedule::ScheduleTickOutcome<T> {
        self.schedule_adapter.run_fenced_tick(
            self.cluster(),
            &self.config.machine,
            kind,
            now_ms,
            tick_fn,
        )
    }

    fn stamped_intent(
        &self,
        method: &str,
        path: &str,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
    ) -> CommitIntent {
        let is_operator = self.is_principal_operator_machine(principal);
        CommitIntent::new(method, path, principal, body).with_operator(is_operator)
    }

    /// Replicate an internal leader-initiated mutation through Raft when
    /// running in cluster mode. Returns `Ok(None)` in single-node mode so the
    /// caller runs locally, or `Ok(Some(response))` once committed and applied
    /// on the leader.
    ///
    /// # Errors
    /// Returns a diagnostic if this node is not the ready leader or consensus
    /// commit fails.
    pub(crate) fn replicate_internal(
        &self,
        method: &str,
        path: &str,
        body: &[u8],
        now_ms: u64,
    ) -> Result<Option<crate::http::Response>, String> {
        let Some(cluster) = self.cluster() else {
            return Ok(None);
        };
        let principal = kiln_fleet_core::multi_user::PrincipalIdentity {
            machine: self.config.machine.clone(),
            user_login: None,
            token_id: None,
            role: kiln_fleet_core::tokens::TokenRole::Admin,
            allowed_repos: Vec::new(),
        };
        let intent = CommitIntent::new(method, path, &principal, body).with_operator(true);
        match authorize_commit(Some(cluster), intent, now_ms) {
            Ok(AuthorizedCommit::Replicated(commit)) => Ok(Some(commit.response)),
            Ok(AuthorizedCommit::SingleNode { .. }) => Ok(None),
            Err(refusal) => Err(refusal.to_string()),
        }
    }

    /// Admit one replicated command under leader fencing. Single-node, apply
    /// it via the route-specific closure under the minted [`CommitAuthority`];
    /// clustered, answer with the response the leader's own state machine
    /// produced when the command applied in log order.
    fn admit_replicated(
        &self,
        c: &super::DispatchCtx<'_>,
        single_node: impl FnOnce(CommitAuthority) -> crate::gateway::core::Handled,
    ) -> crate::gateway::core::Handled {
        let intent = self.stamped_intent(
            &c.request.method,
            &c.request.path,
            c.principal,
            &c.request.body,
        );
        let admitted = authorize_commit(self.cluster(), intent, c.now_ms).map_err(|refusal| {
            crate::log::info(
                "cluster.commit_refused",
                serde_json::json!({ "path": c.request.path, "refusal": refusal }),
            );
            refusal_reply(&refusal)
        })?;
        match admitted {
            AuthorizedCommit::SingleNode { authority } => single_node(authority),
            AuthorizedCommit::Replicated(commit) => {
                let mut response = commit.response;
                if let Some(object) = response.body.as_object_mut() {
                    object.insert(
                        "cluster_commit".to_owned(),
                        serde_json::json!(commit.receipt),
                    );
                }
                Ok(response)
            }
        }
    }

    /// Admit one leader-prepared replicated command under leader fencing.
    /// Single-node executes `single_node`; clustered verifies leadership FIRST,
    /// invokes `build_payload` ONCE on the leader to resolve non-deterministic
    /// inputs (live foreign claims, `.cairn/claim-units.ncl`, Cairn checkout
    /// details, disk config), and commits the resolved payload through Raft.
    fn admit_replicated_prepared(
        &self,
        c: &super::DispatchCtx<'_>,
        build_payload: impl FnOnce() -> Result<Vec<u8>, crate::gateway::core::ReplyErr>,
        single_node: impl FnOnce() -> crate::gateway::core::Handled,
    ) -> crate::gateway::core::Handled {
        let Some(cluster) = self.cluster() else {
            return single_node();
        };
        let fence = cluster.verify_leader().map_err(|refusal| {
            crate::log::info(
                "cluster.commit_refused",
                serde_json::json!({ "path": c.request.path, "refusal": refusal }),
            );
            refusal_reply(&refusal)
        })?;
        let resolved_body = build_payload()?;
        let intent = self.stamped_intent(
            &c.request.method,
            &c.request.path,
            c.principal,
            &resolved_body,
        );
        let commit = cluster.commit(fence, intent, c.now_ms).map_err(|refusal| {
            crate::log::info(
                "cluster.commit_refused",
                serde_json::json!({ "path": c.request.path, "refusal": refusal }),
            );
            refusal_reply(&refusal)
        })?;
        let mut response = commit.response;
        if let Some(object) = response.body.as_object_mut() {
            object.insert(
                "cluster_commit".to_owned(),
                serde_json::json!(commit.receipt),
            );
        }
        Ok(response)
    }

    // --- Claims (replicated) ---

    pub(super) fn d_claim_acquire(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        let b = &c.request.body;
        let t = c.now_ms;
        let Some(cluster) = self.cluster() else {
            return self.acquire(m, b, t, true);
        };
        let fence = cluster.verify_leader().map_err(|refusal| {
            crate::log::info(
                "cluster.commit_refused",
                serde_json::json!({ "path": c.request.path, "refusal": refusal }),
            );
            refusal_reply(&refusal)
        })?;
        let resolved_body = match self.prepare_replicated_acquire(m, b, t)? {
            crate::gateway::leases::hold::grant::PreparedAcquire::SharedOnly(resp) => {
                return Ok(resp);
            }
            crate::gateway::leases::hold::grant::PreparedAcquire::Commit(bytes) => bytes,
        };
        let intent = self.stamped_intent(
            &c.request.method,
            &c.request.path,
            c.principal,
            &resolved_body,
        );
        let commit = cluster.commit(fence, intent, t).map_err(|refusal| {
            crate::log::info(
                "cluster.commit_refused",
                serde_json::json!({ "path": c.request.path, "refusal": refusal }),
            );
            refusal_reply(&refusal)
        })?;
        let mut response = commit.response;
        if let Some(object) = response.body.as_object_mut() {
            object.insert(
                "cluster_commit".to_owned(),
                serde_json::json!(commit.receipt),
            );
        }
        Ok(response)
    }

    pub(super) fn d_claim_renew_session(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated_prepared(
            c,
            || self.prepare_replicated_renew_session(&c.request.body),
            || self.renew_session_claims(m, &c.request.body, c.now_ms),
        )
    }

    pub(super) fn d_claim_renew(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated_prepared(
            c,
            || self.prepare_replicated_renew(m, id, &c.request.body),
            || self.renew_claim(m, id, &c.request.body, c.now_ms),
        )
    }

    pub(super) fn d_claim_widen(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated_prepared(
            c,
            || self.prepare_replicated_widen(m, id, &c.request.body, c.now_ms),
            || self.widen(m, id, &c.request.body, c.now_ms),
        )
    }

    pub(super) fn d_claim_release(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated_prepared(
            c,
            || self.prepare_replicated_release(m, id, &c.request.body),
            || self.release(m, id, &c.request.body, c.now_ms),
        )
    }

    pub(super) fn d_claim_narrow(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated_prepared(
            c,
            || self.prepare_replicated_narrow(m, id, &c.request.body),
            || self.narrow(m, id, &c.request.body, c.now_ms),
        )
    }

    pub(super) fn d_claim_touched(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated_prepared(
            c,
            || self.prepare_replicated_touched(m, id, &c.request.body),
            || self.touch_claim(m, id, &c.request.body, c.now_ms),
        )
    }

    pub(super) fn d_claim_release_session(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated_prepared(
            c,
            || self.prepare_replicated_release_session(&c.request.body),
            || self.release_session_claims(m, &c.request.body, c.now_ms),
        )
    }

    pub(super) fn d_claim_liveness(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated_prepared(
            c,
            || self.prepare_replicated_liveness(&c.request.body),
            || self.report_claims_liveness(m, &c.request.body, c.now_ms),
        )
    }

    // --- Cairn & Projects (SQLite-mutating routes replicated; checkout-only routes leader-fenced) ---

    pub(super) fn d_cairn_promote(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.admit_replicated_prepared(
            c,
            || self.prepare_replicated_cairn_promote(c.principal, &c.request.body),
            || self.cairn_promote(c.principal, &c.request.body, c.now_ms),
        )
    }

    replicated_dispatch!(prepared_principal_body {
        d_cairn_archive => prepare_replicated_cairn_archive, cairn_archive,
        d_proj_enroll => prepare_replicated_project_enroll, enroll_project,
        d_proj_sync_cairns => prepare_replicated_projects_sync_cairns, projects_sync_cairns,
    });

    // --- Declarative replicated operator dispatchers ---

    replicated_dispatch!(machine_body {
        d_disruption_budgets_set => set_disruption_budgets,
        d_swarm_create => create_swarm,
        d_dispatch_pause => dispatch_pause,
        d_dispatch_resume => dispatch_resume,
        d_merge_train_enqueue => merge_train_enqueue,
        d_merge_train_dequeue => merge_train_dequeue,
        d_merge_train_pause => merge_train_pause,
        d_merge_train_resume => merge_train_resume,
        d_merge_train_reorder => merge_train_reorder,
        d_merge_train_attach_derivation => merge_train_attach_derivation,
        d_merge_train_record_proof => merge_train_record_proof,
    });

    replicated_dispatch!(machine_id_body {
        d_swarm_member => swarm_member,
        d_swarm_board => post_swarm_board,
        d_swarm_verdict => swarm_verdict,
        d_swarm_watchdog => swarm_watchdog,
        d_swarm_failover => swarm_failover,
        d_machine_spec => set_machine_spec,
        d_machine_pause => pause_machine,
        d_machine_resume => resume_machine,
        d_machine_taints => set_machine_taints,
        d_machine_drain => drain_machine,
        d_machine_forget => forget_machine,
        d_finalizer_confirm => confirm_finalizer,
        d_finalizer_force_clear => force_clear_finalizer,
        d_decision_answer => answer,
    });

    replicated_dispatch!(principal_body {
        d_work_admit => admit_work,
        d_proj_remove => remove_project,
        d_presence_heartbeat => presence_heartbeat,
        d_merge_train_flush => merge_train_flush,
        d_remediate_apply => remediate_apply,
    });

    replicated_dispatch!(principal_id_body {
        d_work_priority => reprioritize_work,
        d_work_reset_budget => reset_work_budget,
        d_work_promote_fleet => promote_work_fleet,
        d_work_cancel => cancel_work,
        d_approval_approve => approve_pr,
    });

    replicated_dispatch!(fenced_principal_body {
        d_cairn_create => cairn_create,
        d_cairn_artifact => cairn_artifact,
        d_cairn_depend => cairn_depend,
    });

    /// Replicate API token creation deterministically without placing the
    /// plaintext secret into the Raft log: the leader mints `(plaintext, record)`
    /// locally, commits only the digest-bearing `ApiTokenRecord` through Raft,
    /// and attaches `plaintext` to the HTTP 201 reply on the leader.
    pub(super) fn d_token_create(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        let Some(cluster) = self.cluster() else {
            return self.create_token(m, &c.request.body, c.now_ms);
        };
        let fence = cluster.verify_leader().map_err(|refusal| {
            crate::log::info(
                "cluster.commit_refused",
                serde_json::json!({ "path": c.request.path, "refusal": refusal }),
            );
            refusal_reply(&refusal)
        })?;
        let (plaintext, record) = self.prepare_token_mint(m, &c.request.body, c.now_ms)?;
        let encoded_record = serde_json::to_vec(&record).map_err(|err| {
            crate::gateway::core::err_reply(
                500,
                "fleet_token_encode",
                format!("cannot encode minted token record: {err}"),
            )
        })?;
        let intent = self.stamped_intent(
            &c.request.method,
            &c.request.path,
            c.principal,
            &encoded_record,
        );
        let commit = cluster.commit(fence, intent, c.now_ms).map_err(|refusal| {
            crate::log::info(
                "cluster.commit_refused",
                serde_json::json!({ "path": c.request.path, "refusal": refusal }),
            );
            refusal_reply(&refusal)
        })?;
        let mut response = commit.response;
        if let Some(object) = response.body.as_object_mut() {
            if (200..300).contains(&response.status) {
                object.insert("token".to_owned(), serde_json::json!(plaintext));
            }
            object.insert(
                "cluster_commit".to_owned(),
                serde_json::json!(commit.receipt),
            );
        }
        Ok(response)
    }

    pub(super) fn d_token_revoke(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| self.revoke_token(m, id, c.now_ms))
    }

    // --- Machines (replicated) ---

    pub(super) fn d_machine_status(
        &self,
        name: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        let b = &c.request.body;
        let t = c.now_ms;
        let Some(cluster) = self.cluster() else {
            return self.report_machine_status(m, name, b, t);
        };
        let fence = cluster.verify_leader().map_err(|refusal| {
            crate::log::info(
                "cluster.commit_refused",
                serde_json::json!({ "path": c.request.path, "refusal": refusal }),
            );
            refusal_reply(&refusal)
        })?;
        let resolved_body = match prepare_machine_status_commit(self, m, name, b, t)? {
            std::ops::ControlFlow::Break(resp) => return Ok(resp),
            std::ops::ControlFlow::Continue(bytes) => bytes,
        };
        let intent = self.stamped_intent(
            &c.request.method,
            &c.request.path,
            c.principal,
            &resolved_body,
        );
        let commit = cluster.commit(fence, intent, t).map_err(|refusal| {
            crate::log::info(
                "cluster.commit_refused",
                serde_json::json!({ "path": c.request.path, "refusal": refusal }),
            );
            refusal_reply(&refusal)
        })?;
        let mut response = commit.response;
        if let Some(object) = response.body.as_object_mut() {
            object.insert(
                "cluster_commit".to_owned(),
                serde_json::json!(commit.receipt),
            );
        }
        Ok(response)
    }

    // --- Protected attempt routes (explicit functions for static authority scanning) ---

    pub(super) fn d_attempt_handoff(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| self.handoff(m, id, &c.request.body, c.now_ms))
    }

    pub(super) fn d_attempt_cancel(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| self.cancel(m, id, &c.request.body, c.now_ms))
    }

    pub(super) fn d_hc_register(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.admit_replicated_prepared(
            c,
            || {
                self.precheck_hc_connection_register(&c.request.body)?;
                Ok(c.request.body.clone())
            },
            || self.register_hc_connection(c.principal, &c.request.body, c.now_ms),
        )
    }

    pub(super) fn d_hc_remove(&self, c: &super::DispatchCtx<'_>) -> crate::gateway::core::Handled {
        self.admit_replicated_prepared(
            c,
            || {
                self.precheck_hc_connection_remove(&c.request.body)?;
                Ok(c.request.body.clone())
            },
            || self.remove_hc_connection(c.principal, &c.request.body),
        )
    }

    pub(super) fn d_config_reload(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated_prepared(
            c,
            || self.prepare_reload_config(m, &c.request.body, c.now_ms),
            || self.reload_config(m, &c.request.body, c.now_ms),
        )
    }

    replicated_dispatch!(replicated_pane_body {
        d_pane_control_acquire => pane_control_acquire,
        d_pane_control_release => pane_control_release,
    });

    // --- Leader-fenced live external action wrappers ---

    pub(super) fn d_attempt_prompt(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let _fence = self.require_leader_fence()?;
        self.attempt_prompt(c.principal.machine.as_str(), id, &c.request.body, c.now_ms)
    }

    pub(super) fn d_attempt_interrupt(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let _fence = self.require_leader_fence()?;
        self.attempt_interrupt(c.principal.machine.as_str(), id, &c.request.body, c.now_ms)
    }

    pub(super) fn d_win_capture(
        &self,
        name: &str,
        pane: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let _fence = self.require_leader_fence()?;
        self.capture_herdr_window(c.principal, name, pane, c.request)
    }

    replicated_dispatch!(fenced_window_now {
        d_win_send => send_herdr_window,
        d_win_keys => keys_herdr_window,
        d_win_interrupt => interrupt_herdr_window,
    });

    replicated_dispatch!(fenced_placement {
        d_place_split => placement_op(super::PlacementOp::SplitSubmit),
        d_place_move => placement_op(super::PlacementOp::MoveSubmit),
        d_place_guest_move => guest_move_op(super::GuestMoveOp::Submit),
    });

    pub(super) fn d_scale_apply(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let _fence = self.require_leader_fence()?;
        self.compute_scale_apply(c.principal.machine.as_str(), &c.request.body, c.now_ms)
    }

    pub(super) fn d_slurm_submit(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let _fence = self.require_leader_fence()?;
        self.slurm_submit(c.principal, &c.request.body, c.now_ms)
    }

    pub(super) fn d_slurm_job_cancel(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let _fence = self.require_leader_fence()?;
        self.slurm_job_cancel(c.principal, id, &c.request.body, c.now_ms)
    }

    pub(super) fn d_slurm_cairn_dag_launch(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let _fence = self.require_leader_fence()?;
        self.slurm_cairn_dag_launch(c.principal, &c.request.body, c.now_ms)
    }

    pub(super) fn d_watchdog_probe(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let _fence = self.require_leader_fence()?;
        self.handle_watchdog_probe_http(c.principal, &c.request.body, c.now_ms)
    }

    pub(super) fn d_workload_identity_token(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let _fence = self.require_leader_fence()?;
        self.issue_workload_identity(c.principal, &c.request.body, c.now_ms)
    }

    /// The state machine every cluster replica registers: it applies each
    /// committed command at the leader's admission instant. The service is
    /// held weakly so the voter never keeps it alive past shutdown.
    pub(crate) fn replica_applier(self: &std::sync::Arc<Self>) -> ReplicaApplier {
        let service = std::sync::Arc::downgrade(self);
        ReplicaApplier::new(move |authority, record| {
            let Some(service) = service.upgrade() else {
                return crate::http::Response::error(
                    503,
                    "fleet_service_stopped",
                    "the fleet service stopped before the command applied",
                );
            };
            if let Some(entry) = authority.committed_entry()
                && let Ok((applied_index, _)) = service.store.read_raft_applied_cursor_committed()
                && entry.log_index <= applied_index
            {
                return crate::http::Response::new(
                    200,
                    serde_json::json!({
                        "ok": true,
                        "already_applied": true,
                        "log_index": entry.log_index,
                    }),
                );
            }
            let response = service.apply_replicated(authority, &record.intent, record.observed_ms);
            if (200..300).contains(&response.status) {
                service.notify_watch();
            }
            response
        })
    }

    /// The consistent SQLite + companion-store snapshot producer and atomic
    /// follower installer registered with the cluster voter.
    pub(crate) fn replica_snapshotter(self: &std::sync::Arc<Self>) -> ReplicaSnapshotter {
        let create_svc = std::sync::Arc::downgrade(self);
        let install_svc = std::sync::Arc::downgrade(self);
        let read_cursor_svc = std::sync::Arc::downgrade(self);
        let begin_cursor_svc = std::sync::Arc::downgrade(self);
        let write_cursor_svc = std::sync::Arc::downgrade(self);
        let reset_cursor_svc = std::sync::Arc::downgrade(self);
        let existing_state_svc = std::sync::Arc::downgrade(self);
        ReplicaSnapshotter::new(
            move || {
                let service = create_svc.upgrade().ok_or_else(|| {
                    RaftClusterError::Io(
                        "fleet service stopped before snapshot creation".to_owned(),
                    )
                })?;
                let sqlite_bytes = service
                    .store
                    .snapshot_sqlite_bytes(MAX_SNAPSHOT_IMAGE_BYTES)
                    .map_err(RaftClusterError::Io)?;
                let merge_train_bytes = Some(
                    service
                        .merge_train
                        .snapshot_sqlite_bytes(MAX_MERGE_TRAIN_SNAPSHOT_BYTES)
                        .map_err(RaftClusterError::Io)?,
                );
                let mut controls_state = service.controls.snapshot();
                controls_state.live_policy = Some(service.live_policy_snapshot());
                let controls_bytes = Some(serde_json::to_vec(&controls_state).map_err(|err| {
                    RaftClusterError::Io(format!("encode controls snapshot: {err}"))
                })?);
                let projects_overlay_bytes = Some(
                    service
                        .projects
                        .snapshot_overlay_bytes()
                        .map_err(RaftClusterError::Io)?,
                );
                let hc_connections_bytes = Some(
                    service
                        .hc_connections
                        .snapshot_bytes()
                        .map_err(RaftClusterError::Io)?,
                );
                Ok(SnapshotPayloads {
                    sqlite_bytes,
                    merge_train_bytes,
                    controls_bytes,
                    projects_overlay_bytes,
                    hc_connections_bytes,
                })
            },
            move |image| {
                let service = install_svc.upgrade().ok_or_else(|| {
                    RaftClusterError::Io("fleet service stopped before snapshot install".to_owned())
                })?;
                service
                    .store
                    .install_sqlite_snapshot(&image.sqlite_bytes, MAX_SNAPSHOT_IMAGE_BYTES)
                    .map_err(RaftClusterError::Io)?;
                if let Some(bytes) = &image.merge_train_bytes {
                    service
                        .merge_train
                        .install_sqlite_snapshot(bytes, MAX_MERGE_TRAIN_SNAPSHOT_BYTES)
                        .map_err(RaftClusterError::Io)?;
                }
                if let Some(bytes) = &image.controls_bytes {
                    service
                        .controls
                        .restore_snapshot_bytes(bytes)
                        .map_err(RaftClusterError::Io)?;
                    if let Some(policy) = service.controls.snapshot().live_policy {
                        service.replace_live_policy(policy);
                    }
                }
                if let Some(bytes) = &image.projects_overlay_bytes {
                    service
                        .projects
                        .restore_overlay_bytes(bytes)
                        .map_err(RaftClusterError::Io)?;
                }
                if let Some(bytes) = &image.hc_connections_bytes {
                    service
                        .hc_connections
                        .restore_snapshot_bytes(bytes)
                        .map_err(RaftClusterError::Io)?;
                }
                service.notify_watch();
                Ok(())
            },
        )
        .with_durability_hooks(
            move || {
                let service = read_cursor_svc.upgrade().ok_or_else(|| {
                    RaftClusterError::Io("fleet service stopped before reading cursor".to_owned())
                })?;
                service
                    .store
                    .read_raft_applied_cursor()
                    .map_err(RaftClusterError::Io)
            },
            move |pending_index, pending_fencing_token| {
                let service = begin_cursor_svc.upgrade().ok_or_else(|| {
                    RaftClusterError::Io(
                        "fleet service stopped before recording apply intent".to_owned(),
                    )
                })?;
                service
                    .store
                    .begin_raft_apply_cursor(pending_index, pending_fencing_token)
                    .map_err(RaftClusterError::Io)
            },
            move |applied_index, applied_fencing_token| {
                let service = write_cursor_svc.upgrade().ok_or_else(|| {
                    RaftClusterError::Io("fleet service stopped before writing cursor".to_owned())
                })?;
                service
                    .store
                    .write_raft_applied_cursor(applied_index, applied_fencing_token)
                    .map_err(RaftClusterError::Io)
            },
            move || {
                let service = reset_cursor_svc.upgrade().ok_or_else(|| {
                    RaftClusterError::Io("fleet service stopped before resetting cursor".to_owned())
                })?;
                service
                    .store
                    .reset_raft_applied_cursor()
                    .map_err(RaftClusterError::Io)
            },
            move || {
                let service = existing_state_svc.upgrade().ok_or_else(|| {
                    RaftClusterError::Io("fleet service stopped before state inspection".to_owned())
                })?;
                service
                    .store
                    .has_existing_state()
                    .map_err(RaftClusterError::Io)
            },
        )
    }

    fn apply_internal_dispatch(
        &self,
        action: &str,
        body: &[u8],
        machine: &str,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let effective_now_ms = parse_internal_dispatch_now_ms(body).unwrap_or(now_ms);
        let mut store = self
            .store
            .open_coordinator()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        match action {
            "recover-expired" => {
                let recovery = store
                    .recover(effective_now_ms)
                    .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
                Ok(crate::http::Response::new(
                    200,
                    serde_json::json!({ "expired": recovery.expired }),
                ))
            }
            "sweep-claims" => {
                let (outcome, _) = store
                    .fleet_claim(
                        kiln_fleet_core::ClaimCommand::Sweep,
                        effective_now_ms,
                        machine,
                        &[],
                    )
                    .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
                let swept = match outcome {
                    kiln_fleet_core::ClaimOutcome::Swept(ids) => ids,
                    _ => Vec::new(),
                };
                Ok(crate::http::Response::new(
                    200,
                    serde_json::json!({ "swept": swept }),
                ))
            }
            _ => Err(no_route()),
        }
    }

    /// Apply one authorized command to the local store. Every non-deterministic
    /// external input (live foreign claims, `.cairn/claim-units.ncl`, Cairn
    /// checkout details/archival, disk config, and operator config) was already
    /// resolved once on the leader before commit.
    fn apply_replicated(
        &self,
        _authority: CommitAuthority,
        intent: &CommitIntent,
        now_ms: u64,
    ) -> crate::http::Response {
        let principal = &intent.principal;
        let machine = principal.machine.as_str();
        let body = intent.body.as_slice();
        let is_admin_token = principal.token_id.is_some() && principal.is_admin();
        let _auth_guard = crate::gateway::core::auth::ReplicatedApplyAuthGuard::enter(
            intent.is_operator,
            is_admin_token,
        );
        if intent.method == "INTERNAL" {
            let outcome = match intent.path.as_str() {
                "/_cluster/dispatch/op" => self.apply_internal_dispatch_op(body, now_ms),
                _ => match intent.path.strip_prefix("/_cluster/dispatch/") {
                    Some(action) => self.apply_internal_dispatch(action, body, machine, now_ms),
                    None => Err(no_route()),
                },
            };
            return outcome.unwrap_or_else(crate::gateway::core::ReplyErr::into_response);
        }
        let rest = intent.path.strip_prefix("/v1/").unwrap_or_default();
        let segments: Vec<&str> = rest.trim_end_matches('/').split('/').collect();
        let outcome = match (intent.method.as_str(), segments.as_slice()) {
            ("POST", ["claims"]) => self.apply_resolved_acquire(body, now_ms),
            ("POST", ["claims", "renew-session"]) => {
                self.apply_resolved_renew_session(machine, body, now_ms)
            }
            ("POST", ["claims", "release-session"]) => {
                self.apply_resolved_release_session(machine, body, now_ms)
            }
            ("POST", ["claims", "liveness"]) => self.apply_resolved_liveness(machine, body, now_ms),
            ("POST", ["claims", id, action]) => match *action {
                "renew" => self.apply_resolved_renew(machine, id, body, now_ms),
                "release" => self.apply_resolved_release(machine, id, body, now_ms),
                "widen" => self.apply_resolved_widen(machine, id, body, now_ms),
                "narrow" => self.apply_resolved_narrow(machine, id, body, now_ms),
                "touched" => self.apply_resolved_touched(machine, id, body, now_ms),
                _ => Err(no_route()),
            },
            ("POST", ["work", "admit"]) => self.admit_work(principal, body, now_ms),
            ("POST", ["work", id, action]) => match *action {
                "priority" => self.reprioritize_work(principal, id, body, now_ms),
                "reset-budget" => self.reset_work_budget(principal, id, body, now_ms),
                "promote-fleet" => self.promote_work_fleet(principal, id, body, now_ms),
                "cancel" => self.cancel_work(principal, id, body, now_ms),
                _ => Err(no_route()),
            },
            ("POST", ["cairn", action]) => match *action {
                "promote" => self.apply_resolved_cairn_promote(body),
                "archive" => self.apply_resolved_cairn_archive(body, now_ms),
                _ => Err(no_route()),
            },
            ("POST", ["projects", action]) => match *action {
                "enroll" => self.apply_resolved_project_enroll(body, now_ms),
                "remove" => self.remove_project(principal, body, now_ms),
                "sync-cairns" => self.apply_resolved_projects_sync_cairns(body, now_ms),
                _ => Err(no_route()),
            },
            ("POST", ["disruption-budgets"]) => self.set_disruption_budgets(machine, body, now_ms),
            ("POST", ["presence"]) => self.presence_heartbeat(principal, body, now_ms),
            ("POST", ["swarms"]) => self.create_swarm(machine, body, now_ms),
            ("POST", ["swarms", id, action]) => match *action {
                "members" => self.swarm_member(machine, id, body, now_ms),
                "board" => self.post_swarm_board(machine, id, body, now_ms),
                "verdicts" => self.swarm_verdict(machine, id, body, now_ms),
                "watchdog" => self.swarm_watchdog(machine, id, body, now_ms),
                "failover" => self.swarm_failover(machine, id, body, now_ms),
                _ => Err(no_route()),
            },
            ("POST", ["tokens"]) => self.apply_minted_token_record(machine, body),
            ("POST", ["tokens", id, "revoke"]) => self.revoke_token(machine, id, now_ms),
            ("POST", ["machines", name, action]) => match *action {
                "spec" => self.set_machine_spec(machine, name, body, now_ms),
                "status" => self.report_machine_status(machine, name, body, now_ms),
                "pause" => self.pause_machine(machine, name, body, now_ms),
                "resume" => self.resume_machine(machine, name, body, now_ms),
                "taints" => self.set_machine_taints(machine, name, body, now_ms),
                "drain" => self.drain_machine(machine, name, body, now_ms),
                "forget" => self.forget_machine(machine, name, body, now_ms),
                _ => Err(no_route()),
            },
            ("POST", ["machines", name, "windows", pane, "control", action]) => match *action {
                "acquire" => self.pane_control_acquire(principal, name, pane, body, now_ms),
                "release" => self.pane_control_release(principal, name, pane, body, now_ms),
                _ => Err(no_route()),
            },
            ("POST", ["finalizers", id, action]) => match *action {
                "confirm" => self.confirm_finalizer(machine, id, body, now_ms),
                "force-clear" => self.force_clear_finalizer(machine, id, body, now_ms),
                _ => Err(no_route()),
            },
            ("POST", ["decisions", id, "answer"]) => self.answer(machine, id, body, now_ms),
            ("POST", ["approvals", id, "approve"]) => self.approve_pr(principal, id, body, now_ms),
            ("POST", ["remediate", "apply"]) => self.remediate_apply(principal, body, now_ms),
            ("POST", ["config", "reload"]) => self.apply_reload_config_authorized(machine, body),
            ("POST", ["dispatch", action]) => match *action {
                "pause" => self.dispatch_pause(machine, body, now_ms),
                "resume" => self.dispatch_resume(machine, body, now_ms),
                _ => Err(no_route()),
            },
            ("POST", ["attempts", id, action]) => match *action {
                "handoff" => self.handoff(machine, id, body, now_ms),
                "cancel" => self.cancel(machine, id, body, now_ms),
                _ => Err(no_route()),
            },
            ("POST", ["merge-train", action]) => match *action {
                "enqueue" => self.merge_train_enqueue(machine, body, now_ms),
                "dequeue" => self.merge_train_dequeue(machine, body, now_ms),
                "pause" => self.merge_train_pause(machine, body, now_ms),
                "resume" => self.merge_train_resume(machine, body, now_ms),
                "reorder" => self.merge_train_reorder(machine, body, now_ms),
                "flush" => self.merge_train_flush(principal, body, now_ms),
                "derivation" => self.merge_train_attach_derivation(machine, body, now_ms),
                "proof" => self.merge_train_record_proof(machine, body, now_ms),
                _ => Err(no_route()),
            },
            ("POST", ["hc", "connections", action]) => match *action {
                "register" => self.register_hc_connection_replicated(principal, body, now_ms),
                "remove" => self.remove_hc_connection_replicated(principal, body),
                _ => Err(no_route()),
            },
            _ => Err(no_route()),
        };
        outcome.unwrap_or_else(crate::gateway::core::ReplyErr::into_response)
    }
}

fn prepare_machine_status_commit(
    service: &crate::gateway::core::Service,
    machine: &str,
    name: &str,
    body: &[u8],
    now_ms: u64,
) -> Result<std::ops::ControlFlow<crate::http::Response, Vec<u8>>, crate::gateway::core::ReplyErr> {
    service.prepare_replicated_machine_status(machine, name, body, now_ms)
}

#[derive(serde::Deserialize)]
struct InternalDispatchClockBody {
    #[serde(default = "crate::runtime::default_none")]
    now_ms: Option<u64>,
}

fn parse_internal_dispatch_now_ms(body: &[u8]) -> Option<u64> {
    if body.is_empty() {
        return None;
    }
    serde_json::from_slice::<InternalDispatchClockBody>(body)
        .ok()
        .and_then(|parsed| parsed.now_ms)
}

#[cfg(test)]
mod tests {
    use super::parse_internal_dispatch_now_ms;

    #[test]
    fn parse_internal_dispatch_now_ms_handles_explicit_legacy_and_malformed_payloads() {
        assert_eq!(
            parse_internal_dispatch_now_ms(br#"{"now_ms":1700000012345}"#),
            Some(1_700_000_012_345)
        );
        assert_eq!(parse_internal_dispatch_now_ms(b"{}"), None);
        assert_eq!(parse_internal_dispatch_now_ms(b""), None);
        assert_eq!(parse_internal_dispatch_now_ms(br#"{"now_ms":null}"#), None);
        assert_eq!(parse_internal_dispatch_now_ms(b"not-json"), None);
    }
}
