//! Single-owner trigger actor.
//!
//! One OS thread owns the [`TriggerCoordinator`]; every delivery is a message,
//! so the ledger needs no `Mutex` and a slow fsync never blocks a Tokio worker.
//! Scheduled windows are event-driven: the thread sleeps in
//! `recv_timeout` until the next periodic/nightly window instead of polling.

use std::sync::Arc;

use super::coordinator::{
    ForceAdmission, ForceRequest, ParentOutcome, RefChange, StartDecision, TickReport,
    TriggerCoordinator, TriggerError,
};
use crate::orchestrate::plane::{ControlPlaneStatus, TriggerCounter};

/// Longest uninterrupted sleep; bounds drift after wall-clock jumps.
const MAX_IDLE_WAIT_MS: u64 = 3_600_000;
/// Wake just after a window boundary so the window is already due.
const TICK_SLACK_MS: u64 = 50;
const MS_PER_SECOND: u64 = 1_000;

type Reply<T> = tokio::sync::oneshot::Sender<Result<T, TriggerError>>;
type FanOut = Vec<(String, StartDecision)>;

#[derive(Debug)]
enum Command {
    Poll {
        change: Box<RefChange>,
        schedulers: Vec<String>,
        reply: Reply<FanOut>,
    },
    Webhook {
        delivery_id: String,
        change: Box<RefChange>,
        reply: Reply<FanOut>,
    },
    Force {
        scheduler: String,
        request: Box<ForceRequest>,
        reply: Reply<ForceAdmission>,
    },
    Parent {
        scheduler: String,
        parent: Box<ParentOutcome>,
        reply: Reply<StartDecision>,
    },
    Shutdown,
}

/// Cloneable ingress to the trigger actor.
#[derive(Clone, Debug)]
pub struct TriggerHandle {
    tx: std::sync::mpsc::Sender<Command>,
}

impl TriggerHandle {
    fn send_command<T>(
        &self,
        build: impl FnOnce(Reply<T>) -> Command,
    ) -> Result<tokio::sync::oneshot::Receiver<Result<T, TriggerError>>, TriggerError> {
        let (reply, response) = tokio::sync::oneshot::channel();
        self.tx
            .send(build(reply))
            .map_err(|_| TriggerError::Stopped)?;
        Ok(response)
    }

    async fn call<T>(&self, build: impl FnOnce(Reply<T>) -> Command) -> Result<T, TriggerError> {
        self.send_command(build)?
            .await
            .map_err(|_| TriggerError::Stopped)?
    }

    /// Synchronous twin of [`Self::call`] for the fleet's blocking HTTP
    /// handlers, which run on `spawn_blocking` or plain OS threads.
    ///
    /// # Panics
    /// Tokio panics when called from inside an async execution context; the
    /// fleet's request handlers never are.
    fn call_blocking<T>(&self, build: impl FnOnce(Reply<T>) -> Command) -> Result<T, TriggerError> {
        self.send_command(build)?
            .blocking_recv()
            .map_err(|_| TriggerError::Stopped)?
    }

    /// Blocking [`Self::deliver_webhook`] for synchronous request handlers.
    ///
    /// # Errors
    /// Propagates the coordinator's refusal or [`TriggerError::Stopped`].
    pub fn deliver_webhook_blocking(
        &self,
        delivery_id: String,
        change: RefChange,
    ) -> Result<Vec<(String, StartDecision)>, TriggerError> {
        self.call_blocking(|reply| Command::Webhook {
            delivery_id,
            change: Box::new(change),
            reply,
        })
    }

    /// Blocking [`Self::submit_force`] for synchronous request handlers.
    ///
    /// # Errors
    /// Propagates the coordinator's refusal or [`TriggerError::Stopped`].
    pub fn submit_force_blocking(
        &self,
        scheduler: String,
        request: ForceRequest,
    ) -> Result<ForceAdmission, TriggerError> {
        self.call_blocking(|reply| Command::Force {
            scheduler,
            request: Box::new(request),
            reply,
        })
    }

    /// Blocking [`Self::on_parent_result`] for synchronous request handlers.
    ///
    /// # Errors
    /// Propagates the coordinator's refusal or [`TriggerError::Stopped`].
    pub fn on_parent_result_blocking(
        &self,
        scheduler: String,
        parent: ParentOutcome,
    ) -> Result<StartDecision, TriggerError> {
        self.call_blocking(|reply| Command::Parent {
            scheduler,
            parent: Box::new(parent),
            reply,
        })
    }

    /// Admit a poller observation (see [`TriggerCoordinator::poll_ref`]).
    ///
    /// # Errors
    /// Propagates the coordinator's refusal or [`TriggerError::Stopped`].
    pub async fn poll_ref(
        &self,
        change: RefChange,
        schedulers: Vec<String>,
    ) -> Result<Vec<(String, StartDecision)>, TriggerError> {
        self.call(|reply| Command::Poll {
            change: Box::new(change),
            schedulers,
            reply,
        })
        .await
    }

