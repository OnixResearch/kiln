pub(crate) mod api;
pub mod fanouts;
pub(crate) mod model;
mod queue;
mod runbooks;
pub(crate) mod snapshot;
mod verify;

pub(crate) mod untrusted {
    pub(crate) const AWAITING_APPROVAL: &str = super::verify::gate::AWAITING_APPROVAL;
}

pub use fanouts::FleetClaimsSnapshot;
pub use kiln_review_service::support::{ApiResponse, PreviewBuildEvidence, Role};
pub use model::life::poll::poll_engine_lock_free;
pub use queue::admit::extend_projects;
pub use snapshot::ReadCacheStats;
pub use queue::nodes::WorkerStatusProfile;
pub use runbooks::auto::{NotificationCompletion, NotificationWork};
pub use verify::PreviewServerSpec;

// r[impl kiln.storage.web_lock_free_io]
pub(crate) type PortHandle =
    std::sync::Arc<std::sync::Mutex<Box<dyn kiln_provider_api::WorkflowPort + Send>>>;

pub(crate) struct DispatchPlan {
    pub(crate) run_id: String,
    pub(crate) plan: kiln_ci_core::workflow::WorkflowEffectPlan,
    pub(crate) port: PortHandle,
}

pub(crate) struct PendingControl {
    pub(crate) run_id: String,
    pub(crate) request_id: String,
    pub(crate) request: kiln_ci_core::workflow::WorkflowControlRequest,
    pub(crate) port: PortHandle,
}

pub(crate) struct DiagnosticLogPlan {
    pub(crate) run_id: String,
    pub(crate) plan: kiln_ci_core::workflow::WorkflowEffectPlan,
    pub(crate) request: kiln_ci_core::workflow::WorkflowLogReadRequest,
    pub(crate) node: String,
    pub(crate) stream_name: &'static str,
    pub(crate) stream: kiln_ci_core::workflow::WorkflowLogStream,
    pub(crate) cursor: u64,
    pub(crate) max: usize,
    pub(crate) is_known: bool,
    pub(crate) port: PortHandle,
}

pub(crate) enum PendingRequestFinish {
    RunEnqueue {
        request_id: String,
        run_id: String,
        request_kind: model::RequestKind,
    },
    UntrustedApprove {
        request_id: String,
        run_id: String,
    },
    FanoutDispatch {
        request_id: String,
        fanout_id: String,
    },
    FanoutContinue {
        request_id: String,
        fanout_id: String,
    },
}

pub(crate) struct PendingSupersedeCancel {
    pub(crate) run_id: String,
    pub(crate) body: Vec<u8>,
    pub(crate) new_run: String,
    pub(crate) new_revision: String,
}

pub(crate) fn identity<T: serde::Serialize>(
    value: &T,
) -> Result<kiln_types::ContentId, String> {
    kiln_review_service::support::identity(value)
}

pub(crate) fn read_only_code_review_ci(
    profile: &crate::profile::ServiceProfile,
) -> Result<Vec<kiln_review_core::change_review::CiFact>, String> {
    verify::cr::read_only_code_review_ci(profile)
}

pub(crate) fn host_time_ms() -> Result<u64, String> {
    Ok(crate::host::wall_ms())
}

impl kiln_review_service::code_review::queue::ReviewQueueEngine for Engine {
    fn code_review_ci(&self) -> Vec<kiln_review_core::change_review::CiFact> {
        self.code_review_ci()
    }

    fn review_ci_outcome(&self, run_id: &str) -> Option<(bool, bool)> {
        self.review_ci_outcome(run_id)
    }

    fn start_review_candidate(
        &mut self,
        project_id: &str,
        candidate: &str,
        request_id: &str,
        affected: Option<crate::monorepo::RunAffected>,
    ) -> Result<ApiResponse, String> {
        self.start_review_candidate(project_id, candidate, request_id, affected)
    }

    fn cancel_review_candidate(&mut self, run_id: &str) -> Result<(), String> {
        Self::cancel_review_candidate(self, run_id).map(|_| ())
    }
}

