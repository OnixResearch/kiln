//! Typed internal Raft commands for leader-initiated dispatcher mutations.
//!
//! Every SQLite write executed by the fleet dispatcher on a replicated table
//! routes through [`Service::replicate_dispatch_op`] when cluster mode is
//! active, committing an [`InternalDispatchOp`] at `INTERNAL /_cluster/dispatch/op`
//! so every voter applies the identical deterministic mutation in log order.

use crate::gateway::leases::hold::grant::WireForeignClaim;

/// Serde mirror of dispatcher [`kiln_fleet_core::ClaimCommand`] variants.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum WireDispatchClaimCommand {
    Acquire {
        scope: String,
        holder: kiln_fleet_core::FleetAgent,
        purpose: String,
        lease_ms: u64,
        attempt: Option<kiln_types::ContentId>,
    },
    Renew {
        identity: kiln_types::ContentId,
        fence: u64,
        lease_ms: u64,
    },
    Release {
        identity: kiln_types::ContentId,
        fence: u64,
        note: String,
    },
    MirrorObserved {
        identity: kiln_types::ContentId,
        release: bool,
        status: kiln_fleet_core::MirrorStatus,
    },
}

impl WireDispatchClaimCommand {
    fn into_core(self) -> Result<kiln_fleet_core::ClaimCommand, crate::gateway::core::ReplyErr> {
        match self {
            Self::Acquire {
                scope,
                holder,
                purpose,
                lease_ms,
                attempt,
            } => {
                let parsed = kiln_fleet_core::parse_scope_text(&scope)
                    .map_err(|err| crate::gateway::core::err_reply(400, &err.code, err.message))?;
                Ok(kiln_fleet_core::ClaimCommand::Acquire {
                    scope: parsed,
                    holder,
                    purpose,
                    lease_ms,
                    attempt,
                })
            }
            Self::Renew {
                identity,
                fence,
                lease_ms,
            } => Ok(kiln_fleet_core::ClaimCommand::Renew {
                identity,
                fence,
                lease_ms,
            }),
            Self::Release {
                identity,
                fence,
                note,
            } => Ok(kiln_fleet_core::ClaimCommand::Release {
                identity,
                fence,
                note,
            }),
            Self::MirrorObserved {
                identity,
                release,
                status,
            } => Ok(kiln_fleet_core::ClaimCommand::MirrorObserved {
                identity,
                release,
                status,
            }),
        }
    }
}

/// Serde mirror of [`kiln_fleet_core::Placement`].
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct WirePlacement {
    pub(crate) attempt: kiln_types::ContentId,
    pub(crate) fence: u64,
    pub(crate) work: kiln_types::ContentId,
    pub(crate) work_revision: u64,
    pub(crate) machine: String,
    pub(crate) kind: String,
}

impl From<kiln_fleet_core::Placement> for WirePlacement {
    fn from(value: kiln_fleet_core::Placement) -> Self {
        Self {
            attempt: value.attempt,
            fence: value.fence,
            work: value.work,
            work_revision: value.work_revision,
            machine: value.machine,
            kind: value.kind,
        }
    }
}

impl From<WirePlacement> for kiln_fleet_core::Placement {
    fn from(value: WirePlacement) -> Self {
        Self {
            attempt: value.attempt,
            fence: value.fence,
            work: value.work,
            work_revision: value.work_revision,
            machine: value.machine,
            kind: value.kind,
        }
    }
}

