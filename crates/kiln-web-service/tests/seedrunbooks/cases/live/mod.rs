mod checks;
mod env;

pub fn run_serve_preview() -> super::super::TestResult {
    let env = env::start_server_harness()?;
    let payload = serde_json::json!({ "target": "onixresearch/kiln@refs/heads/main" });
    checks::check_viewer_and_worker_403(&env, &payload)?;
    checks::check_ungranted_operators(&env, &payload)?;
    checks::check_granted_and_zero_mutations(&env, &payload)
}