    /// Admit a webhook delivery (see [`TriggerCoordinator::deliver_webhook`]).
    ///
    /// # Errors
    /// Propagates the coordinator's refusal or [`TriggerError::Stopped`].
    pub async fn deliver_webhook(
        &self,
        delivery_id: String,
        change: RefChange,
    ) -> Result<Vec<(String, StartDecision)>, TriggerError> {
        self.call(|reply| Command::Webhook {
            delivery_id,
            change: Box::new(change),
            reply,
        })
        .await
    }

    /// Admit a manual force (see [`TriggerCoordinator::submit_force`]).
    ///
    /// # Errors
    /// Propagates the coordinator's refusal or [`TriggerError::Stopped`].
    pub async fn submit_force(
        &self,
        scheduler: String,
        request: ForceRequest,
    ) -> Result<ForceAdmission, TriggerError> {
        self.call(|reply| Command::Force {
            scheduler,
            request: Box::new(request),
            reply,
        })
        .await
    }

    /// Report a parent result (see [`TriggerCoordinator::on_parent_result`]).
    ///
    /// # Errors
    /// Propagates the coordinator's refusal or [`TriggerError::Stopped`].
    pub async fn on_parent_result(
        &self,
        scheduler: String,
        parent: ParentOutcome,
    ) -> Result<StartDecision, TriggerError> {
        self.call(|reply| Command::Parent {
            scheduler,
            parent: Box::new(parent),
            reply,
        })
        .await
    }
}

/// Owning side of the actor thread.
#[derive(Debug)]
pub struct TriggerActor {
    handle: TriggerHandle,
    done: Option<tokio::sync::oneshot::Receiver<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl TriggerActor {
    /// Ingress handle.
    #[must_use]
    pub fn handle(&self) -> TriggerHandle {
        self.handle.clone()
    }

    /// Receiver that resolves when the actor thread exits for any reason.
    pub fn take_done(&mut self) -> Option<tokio::sync::oneshot::Receiver<()>> {
        self.done.take()
    }

    /// Ask the actor to stop after finishing its queue and wait for it.
    ///
    /// # Errors
    /// Returns a diagnostic if the actor thread panicked.
    pub fn shutdown(mut self) -> Result<(), String> {
        // A closed channel means the actor already exited; joining still reports panics.
        if self.handle.tx.send(Command::Shutdown).is_err() {
            crate::log::info("ci_trigger.actor_already_stopped", serde_json::json!({}));
        }
        match self.thread.take() {
            Some(thread) => thread
                .join()
                .map_err(|_| "trigger actor thread panicked".to_owned()),
            None => Ok(()),
        }
    }
}

/// Start the actor thread owning `coordinator`.
///
/// # Errors
/// Returns a diagnostic when the thread cannot be spawned.
pub fn spawn_actor(
    coordinator: TriggerCoordinator,
    clock: fn() -> u64,
    status: Option<Arc<ControlPlaneStatus>>,
) -> Result<TriggerActor, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    let thread = std::thread::Builder::new()
        .name("kiln-ci-triggers".into())
        .spawn(move || {
            run(coordinator, &rx, clock, status.as_deref());
            if done_tx.send(()).is_err() {
                // Supervisor stopped watching; nothing more to signal.
            }
        })
        .map_err(|error| format!("cannot start the trigger actor: {error}"))?;
    Ok(TriggerActor {
        handle: TriggerHandle { tx },
        done: Some(done_rx),
        thread: Some(thread),
    })
}

