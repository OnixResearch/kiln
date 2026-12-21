//! HTTP ingress for the CI trigger actor: `POST /v1/triggers/{webhook,force,parent-result}`.
//!
//! Every route requires the `TriggerBuild` capability (operator machines are
//! admins; tokens need a role that permits it and, for webhooks, an
//! `allowed_repos` pattern covering the delivery's repository). Handlers only
//! translate the wire document into a typed delivery and wait for the trigger
//! actor's durable decision; admission of the resulting work item happens
//! inside the actor (see `leases::backlog::ci_start`).

use kiln_ci_core::ci_scheduler::{ForceParamValue, SchedulerId};
use kiln_ci_core::monorepo::{ChangedFallback, ChangedFiles};
use kiln_ci_core::types::{CandidateId, EvaluationId, ExternalRef};

use crate::orchestrate::triggers::{
    BlockReason, ForceRequest, ParentOutcome, ParentStatus, RefChange, StartDecision, TriggerError,
};

type Params = std::collections::BTreeMap<String, ForceParamValue>;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct WebhookBody {
    /// Provider delivery id; a repeat converges onto the same logical start.
    delivery_id: String,
    repository: String,
    #[serde(rename = "ref")]
    ref_name: String,
    revision: String,
    #[serde(default)]
    author: String,
    /// Exact changed paths or a typed fallback; defaults to
    /// `{"fallback":"unsupported_provider"}` (path filters then fail open).
    #[serde(default)]
    changed: Option<ChangedFiles>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ForceBody {
    scheduler: String,
    candidate_id: String,
    /// Caller-chosen idempotency nonce.
    request_nonce: String,
    #[serde(default)]
    params: Params,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ParentBody {
    /// The `Dependent` scheduler to fire.
    scheduler: String,
    upstream_scheduler: String,
    evaluation_id: String,
    candidate_id: String,
    status: ParentStatus,
}

impl crate::gateway::core::Service {
    /// Dispatch `POST /v1/triggers/{webhook,force,parent-result}`.
    ///
    /// These are CI ingress endpoints, not operator RPCs: they are routed
    /// ahead of `dispatch_v1`, whose match arms are exactly the audited
    /// `FLEET_RPC_REGISTRY` surface (and its MCP tool parity). Auth is the same
    /// preflight every `/v1/*` request passes plus `TriggerBuild` below.
    /// Returns `None` for any path that is not a trigger ingress route.
    pub(super) fn dispatch_trigger_ingress(
        &self,
        method: &str,
        rest: &str,
        c: &super::DispatchCtx<'_>,
    ) -> Option<crate::http::Response> {
        let segments: Vec<&str> = rest.trim_end_matches('/').split('/').collect();
        let ["triggers", route @ ("webhook" | "force" | "parent-result")] = segments.as_slice()
        else {
            return None;
        };
        if method != "POST" {
            return Some(crate::http::Response::error(
                405,
                "fleet_method",
                "method not allowed on this route",
            ));
        }
        let _leader_fence = match self.require_leader_fence() {
            Ok(fence) => fence,
            Err(reply) => return Some(reply.into_response()),
        };
        let body = &c.request.body;
        let outcome = match *route {
            "webhook" => self.trigger_webhook(c.principal, body),
            "force" => self.trigger_force(c.principal, body),
            _ => self.trigger_parent_result(c.principal, body),
        };
        Some(outcome.unwrap_or_else(crate::gateway::core::ReplyErr::into_response))
    }

    fn authorize_trigger(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        repository: Option<&str>,
    ) -> Result<&crate::orchestrate::triggers::TriggerHandle, crate::gateway::core::ReplyErr> {
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::TriggerBuild,
            repository,
        )?;
        self.trigger_handle().ok_or_else(|| {
            crate::gateway::core::err_reply(
                503,
                "fleet_triggers_disabled",
                "CI triggers are not running: start `kiln-fleet run --unified` with a ci-triggers.json",
            )
        })
    }

    fn trigger_webhook(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
    ) -> crate::gateway::core::Handled {
        self.authorize_trigger(principal, None)?;
        let parsed: WebhookBody = crate::gateway::core::diag::parse_body(body)?;
        let handle = self.authorize_trigger(principal, Some(parsed.repository.as_str()))?;
        let repository = ExternalRef::new("git", "repository", &parsed.repository)
            .map_err(|diagnostic| rejected(&diagnostic))?;
        let changed = match parsed.changed {
            Some(ChangedFiles::Exact(paths)) => ChangedFiles::exact(paths),
            Some(fallback @ ChangedFiles::Fallback(_)) => fallback,
            None => ChangedFiles::Fallback(ChangedFallback::UnsupportedProvider),
        };
        let change = RefChange::new(
            repository,
            &parsed.ref_name,
            &parsed.revision,
            &parsed.author,
            changed,
        )
        .map_err(trigger_error)?;
        let decisions = handle
            .deliver_webhook_blocking(parsed.delivery_id.clone(), change)
            .map_err(trigger_error)?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "delivery_id": parsed.delivery_id,
                "decisions": decisions
                    .iter()
                    .map(|(scheduler, decision)| serde_json::json!({
                        "scheduler": scheduler,
                        "decision": decision_json(decision),
                    }))
                    .collect::<Vec<_>>(),
            }),
        ))
    }

    fn resolve_scheduler_repository(&self, scheduler: &str) -> Option<String> {
        let config_path = self
            .config
            .implementer
            .database
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map_or_else(
                || std::path::PathBuf::from(crate::orchestrate::triggers::CONFIG_FILE_NAME),
                |parent| parent.join(crate::orchestrate::triggers::CONFIG_FILE_NAME),
            );
        let config = crate::orchestrate::triggers::TriggerRuntimeConfig::load(&config_path)
            .ok()
            .flatten()?;
        config
            .work_targets
            .iter()
            .find(|target| target.scheduler == scheduler)
            .map(|target| target.repository.clone())
    }

    fn authorize_scheduler_trigger(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        scheduler: &str,
    ) -> Result<&crate::orchestrate::triggers::TriggerHandle, crate::gateway::core::ReplyErr> {
        let resolved_repo = self.resolve_scheduler_repository(scheduler);
        if resolved_repo.is_none() && !principal.is_admin() {
            return Err(crate::gateway::core::err_reply(
                403,
                if principal.token_id.is_some() {
                    "fleet_token_repo_denied"
                } else {
                    "fleet_operator"
                },
                format!(
                    "cannot resolve target repository for scheduler `{scheduler}` to verify non-admin trigger authorization"
                ),
            ));
        }
        self.authorize_trigger(principal, resolved_repo.as_deref())
    }

    fn trigger_force(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
    ) -> crate::gateway::core::Handled {
        self.authorize_trigger(principal, None)?;
        let parsed: ForceBody = crate::gateway::core::diag::parse_body(body)?;
        let handle = self.authorize_scheduler_trigger(principal, &parsed.scheduler)?;
        let candidate_id =
            CandidateId::new(parsed.candidate_id).map_err(|diagnostic| rejected(&diagnostic))?;
        let admission = handle
            .submit_force_blocking(
                parsed.scheduler.clone(),
                ForceRequest {
                    // The authenticated principal, never a caller-chosen name.
                    actor: principal.display_name(),
                    candidate_id,
                    request_nonce: parsed.request_nonce,
                    params: parsed.params,
                },
            )
            .map_err(trigger_error)?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "scheduler": parsed.scheduler,
                "decision": decision_json(&admission.decision),
                "params": admission.params,
            }),
        ))
    }

    fn trigger_parent_result(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
    ) -> crate::gateway::core::Handled {
        self.authorize_trigger(principal, None)?;
        let parsed: ParentBody = crate::gateway::core::diag::parse_body(body)?;
        let handle = self.authorize_scheduler_trigger(principal, &parsed.scheduler)?;
        let parent = ParentOutcome {
            upstream_scheduler: SchedulerId::new(parsed.upstream_scheduler)
                .map_err(|diagnostic| rejected(&diagnostic))?,
            evaluation_id: EvaluationId::new(parsed.evaluation_id)
                .map_err(|diagnostic| rejected(&diagnostic))?,
            candidate_id: CandidateId::new(parsed.candidate_id)
                .map_err(|diagnostic| rejected(&diagnostic))?,
            status: parsed.status,
        };
        let decision = handle
            .on_parent_result_blocking(parsed.scheduler.clone(), parent)
            .map_err(trigger_error)?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "scheduler": parsed.scheduler,
                "decision": decision_json(&decision),
            }),
        ))
    }
}