/// Compatibility API for the single-tenant CI application engine.
pub struct Engine {
    profile: crate::profile::ServiceProfile,
    store: model::store::Store,
    state: model::DurableState,
    ports: std::collections::BTreeMap<String, PortHandle>,
    known: std::collections::BTreeSet<String>,
    storage_failed: bool,
    automation_profile: Option<crate::automation::AutomationProfile>,
    runbook_profile: Option<crate::runbooks::RunbookRegistry>,
    runbooks_path: Option<std::path::PathBuf>,
    runbooks_dir: Option<std::path::PathBuf>,
    cache_store: Option<crate::cache::CacheStore>,
    worker_status: Option<queue::nodes::Store>,
    /// Affected decision handed from automation dispatch to the run it starts.
    automation_affected: Option<crate::monorepo::RunAffected>,
    /// Untrusted gate handed from automation dispatch or retry to its new run.
    pending_untrusted: Option<kiln_ci_core::untrusted::UntrustedGate>,
    /// Raw dedicated feed capability token, used only to render operator-facing
    /// subscription links and Atom self links.
    feeds_token: Option<zeroize::Zeroizing<String>>,
    fleet_claims: FleetClaimsSnapshot,
    /// When true, in-lock mutations defer `WorkflowPort` RPCs so callers can
    /// execute provider I/O after dropping `Mutex<Engine>`.
    defer_port_io: bool,
    /// Pre-fetched refresh result produced lock-free before entering a handler.
    pre_refresh_outcome: Option<(model::life::poll::RefreshPlan, model::life::poll::RefreshOutcome)>,
    /// Pending `port.control` call deferred out of `Mutex<Engine>`.
    pending_control: Option<PendingControl>,
    /// Pending request finalizations whose `dispatch_queued` was deferred out of `Mutex<Engine>`.
    pending_finishes: Vec<PendingRequestFinish>,
    /// Pending active-run supersede cancellations deferred out of `Mutex<Engine>`.
    pending_supersede_cancels: Vec<PendingSupersedeCancel>,
    /// Runs currently executing `port.dispatch` outside `Mutex<Engine>`.
    in_flight_dispatches: std::collections::BTreeSet<String>,
    /// Runs currently executing `port.control` outside `Mutex<Engine>`.
    in_flight_controls: std::collections::BTreeSet<String>,
    /// Version-keyed immutable read snapshots and the commit announcement channel.
    read_cache: snapshot::ReadCache,
    _lock: model::store::StateLock,
}

impl Drop for Engine {
    /// Group-committed state (audit records of worker log uploads) is durable
    /// within a bounded window; settle it when the engine is released, then
    /// return the unused version lease so a clean restart keeps its version.
    fn drop(&mut self) {
        if self.storage_failed {
            return;
        }
        if let Err(error) = self.commit_group() {
            eprintln!("kiln engine group commit on shutdown failed: {error}");
            return;
        }
        if let Err(error) = self.store.settle_version_high_water(self.state.version) {
            eprintln!("kiln engine version lease settle on shutdown failed: {error}");
        }
    }
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Engine")
            .field("service_id", &self.profile.service_id)
            .field("runs", &self.state.runs.len())
            .finish_non_exhaustive()
    }
}

impl Engine {
    /// Whether this service has at least one reviewed runbook configured.
    #[must_use]
    pub fn has_runbooks(&self) -> bool {
        self.runbook_profile
            .as_ref()
            .is_some_and(|registry| !registry.runbooks.is_empty())
    }

    /// Whether this service has an automation policy with at least one trigger,
    /// schedule, or notification registered.
    #[must_use]
    pub fn has_active_automation(&self) -> bool {
        self.automation_profile.as_ref().is_some_and(|profile| {
            !profile.triggers.is_empty()
                || !profile.schedules.is_empty()
                || !profile.notifications.is_empty()
        })
    }

    /// Bounded derived CI facts for the Work API. Reads only the admitted
    /// project profile and retained run records; it dispatches nothing, reads
    /// no clock and mutates no state.
    #[must_use]
    pub fn work_ci_facts(&self) -> crate::work::ci::CiFacts {
        let projects = self
            .profile
            .projects
            .iter()
            .map(|project| crate::work::ci::CiProjectFact {
                id: project.id.clone(),
                label: project.label.clone(),
                repository: crate::cfgmodel::canonical_repository(&project.repository_path),
                repository_key: project.repository_key(),
                scope_root: project.scope.as_ref().map(|scope| scope.root.clone()),
            });
        let runs = self
            .state
            .runs
            .iter()
            .filter(|(_, run)| !run.is_canonical_nix_build())
            .map(|(id, run)| (id.clone(), run.project_id.clone()));
        crate::work::ci::CiFacts::new(projects, runs)
    }

    /// Monotonic durable CI state version for SSE invalidation.
    #[must_use]
    pub(crate) fn state_version(&self) -> u64 {
        self.state.version
    }

    /// Runs currently requiring human attention (untrusted awaiting approval or Unknown outcome).
    #[must_use]
    pub(crate) fn attention_runs(&self) -> Vec<model::RunView> {
        self.state
            .runs
            .values()
            .filter(|run| {
                run.phase == untrusted::AWAITING_APPROVAL
                    || run.outcome() == kiln_ci_core::domain::Outcome::Unknown
                    || run.phase == "unknown"
            })
            .map(model::RunRecord::view)
            .collect()
    }

