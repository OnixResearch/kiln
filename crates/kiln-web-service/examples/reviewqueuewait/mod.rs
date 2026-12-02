//! Shell for the off-by-default review-queue wait fixture (#61). One admitted
//! load runs through the real review queue in each declared mode: a disposable
//! bare Git repository, the SQLite review store, the engine's single project
//! CI slot and a scripted workflow provider. Each tick runs these steps in
//! order: enqueue arrivals, withdraw entries past their submitter deadline,
//! apply due CI results, poll the engine, advance the queue, observe. Every
//! time is the first tick boundary at which the public API showed it.
// r[impl kiln.admission.queue_wait]

mod observe;
mod port;
mod profile;
mod setup;
mod sim;

pub type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

const AUTHOR: &str = "local:author";
const REVIEWER: &str = "local:reviewer";
const SUBMITTER: &str = "local:submitter";
const MAIN: &str = "refs/heads/main";
const PROJECT: &str = "fixture";
/// Synthetic request time of tick 0; setup commands run before it.
const EPOCH_MS: i64 = 1_000_000;
/// Synthetic spacing of setup commands.
const SETUP_STEP_MS: i64 = 1_000;
/// Candidate builds one entry may attempt, as in the default review profile.
const MAX_CANDIDATE_BUILDS: u32 = 16;
/// Concurrent canonical CI executions: the engine dispatches one per project.
const CI_SLOTS: usize = 1;
const TERMINAL: [&str; 3] = ["submitted", "blocked", "cancelled"];
const ACTIVE: [&str; 5] = [
    "queued",
    "preparing",
    "waiting_ci",
    "submitting",
    "uncertain",
];
/// Statuses that show the queue constructing or testing an exact candidate.
const STARTED: [&str; 5] = [
    "preparing",
    "waiting_ci",
    "submitting",
    "uncertain",
    "submitted",
];

fn body(response: &kiln_web_service::engine::ApiResponse) -> serde_json::Value {
    serde_json::from_slice(&response.body).unwrap_or(serde_json::Value::Null)
}

fn accepted(response: kiln_web_service::engine::ApiResponse) -> Result<serde_json::Value> {
    if response.status != 200 {
        return Err(format!(
            "status {}: {}",
            response.status,
            String::from_utf8_lossy(&response.body)
        )
        .into());
    }
    Ok(body(&response))
}

fn text(value: &serde_json::Value, pointer: &str) -> Result<String> {
    Ok(value
        .pointer(pointer)
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| format!("missing {pointer}"))?
        .to_owned())
}

/// Run every declared queue mode over a fresh disposable fixture.
pub fn run(
    load: &kiln_web_service::code_review::queue_wait::Load,
) -> Result<Vec<kiln_web_service::code_review::queue_wait::ArmObservation>> {
    load.modes
        .iter()
        .map(|mode| setup::Arm::new(load, mode)?.run(mode))
        .collect()
}