fn decision_json(decision: &StartDecision) -> serde_json::Value {
    match decision {
        StartDecision::Admitted(start) => serde_json::json!({
            "outcome": "admitted",
            "logical_start_id": start.logical_start_id.as_str(),
        }),
        StartDecision::Deduplicated {
            logical_start_id,
            observed_origins,
        } => serde_json::json!({
            "outcome": "deduplicated",
            "logical_start_id": logical_start_id.as_str(),
            "observed_origins": observed_origins,
        }),
        StartDecision::Filtered(exclusion) => serde_json::json!({
            "outcome": "filtered",
            "by": format!("{exclusion:?}"),
        }),
        StartDecision::NoChange => serde_json::json!({ "outcome": "no_change" }),
        StartDecision::Blocked(reason) => serde_json::json!({
            "outcome": "blocked",
            "reason": match reason {
                BlockReason::ParentFailed => "parent_failed",
                BlockReason::ParentCancelled => "parent_cancelled",
            },
        }),
    }
}

fn rejected(diagnostic: &kiln_ci_core::types::Diagnostic) -> crate::gateway::core::ReplyErr {
    trigger_error(TriggerError::Rejected(diagnostic.clone()))
}

fn trigger_error(error: TriggerError) -> crate::gateway::core::ReplyErr {
    let (status, code) = match &error {
        TriggerError::Rejected(diagnostic) if diagnostic.code.ends_with("conflict") => {
            (409, "fleet_trigger_conflict")
        }
        TriggerError::Rejected(_) => (400, "fleet_trigger_rejected"),
        TriggerError::UnknownScheduler(_) => (404, "fleet_trigger_scheduler"),
        TriggerError::JournalFull | TriggerError::Stopped | TriggerError::WorkAdmission(_) => {
            (503, "fleet_trigger_unavailable")
        }
        TriggerError::Persist(_) | TriggerError::State(_) => (500, "fleet_trigger_state"),
    };
    crate::gateway::core::err_reply(status, code, error.to_string())
}
