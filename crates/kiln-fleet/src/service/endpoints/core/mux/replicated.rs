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

fn no_route() -> crate::gateway::core::ReplyErr {
    crate::gateway::core::err_reply(404, "fleet_route", "no such route")
}

impl crate::gateway::core::Service {
    /// Enforce that this node is the ready fenced cluster leader before
    /// executing a non-replicated live external action (Herdr PTY, Slurm,
    /// placement, deploy remediation, CI trigger ingress). Single-node always
    /// succeeds.
    pub(super) fn require_leader_fence(&self) -> Result<(), crate::gateway::core::ReplyErr> {
        let Some(cluster) = self.cluster() else {
            return Ok(());
        };
        cluster
            .verify_leader()
            .map(|_proof| ())
            .map_err(|refusal| refusal_reply(&refusal))
    }

    fn stamped_intent(
        &self,
        method: &str,
        path: &str,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
    ) -> CommitIntent {
        let is_operator = self.config.is_operator(principal.machine.as_str());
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
    pub(super) fn admit_replicated(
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
    pub(super) fn admit_replicated_prepared(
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

    pub(super) fn d_claim_release_session(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| {
            self.release_session_claims(m, &c.request.body, c.now_ms)
        })
    }

    pub(super) fn d_claim_liveness(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| {
            self.report_claims_liveness(m, &c.request.body, c.now_ms)
        })
    }

    pub(super) fn d_claim_renew(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated_prepared(
            c,
            || self.prepare_replicated_renew(id, &c.request.body),
            || self.renew_claim(m, id, &c.request.body, c.now_ms),
        )
    }

    pub(super) fn d_claim_release(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| self.release(m, id, &c.request.body, c.now_ms))
    }

    pub(super) fn d_claim_widen(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated_prepared(
            c,
            || self.prepare_replicated_widen(id, &c.request.body, c.now_ms),
            || self.widen(m, id, &c.request.body, c.now_ms),
        )
    }

