//! Replicated claim/work commands: the only routes that mutate the fleet's
//! claim, work, project, and Cairn-promotion authority.
//!
//! [`Service::apply_replicated`](crate::gateway::core::Service) is the
//! replicated state machine. It takes a sealed [`CommitAuthority`] by value,
//! which only [`authorize_commit`] (single-node plane) or the cluster's replica
//! apply path (a quorum-committed, fence-checked log entry) mints. A follower,
//! a deposed leader, or a leader holding a stale fence therefore cannot reach a
//! claim/work handler through the API, while every replica executes every
//! committed command, in log order, against its own store.

use crate::orchestrate::plane::cluster::ReplicaApplier;
use crate::orchestrate::plane::cluster::fence::{
    AuthorizedCommit, CommitAuthority, CommitIntent, CommitRefusal, authorize_commit,
};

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
    /// Admit one replicated command under leader fencing. Single-node, apply
    /// it via the route-specific closure under the minted [`CommitAuthority`];
    /// clustered, answer with the response the leader's own state machine
    /// produced when the command applied in log order.
    fn admit_replicated(
        &self,
        c: &super::DispatchCtx<'_>,
        single_node: impl FnOnce(CommitAuthority) -> crate::gateway::core::Handled,
    ) -> crate::gateway::core::Handled {
        let intent = CommitIntent::new(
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
                    object.insert("cluster_commit".to_owned(), serde_json::json!(commit.receipt));
                }
                Ok(response)
            }
        }
    }

    pub(super) fn d_claim_acquire(&self, c: &super::DispatchCtx<'_>) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        let b = &c.request.body;
        let t = c.now_ms;
        self.admit_replicated(c, |authority| {
            self.acquire(m, b, t, authority.committed_entry().is_none())
        })
    }

    pub(super) fn d_claim_renew_session(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| self.renew_session_claims(m, &c.request.body, c.now_ms))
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

    pub(super) fn d_claim_renew(
        &self,
        id: &str,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| self.renew_claim(m, id, &c.request.body, c.now_ms))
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
        self.admit_replicated(c, |_| self.widen(m, id, &c.request.body, c.now_ms))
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

    pub(super) fn d_work_admit(&self, c: &super::DispatchCtx<'_>) -> crate::gateway::core::Handled {
        self.admit_replicated(c, |_| self.admit_work(c.principal, &c.request.body, c.now_ms))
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

    pub(super) fn d_cairn_promote(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.admit_replicated(c, |_| self.cairn_promote(c.principal, &c.request.body, c.now_ms))
    }

    pub(super) fn d_cairn_archive(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.admit_replicated(c, |_| self.cairn_archive(c.principal, &c.request.body, c.now_ms))
    }

    pub(super) fn d_proj_enroll(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.admit_replicated(c, |_| {
            self.enroll_project(c.principal, &c.request.body, c.now_ms)
        })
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
        self.admit_replicated(c, |_| {
            self.projects_sync_cairns(c.principal, &c.request.body, c.now_ms)
        })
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
            let response = service.apply_replicated(authority, &record.intent, record.observed_ms);
            if (200..300).contains(&response.status) {
                service.notify_watch();
            }
            response
        })
    }

    /// Apply one authorized command to the local store. Clustered commands
    /// never wait on claim conflicts: a replica must apply each entry
    /// immediately and identically.
    fn apply_replicated(
        &self,
        authority: CommitAuthority,
        intent: &CommitIntent,
        now_ms: u64,
    ) -> crate::http::Response {
        let principal = &intent.principal;
        let machine = principal.machine.as_str();
        let body = intent.body.as_slice();
        let allow_wait = authority.committed_entry().is_none();
        let rest = intent.path.strip_prefix("/v1/").unwrap_or_default();
        let segments: Vec<&str> = rest.trim_end_matches('/').split('/').collect();
        let outcome = match (intent.method.as_str(), segments.as_slice()) {
            ("POST", ["claims"]) => self.acquire(machine, body, now_ms, allow_wait),
            ("POST", ["claims", "renew-session"]) => {
                self.renew_session_claims(machine, body, now_ms)
            }
            ("POST", ["claims", "release-session"]) => {
                self.release_session_claims(machine, body, now_ms)
            }
            ("POST", ["claims", id, action]) => match *action {
                "renew" => self.renew_claim(machine, id, body, now_ms),
                "release" => self.release(machine, id, body, now_ms),
                "widen" => self.widen(machine, id, body, now_ms),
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
            ("POST", ["cairn", "promote"]) => self.cairn_promote(principal, body, now_ms),
            ("POST", ["cairn", "archive"]) => self.cairn_archive(principal, body, now_ms),
            ("POST", ["projects", "enroll"]) => self.enroll_project(principal, body, now_ms),
            ("POST", ["projects", "remove"]) => self.remove_project(principal, body, now_ms),
            ("POST", ["projects", "sync-cairns"]) => {
                self.projects_sync_cairns(principal, body, now_ms)
            }
            _ => Err(no_route()),
        };
        outcome.unwrap_or_else(crate::gateway::core::ReplyErr::into_response)
    }
}