    /// Canonical repositories enrolled in the CI service profile.
    #[must_use]
    pub(crate) fn project_repositories(&self) -> Vec<String> {
        self.profile
            .projects
            .iter()
            .map(|project| crate::cfgmodel::canonical_repository(&project.repository_path))
            .collect()
    }

    pub(crate) fn port_handle(&self, project: &str) -> Result<PortHandle, String> {
        self.ports
            .get(project)
            .cloned()
            .ok_or_else(|| "project port missing".to_owned())
    }

    pub(crate) fn max_response_bytes(&self) -> usize {
        self.profile.bounds.max_response_bytes
    }

    pub(crate) fn with_deferred_port_io<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let prior = self.defer_port_io;
        self.defer_port_io = true;
        let result = f(self);
        self.defer_port_io = prior;
        result
    }

    pub(crate) fn with_pre_refresh_outcome<T>(
        &mut self,
        pre_refresh: Option<(
            model::life::poll::RefreshPlan,
            model::life::poll::RefreshOutcome,
        )>,
        f: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let prior = std::mem::replace(&mut self.pre_refresh_outcome, pre_refresh);
        let result = f(self);
        self.pre_refresh_outcome = prior;
        result
    }

    pub(crate) fn take_pending_control(&mut self) -> Option<PendingControl> {
        self.pending_control.take()
    }

    pub(crate) fn take_pending_finishes(&mut self) -> Vec<PendingRequestFinish> {
        std::mem::take(&mut self.pending_finishes)
    }

    pub(crate) fn take_pending_supersede_cancels(&mut self) -> Vec<PendingSupersedeCancel> {
        std::mem::take(&mut self.pending_supersede_cancels)
    }

    pub(crate) fn complete_pending_finishes(
        &mut self,
        finishes: Vec<PendingRequestFinish>,
    ) -> Result<Option<ApiResponse>, String> {
        let mut last_response = None;
        for finish in finishes {
            let response = match finish {
                PendingRequestFinish::RunEnqueue {
                    request_id,
                    run_id,
                    request_kind,
                } => {
                    let run = self.state.runs.get(&run_id).ok_or("run missing")?;
                    let status = if run.waiting() { 202 } else { 201 };
                    let body = if request_kind == model::RequestKind::RunbookDispatch {
                        let rb = run.runbook.as_ref().ok_or("runbook binding missing")?;
                        serde_json::to_value(crate::engine::runbooks::dispatch_response(
                            &request_id,
                            false,
                            run,
                            rb,
                        ))
                        .map_err(|_| "runbook dispatch encoding failed".to_owned())?
                    } else {
                        serde_json::to_value(run.view())
                            .map_err(|_| "run view encoding failed".to_owned())?
                    };
                    self.finish_request(&request_id, status, body)?
                }
                PendingRequestFinish::UntrustedApprove { request_id, run_id } => {
                    let value = serde_json::to_value(
                        self.state.runs.get(&run_id).ok_or("run missing")?.view(),
                    )
                    .map_err(|_| "run view encoding failed".to_owned())?;
                    self.finish_request(&request_id, 200, value)?
                }
                PendingRequestFinish::FanoutDispatch {
                    request_id,
                    fanout_id,
                } => {
                    self.sync_fanouts()?;
                    let (status, encoded) =
                        self.encode_fanout_dispatch_response(&fanout_id, &request_id)?;
                    self.finish_request(&request_id, status, encoded)?
                }
                PendingRequestFinish::FanoutContinue {
                    request_id,
                    fanout_id,
                } => {
                    self.sync_fanouts()?;
                    let encoded =
                        self.encode_fanout_control_response(&fanout_id, "continue", &request_id)?;
                    self.finish_request(&request_id, 200, encoded)?
                }
            };
            last_response = Some(response);
        }
        Ok(last_response)
    }

    pub(crate) fn sync_audit_status(
        &mut self,
        method: &str,
        path: &str,
        actor_id: &str,
        status: u16,
    ) -> Result<(), String> {
        let Some(entry) = self
            .state
            .audit
            .iter_mut()
            .rev()
            .find(|entry| entry.method == method && entry.target == path && entry.actor_id == actor_id)
        else {
            return Ok(());
        };
        if entry.status == status {
            return Ok(());
        }
        entry.status = status;
        entry.decision = if status < 400 {
            "accepted".into()
        } else {
            "denied".into()
        };
        self.persist()
    }
}