    pub(super) fn d_claim_narrow(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| self.narrow(m, id, &c.request.body, c.now_ms))
    }

    pub(super) fn d_claim_touched(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| self.touch_claim(m, id, &c.request.body, c.now_ms))
    }

    // --- Work (replicated) ---

    pub(super) fn d_work_admit(&self, c: &super::DispatchCtx<'_>) -> crate::gateway::core::Handled {
        self.admit_replicated(c, |_| {
            self.admit_work(c.principal, &c.request.body, c.now_ms)
        })
    }

    pub(super) fn d_work_priority(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.admit_replicated(c, |_| {
            self.reprioritize_work(c.principal, id, &c.request.body, c.now_ms)
        })
    }

    pub(super) fn d_work_reset_budget(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.admit_replicated(c, |_| {
            self.reset_work_budget(c.principal, id, &c.request.body, c.now_ms)
        })
    }

    pub(super) fn d_work_promote_fleet(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.admit_replicated(c, |_| {
            self.promote_work_fleet(c.principal, id, &c.request.body, c.now_ms)
        })
    }

    pub(super) fn d_work_cancel(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.admit_replicated(c, |_| {
            self.cancel_work(c.principal, id, &c.request.body, c.now_ms)
        })
    }

    // --- Cairn (SQLite-mutating routes replicated; checkout-only routes leader-fenced) ---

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

    pub(super) fn d_cairn_archive(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.admit_replicated_prepared(
            c,
            || self.prepare_replicated_cairn_archive(c.principal, &c.request.body, c.now_ms),
            || self.cairn_archive(c.principal, &c.request.body, c.now_ms),
        )
    }

    pub(super) fn d_cairn_create(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.require_leader_fence()?;
        self.cairn_create(c.principal, &c.request.body)
    }

    pub(super) fn d_cairn_artifact(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.require_leader_fence()?;
        self.cairn_artifact(c.principal, &c.request.body)
    }

    pub(super) fn d_cairn_depend(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.require_leader_fence()?;
        self.cairn_depend(c.principal, &c.request.body)
    }

    // --- Projects (replicated) ---

    pub(super) fn d_proj_enroll(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.admit_replicated_prepared(
            c,
            || self.prepare_replicated_project_enroll(c.principal, &c.request.body, c.now_ms),
            || self.enroll_project(c.principal, &c.request.body, c.now_ms),
        )
    }

    pub(super) fn d_proj_remove(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.admit_replicated(c, |_| {
            self.remove_project(c.principal, &c.request.body, c.now_ms)
        })
    }

    pub(super) fn d_proj_sync_cairns(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.admit_replicated_prepared(
            c,
            || self.prepare_replicated_projects_sync_cairns(c.principal, &c.request.body, c.now_ms),
            || self.projects_sync_cairns(c.principal, &c.request.body, c.now_ms),
        )
    }

    // --- Disruption budgets, presence, swarms, tokens (replicated) ---

    pub(super) fn d_disruption_budgets_set(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| {
            self.set_disruption_budgets(m, &c.request.body, c.now_ms)
        })
    }

    pub(super) fn d_presence_heartbeat(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.admit_replicated(c, |_| {
            self.presence_heartbeat(c.principal, &c.request.body, c.now_ms)
        })
    }

    pub(super) fn d_swarm_create(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| self.create_swarm(m, &c.request.body, c.now_ms))
    }

    pub(super) fn d_swarm_member(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| self.swarm_member(m, id, &c.request.body, c.now_ms))
    }

    pub(super) fn d_swarm_board(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| {
            self.post_swarm_board(m, id, &c.request.body, c.now_ms)
        })
    }

    pub(super) fn d_swarm_verdict(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| self.swarm_verdict(m, id, &c.request.body, c.now_ms))
    }

    pub(super) fn d_swarm_watchdog(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| self.swarm_watchdog(m, id, &c.request.body, c.now_ms))
    }

    pub(super) fn d_swarm_failover(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| self.swarm_failover(m, id, &c.request.body, c.now_ms))
    }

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

    pub(super) fn d_machine_spec(
        &self,
        name: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| {
            self.set_machine_spec(m, name, &c.request.body, c.now_ms)
        })
    }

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

    pub(super) fn d_machine_pause(
        &self,
        name: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| {
            self.pause_machine(m, name, &c.request.body, c.now_ms)
        })
    }

    pub(super) fn d_machine_resume(
        &self,
        name: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| {
            self.resume_machine(m, name, &c.request.body, c.now_ms)
        })
    }

    pub(super) fn d_machine_taints(
        &self,
        name: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| {
            self.set_machine_taints(m, name, &c.request.body, c.now_ms)
        })
    }

    pub(super) fn d_machine_drain(
        &self,
        name: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| {
            self.drain_machine(m, name, &c.request.body, c.now_ms)
        })
    }

    pub(super) fn d_machine_forget(
        &self,
        name: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| {
            self.forget_machine(m, name, &c.request.body, c.now_ms)
        })
    }

    // --- Finalizers, decisions, approvals, dispatch, attempts, merge-train, hc, pane-control (replicated) ---

    pub(super) fn d_finalizer_confirm(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| {
            self.confirm_finalizer(m, id, &c.request.body, c.now_ms)
        })
    }

    pub(super) fn d_finalizer_force_clear(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| {
            self.force_clear_finalizer(m, id, &c.request.body, c.now_ms)
        })
    }

    pub(super) fn d_decision_answer(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| self.answer(m, id, &c.request.body, c.now_ms))
    }

    pub(super) fn d_approval_approve(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| self.approve_pr(m, id, &c.request.body, c.now_ms))
    }

    pub(super) fn d_dispatch_pause(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| self.dispatch_pause(m, &c.request.body, c.now_ms))
    }

    pub(super) fn d_dispatch_resume(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| self.dispatch_resume(m, &c.request.body, c.now_ms))
    }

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

    pub(super) fn d_merge_train_enqueue(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| {
            self.merge_train_enqueue(m, &c.request.body, c.now_ms)
        })
    }

    pub(super) fn d_merge_train_dequeue(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| {
            self.merge_train_dequeue(m, &c.request.body, c.now_ms)
        })
    }

    pub(super) fn d_merge_train_pause(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| self.merge_train_pause(m, &c.request.body, c.now_ms))
    }

    pub(super) fn d_merge_train_resume(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| self.merge_train_resume(m, &c.request.body, c.now_ms))
    }

    pub(super) fn d_merge_train_reorder(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| {
            self.merge_train_reorder(m, &c.request.body, c.now_ms)
        })
    }

    pub(super) fn d_merge_train_flush(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.admit_replicated(c, |_| {
            self.merge_train_flush(c.principal, &c.request.body, c.now_ms)
        })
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

    pub(super) fn d_remediate_apply(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| self.remediate_apply(m, &c.request.body, c.now_ms))
    }

    pub(super) fn d_pane_control_acquire(
        &self,
        name: &str,
        pane: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.admit_replicated(c, |_| {
            self.pane_control_acquire(c.principal, name, pane, &c.request.body, c.now_ms)
        })
    }

    pub(super) fn d_pane_control_release(
        &self,
        name: &str,
        pane: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.admit_replicated(c, |_| {
            self.pane_control_release(c.principal, name, pane, &c.request.body, c.now_ms)
        })
    }

    // --- Leader-fenced live external action wrappers ---

    pub(super) fn d_attempt_prompt(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.require_leader_fence()?;
        self.attempt_prompt(c.principal.machine.as_str(), id, &c.request.body, c.now_ms)
    }

    pub(super) fn d_attempt_interrupt(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.require_leader_fence()?;
        self.attempt_interrupt(c.principal.machine.as_str(), id, &c.request.body, c.now_ms)
    }

    pub(super) fn d_win_capture(
        &self,
        name: &str,
        pane: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.require_leader_fence()?;
        self.capture_herdr_window(c.principal, name, pane, c.request)
    }

    pub(super) fn d_win_send(
        &self,
        name: &str,
        pane: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.require_leader_fence()?;
        self.send_herdr_window(c.principal, name, pane, c.request, c.now_ms)
    }

    pub(super) fn d_win_keys(
        &self,
        name: &str,
        pane: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.require_leader_fence()?;
        self.keys_herdr_window(c.principal, name, pane, c.request, c.now_ms)
    }

    pub(super) fn d_win_interrupt(
        &self,
        name: &str,
        pane: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.require_leader_fence()?;
        self.interrupt_herdr_window(c.principal, name, pane, c.request, c.now_ms)
    }

    pub(super) fn d_place_split(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.require_leader_fence()?;
        self.placement_submit(c.principal.machine.as_str(), c.request, c.now_ms)
    }

    pub(super) fn d_place_move(&self, c: &super::DispatchCtx<'_>) -> crate::gateway::core::Handled {
        self.require_leader_fence()?;
        self.move_submit(c.principal.machine.as_str(), c.request, c.now_ms)
    }

    pub(super) fn d_place_guest_move(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.require_leader_fence()?;
        self.guest_move_submit(c.principal.machine.as_str(), c.request, c.now_ms)
    }

    pub(super) fn d_scale_apply(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.require_leader_fence()?;
        self.compute_scale_apply(c.principal.machine.as_str(), &c.request.body, c.now_ms)
    }

    pub(super) fn d_slurm_submit(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.require_leader_fence()?;
        self.slurm_submit(c.principal, &c.request.body, c.now_ms)
    }

    pub(super) fn d_slurm_job_cancel(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.require_leader_fence()?;
        self.slurm_job_cancel(c.principal, id, &c.request.body, c.now_ms)
    }

    pub(super) fn d_slurm_cairn_dag_launch(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.require_leader_fence()?;
        self.slurm_cairn_dag_launch(c.principal, &c.request.body, c.now_ms)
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
                && let Ok((applied_index, _)) = service.store.read_raft_applied_cursor()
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
                let secrets_bytes = Some(
                    service
                        .secrets
                        .snapshot_bytes()
                        .map_err(RaftClusterError::Io)?,
                );
                Ok(SnapshotPayloads {
                    sqlite_bytes,
                    merge_train_bytes,
                    controls_bytes,
                    projects_overlay_bytes,
                    hc_connections_bytes,
                    secrets_bytes,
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
                if let Some(bytes) = &image.secrets_bytes {
                    service
                        .secrets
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
        let _auth_guard =
            crate::gateway::core::auth::ReplicatedApplyAuthGuard::enter(intent.is_operator);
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
                self.release_session_claims(machine, body, now_ms)
            }
            ("POST", ["claims", "liveness"]) => self.report_claims_liveness(machine, body, now_ms),
            ("POST", ["claims", id, action]) => match *action {
                "renew" => self.apply_resolved_renew(machine, id, body, now_ms),
                "release" => self.release(machine, id, body, now_ms),
                "widen" => self.apply_resolved_widen(machine, id, body, now_ms),
                "narrow" => self.narrow(machine, id, body, now_ms),
                "touched" => self.touch_claim(machine, id, body, now_ms),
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
            ("POST", ["approvals", id, "approve"]) => self.approve_pr(machine, id, body, now_ms),
            ("POST", ["remediate", "apply"]) => self.remediate_apply(machine, body, now_ms),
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
                _ => Err(no_route()),
            },
            ("POST", ["hc", "connections", action]) => match *action {
                "register" => self.register_hc_connection_replicated(principal, body, now_ms),
                "remove" => self.remove_hc_connection_replicated(principal, body),
                _ => Err(no_route()),
            },
            ("POST", ["secrets", action]) => match *action {
                "put" => self.apply_replicated_secret_put(body, now_ms),
                "revoke-machine" => {
                    self.apply_replicated_secret_revoke_machine(machine, body, now_ms)
                }
                "restore-machine" => {
                    self.apply_replicated_secret_restore_machine(machine, body, now_ms)
                }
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