/// Deterministic internal dispatcher write replicated over Raft at
/// `INTERNAL /_cluster/dispatch/op`.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(crate) enum InternalDispatchOp {
    FleetClaim {
        command: WireDispatchClaimCommand,
        coordinator: String,
        foreign: Vec<WireForeignClaim>,
    },
    ClearPlacing {
        attempt: kiln_types::ContentId,
    },
    BindReservedSession {
        placement: WirePlacement,
        reservation_id: kiln_types::EffectId,
    },
    PrepareMove {
        request: kiln_fleet_core::placement::MoveRequest,
        expected: Option<kiln_types::ContentId>,
        source_machine: String,
        dest_workspace: kiln_types::ContentId,
    },
    AuthorizeLaunch {
        session_id: kiln_types::ContentId,
    },
    BeginExplicitLaunch {
        session: Box<kiln_fleet_core::FleetSession>,
    },
    Observe {
        session_id: kiln_types::ContentId,
        observation: kiln_fleet_core::Observation,
    },
    RaiseDecision {
        session_id: kiln_types::ContentId,
        question: String,
    },
    CancelAttempt {
        attempt: kiln_types::ContentId,
        fence: u64,
        reason: String,
    },
    StepFinalizer {
        attempt_key: String,
        command: kiln_fleet_core::finalizers::FinalizerCommand,
    },
    ReserveDispatchPlan {
        work: Box<kiln_impl_core::ImplementationWork>,
        attempt: kiln_types::ContentId,
        fence: u64,
        plan: Box<kiln_impl_core::ImplementationDispatchPlan>,
    },
    ClaimSpecificWork {
        work_identity: kiln_types::ContentId,
        lease_ms: u64,
    },
    AdmitCandidateHandoff {
        work: Box<kiln_impl_core::ImplementationWork>,
        attempt: kiln_types::ContentId,
        fence: u64,
        handoff: Box<kiln_impl_core::CandidateHandoff>,
    },
    RenewAttemptLease {
        attempt: kiln_types::ContentId,
        fence: u64,
        lease_ms: u64,
    },
}

impl crate::gateway::core::Service {
    /// Replicate one [`InternalDispatchOp`] through Raft when cluster mode is
    /// enabled. Returns `Ok(None)` in single-node mode so the caller executes
    /// locally, or `Ok(Some(value))` with the leader-applied JSON payload once
    /// quorum-committed.
    ///
    /// # Errors
    /// Returns a diagnostic if serialization, Raft consensus commit, or replica
    /// apply fails (with zero local fallback).
    pub(crate) fn replicate_dispatch_op<T: serde::de::DeserializeOwned>(
        &self,
        op: &InternalDispatchOp,
        now_ms: u64,
    ) -> Result<Option<T>, String> {
        if self.cluster().is_none() {
            return Ok(None);
        }
        let encoded =
            serde_json::to_vec(op).map_err(|err| format!("encode internal dispatch op: {err}"))?;
        let Some(response) =
            self.replicate_internal("INTERNAL", "/_cluster/dispatch/op", &encoded, now_ms)?
        else {
            return Ok(None);
        };
        if !(200..300).contains(&response.status) {
            let reason = response
                .body
                .get("error")
                .and_then(serde_json::Value::as_str)
                .map_or_else(|| response.body.to_string(), str::to_owned);
            return Err(reason);
        }
        let parsed = serde_json::from_value(response.body)
            .map_err(|err| format!("decode internal dispatch op response: {err}"))?;
        Ok(Some(parsed))
    }

