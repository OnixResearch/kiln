//! Replicated claim/work commits: the only routes that mutate the fleet's
//! claim and work authority.
//!
//! [`Service::apply_replicated`](crate::gateway::core::Service) takes a sealed
//! [`CommitAuthority`] by value, and only
//! [`authorize_commit`] mints one: in cluster mode after the Raft leader's
//! fence was verified and the fenced commit record committed through a quorum,
//! otherwise for the single-node plane. A follower, a deposed leader, or a
//! leader holding a stale fence therefore cannot reach a claim/work handler.

use crate::orchestrate::plane::cluster::fence::{
    CommitAuthority, CommitIntent, CommitRefusal, authorize_commit,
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
    /// Authorize one replicated commit under leader fencing, then apply it.
    pub(super) fn d_replicated(
        &self,
        segments: &[&str],
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let intent = CommitIntent::new(
            &c.request.method,
            &c.request.path,
            &c.principal.machine,
            &c.request.body,
        );
        let authority = authorize_commit(self.cluster(), intent, c.now_ms).map_err(|refusal| {
            crate::log::info(
                "cluster.commit_refused",
                serde_json::json!({ "path": c.request.path, "refusal": refusal }),
            );
            refusal_reply(&refusal)
        })?;
        self.apply_replicated(authority, segments, c)
    }

    /// Apply one authorized claim/work commit to the local store; a clustered
    /// commit answers with its quorum receipt under `cluster_commit`.
    fn apply_replicated(
        &self,
        authority: CommitAuthority,
        segments: &[&str],
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        let machine = c.principal.machine.as_str();
        let body = &c.request.body;
        let now_ms = c.now_ms;
        let mut response = match segments {
            ["claims"] => self.acquire(machine, body, now_ms),
            ["claims", "renew-session"] => self.renew_session_claims(machine, body, now_ms),
            ["claims", "release-session"] => self.release_session_claims(machine, body, now_ms),
            ["claims", id, action] => match *action {
                "renew" => self.renew(machine, id, body, now_ms),
                "release" => self.release(machine, id, body, now_ms),
                "widen" => self.widen(machine, id, body, now_ms),
                "narrow" => self.narrow(machine, id, body, now_ms),
                "touched" => self.touch_claim(machine, id, body, now_ms),
                _ => Err(no_route()),
            },
            ["work", "admit"] => self.admit_work(c.principal, body, now_ms),
            ["work", id, action] => match *action {
                "priority" => self.reprioritize_work(c.principal, id, body, now_ms),
                "reset-budget" => self.reset_work_budget(c.principal, id, body, now_ms),
                "promote-fleet" => self.promote_work_fleet(c.principal, id, body, now_ms),
                "cancel" => self.cancel_work(c.principal, id, body, now_ms),
                _ => Err(no_route()),
            },
            _ => Err(no_route()),
        }?;
        if let (Some(receipt), Some(object)) = (authority.receipt(), response.body.as_object_mut())
        {
            object.insert("cluster_commit".to_owned(), serde_json::json!(receipt));
        }
        Ok(response)
    }
}