fn run(
    mut coordinator: TriggerCoordinator,
    rx: &std::sync::mpsc::Receiver<Command>,
    clock: fn() -> u64,
    status: Option<&ControlPlaneStatus>,
) {
    let mut next_tick_ms = 0_u64;
    loop {
        let now_ms = clock();
        if now_ms >= next_tick_ms {
            tick(&mut coordinator, now_ms, status);
            next_tick_ms = coordinator
                .next_scheduled_due(now_ms / MS_PER_SECOND)
                .map_or(u64::MAX, |due| {
                    due.saturating_mul(MS_PER_SECOND)
                        .saturating_add(TICK_SLACK_MS)
                });
        }
        let received = if next_tick_ms == u64::MAX {
            rx.recv()
                .map_err(|_| std::sync::mpsc::RecvTimeoutError::Disconnected)
        } else {
            let wait = next_tick_ms
                .saturating_sub(clock())
                .clamp(1, MAX_IDLE_WAIT_MS);
            rx.recv_timeout(std::time::Duration::from_millis(wait))
        };
        match received {
            Ok(Command::Shutdown) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Ok(command) => handle(&mut coordinator, command, status),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

fn tick(coordinator: &mut TriggerCoordinator, now_ms: u64, status: Option<&ControlPlaneStatus>) {
    match coordinator.tick(now_ms / MS_PER_SECOND) {
        Ok(report) => record_tick(&report, status),
        Err(error) => {
            if let Some(status) = status {
                status.record_trigger(TriggerCounter::Rejected);
            }
            crate::log::warn(
                "ci_trigger.tick_failed",
                serde_json::json!({ "error": error.to_string() }),
            );
        }
    }
}

fn record_tick(report: &TickReport, status: Option<&ControlPlaneStatus>) {
    for admission in &report.admissions {
        record_decision(
            status,
            &admission.scheduler,
            &admission.decision,
            serde_json::json!({ "window_epoch_secs": admission.window_epoch_secs }),
        );
    }
    for scheduler in &report.clock_regressions {
        crate::log::warn(
            "ci_trigger.clock_regressed",
            serde_json::json!({ "scheduler": scheduler }),
        );
    }
    for (scheduler, diagnostic) in &report.rejected {
        if let Some(status) = status {
            status.record_trigger(TriggerCounter::Rejected);
        }
        crate::log::warn(
            "ci_trigger.schedule_rejected",
            serde_json::json!({ "scheduler": scheduler, "code": diagnostic.code }),
        );
    }
}

fn handle(
    coordinator: &mut TriggerCoordinator,
    command: Command,
    status: Option<&ControlPlaneStatus>,
) {
    match command {
        Command::Poll {
            change,
            schedulers,
            reply,
        } => {
            let result = coordinator.poll_ref(&change, &schedulers);
            record_fan_out(status, &result, &change);
            respond(reply, result);
        }
        Command::Webhook {
            delivery_id,
            change,
            reply,
        } => {
            let result = coordinator.deliver_webhook(&delivery_id, &change);
            record_fan_out(status, &result, &change);
            respond(reply, result);
        }
        Command::Force {
            scheduler,
            request,
            reply,
        } => {
            let result = coordinator.submit_force(&scheduler, &request);
            match &result {
                Ok(admission) => record_decision(
                    status,
                    &scheduler,
                    &admission.decision,
                    serde_json::json!({ "actor": request.actor }),
                ),
                Err(error) => record_rejection(status, &scheduler, error),
            }
            respond(reply, result);
        }
        Command::Parent {
            scheduler,
            parent,
            reply,
        } => {
            let result = coordinator.on_parent_result(&scheduler, &parent);
            match &result {
                Ok(decision) => record_decision(
                    status,
                    &scheduler,
                    decision,
                    serde_json::json!({ "evaluation_id": parent.evaluation_id.as_str() }),
                ),
                Err(error) => record_rejection(status, &scheduler, error),
            }
            respond(reply, result);
        }
        Command::Shutdown => {}
    }
}

fn respond<T>(reply: Reply<T>, result: Result<T, TriggerError>) {
    if reply.send(result).is_err() {
        // The caller stopped waiting; the delivery is already durably decided.
    }
}

fn record_fan_out(
    status: Option<&ControlPlaneStatus>,
    result: &Result<FanOut, TriggerError>,
    change: &RefChange,
) {
    match result {
        Ok(decisions) => {
            for (scheduler, decision) in decisions {
                record_decision(
                    status,
                    scheduler,
                    decision,
                    serde_json::json!({ "ref": change.ref_name, "revision": change.revision }),
                );
            }
        }
        Err(error) => record_rejection(status, "*", error),
    }
}

fn record_rejection(status: Option<&ControlPlaneStatus>, scheduler: &str, error: &TriggerError) {
    if let Some(status) = status {
        status.record_trigger(TriggerCounter::Rejected);
    }
    crate::log::warn(
        "ci_trigger.rejected",
        serde_json::json!({ "scheduler": scheduler, "error": error.to_string() }),
    );
}

fn record_decision(
    status: Option<&ControlPlaneStatus>,
    scheduler: &str,
    decision: &StartDecision,
    context: serde_json::Value,
) {
    let (counter, event) = match decision {
        StartDecision::Admitted(_) => (Some(TriggerCounter::Admitted), "ci_trigger.start_admitted"),
        StartDecision::Deduplicated { .. } => (
            Some(TriggerCounter::Deduplicated),
            "ci_trigger.start_deduplicated",
        ),
        StartDecision::Blocked(_) => (Some(TriggerCounter::Blocked), "ci_trigger.start_blocked"),
        StartDecision::Filtered(_) | StartDecision::NoChange => (None, "ci_trigger.no_start"),
    };
    let Some(counter) = counter else {
        return;
    };
    if let Some(status) = status {
        status.record_trigger(counter);
    }
    crate::log::info(
        event,
        serde_json::json!({
            "scheduler": scheduler,
            "context": context,
            "logical_start_id": match decision {
                StartDecision::Admitted(start) => Some(start.logical_start_id.as_str()),
                StartDecision::Deduplicated { logical_start_id, .. } => Some(logical_start_id.as_str()),
                StartDecision::Filtered(_) | StartDecision::Blocked(_) | StartDecision::NoChange => None,
            },
        }),
    );
}