    /// Deterministic state-machine apply for `INTERNAL /_cluster/dispatch/op`.
    pub(super) fn apply_internal_dispatch_op(
        &self,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let op: InternalDispatchOp = crate::gateway::core::diag::parse_body(body)?;
        let mut store = self
            .store
            .open_coordinator()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        match op {
            InternalDispatchOp::FleetClaim {
                command,
                coordinator,
                foreign,
            } => {
                let core_cmd = command.into_core()?;
                let mut core_foreign = Vec::with_capacity(foreign.len());
                for item in foreign {
                    core_foreign.push(item.into_core()?);
                }
                let (outcome, _) = store
                    .fleet_claim(core_cmd, now_ms, &coordinator, &core_foreign)
                    .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
                Ok(crate::http::Response::new(200, serde_json::json!(outcome)))
            }
            InternalDispatchOp::ClearPlacing { attempt } => {
                store
                    .fleet_clear_placing(&attempt)
                    .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
                Ok(crate::http::Response::new(200, serde_json::json!(true)))
            }
            InternalDispatchOp::BindReservedSession {
                placement,
                reservation_id,
            } => {
                let session = store
                    .fleet_bind_reserved_session(placement.into(), &reservation_id, now_ms)
                    .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
                Ok(crate::http::Response::new(200, serde_json::json!(session)))
            }
            InternalDispatchOp::PrepareMove {
                request,
                expected,
                source_machine,
                dest_workspace,
            } => {
                let _prepared = store
                    .fleet_prepare_move(&request, expected.as_ref(), now_ms, |_, _, _| {
                        Ok((source_machine.clone(), dest_workspace.clone()))
                    })
                    .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
                Ok(crate::http::Response::new(200, serde_json::json!(true)))
            }
            InternalDispatchOp::AuthorizeLaunch { session_id } => {
                store
                    .fleet_authorize_launch(&session_id, now_ms)
                    .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
                Ok(crate::http::Response::new(200, serde_json::json!(true)))
            }
            InternalDispatchOp::BeginExplicitLaunch { session } => {
                let began = store
                    .fleet_begin_explicit_launch(&session, now_ms)
                    .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
                Ok(crate::http::Response::new(200, serde_json::json!(began)))
            }
            InternalDispatchOp::Observe {
                session_id,
                observation,
            } => {
                let observed = store
                    .fleet_observe(&session_id, observation, now_ms)
                    .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
                Ok(crate::http::Response::new(200, serde_json::json!(observed)))
            }
            InternalDispatchOp::RaiseDecision {
                session_id,
                question,
            } => {
                let decision = store
                    .fleet_raise_decision(&session_id, question, now_ms)
                    .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
                Ok(crate::http::Response::new(200, serde_json::json!(decision)))
            }
            InternalDispatchOp::CancelAttempt {
                attempt,
                fence,
                reason,
            } => {
                store
                    .cancel(&attempt, fence, now_ms, &reason)
                    .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
                Ok(crate::http::Response::new(200, serde_json::json!(true)))
            }
            InternalDispatchOp::StepFinalizer {
                attempt_key,
                command,
            } => {
                store
                    .fleet_step_finalizer(&attempt_key, command, now_ms)
                    .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
                Ok(crate::http::Response::new(200, serde_json::json!(true)))
            }
            InternalDispatchOp::ReserveDispatchPlan {
                work,
                attempt,
                fence,
                plan,
            } => {
                store
                    .reserve_dispatch_plan(&work, &attempt, fence, now_ms, &plan)
                    .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
                Ok(crate::http::Response::new(200, serde_json::json!(true)))
            }
            InternalDispatchOp::ClaimSpecificWork {
                work_identity,
                lease_ms,
            } => {
                let defer = |work: &kiln_impl_core::ImplementationWork| -> Option<String> {
                    if work.identity().ok().as_ref() == Some(&work_identity) {
                        None
                    } else {
                        Some("selected other work on leader".to_owned())
                    }
                };
                let selection = store
                    .claim_next_deferred(now_ms, lease_ms, &defer)
                    .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
                Ok(crate::http::Response::new(
                    200,
                    serde_json::json!(selection.attempt),
                ))
            }
            InternalDispatchOp::AdmitCandidateHandoff {
                work,
                attempt,
                fence,
                handoff,
            } => {
                store
                    .admit_candidate_handoff(&work, &attempt, fence, now_ms, &handoff)
                    .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
                Ok(crate::http::Response::new(200, serde_json::json!(true)))
            }
            InternalDispatchOp::RenewAttemptLease {
                attempt,
                fence,
                lease_ms,
            } => {
                store
                    .renew(&attempt, fence, now_ms, lease_ms)
                    .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
                Ok(crate::http::Response::new(200, serde_json::json!(true)))
            }
        }
    }
}
