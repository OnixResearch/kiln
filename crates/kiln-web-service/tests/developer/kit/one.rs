use std::os::unix::fs::PermissionsExt;

pub(crate) type TestResult<T = ()> = Result<T, String>;

const CA_CERT: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/http-observation/tls/ca-cert.pem"
));

#[derive(Clone)]
pub(crate) struct StubResponse {
    pub(crate) status: u16,
    pub(crate) body: serde_json::Value,
}

pub(crate) fn sample_profile() -> kiln_web_service::developer::DeveloperProfile {
    kiln_web_service::developer::DeveloperProfile {
        schema: "kiln.web-developer.v1".into(),
        service_origin: "https://kiln.internal:8443".into(),
        token_file: "/run/credentials/kiln-developer/token".into(),
        tls_ca_path: "/etc/kiln/ca.pem".into(),
        http_timeout_ms: 1000,
        poll_interval_ms: 10,
        watch_timeout_ms: 10000,
        maximum_request_bytes: 1_048_576,
        maximum_response_bytes: 1_048_576,
    }
}

pub(crate) fn not_found_response() -> StubResponse {
    StubResponse {
        status: 404,
        body: serde_json::json!({"code": "not_found", "message": "unexpected"}),
    }
}

pub(crate) fn preview_ok_response(max_concurrency: u64, budget_cap: u64) -> StubResponse {
    StubResponse {
        status: 200,
        body: serde_json::json!({
            "schema": "kiln.runbook-preview.v1",
            "dry_run": true,
            "grants_authority": false,
            "runbook_id": "security-audit",
            "mode": "read_only",
            "approval_gate": "none",
            "can_dispatch": true,
            "dispatch_refusal": null,
            "bundle_pin_verified": true,
            "bundle_id": "security-audit",
            "bundle_identity": "a".repeat(64),
            "workflow_name": "security-audit",
            "workflow_revision": "b".repeat(64),
            "nodes": [],
            "edges": [],
            "params_identity": "c".repeat(64),
            "params": {},
            "env_bindings": {},
            "targets": [{
                "project_id": "kiln-audit",
                "repository": "onixresearch/kiln",
                "target": "onixresearch/kiln@refs/heads/main",
                "resolved_reference": "refs/heads/main",
                "source_revision": "d".repeat(40),
                "write_scopes": [],
                "claim_conflict": null
            }],
            "budget": {
                "max_concurrency": max_concurrency,
                "budget_cap": budget_cap,
                "unit_cost": 1,
                "estimated_units": 1,
                "within_budget": true,
                "max_runs_available": 64
            },
            "non_claims": ["Dry-run preview performs zero state mutation."]
        }),
    }
}

pub(crate) fn write_cli_profile(
    root: &std::path::Path,
    port: u16,
) -> TestResult<(std::path::PathBuf, String)> {
    let ca_path = root.join("ca-cert.pem");
    std::fs::write(&ca_path, CA_CERT).map_err(|err| format!("write ca: {err}"))?;
    let token_path = root.join("developer.token");
    std::fs::write(&token_path, "a".repeat(64)).map_err(|err| format!("write token: {err}"))?;
    std::fs::set_permissions(&token_path, std::fs::Permissions::from_mode(0o600))
        .map_err(|err| format!("chmod token: {err}"))?;

    let dev_profile = kiln_web_service::developer::DeveloperProfile {
        schema: "kiln.web-developer.v1".into(),
        service_origin: format!("https://localhost:{port}"),
        token_file: token_path,
        tls_ca_path: ca_path,
        http_timeout_ms: 5000,
        poll_interval_ms: 10,
        watch_timeout_ms: 10000,
        maximum_request_bytes: 1_048_576,
        maximum_response_bytes: 1_048_576,
    };
    let profile_path = root.join("developer.json");
    let bytes = serde_json::to_vec_pretty(&dev_profile)
        .map_err(|err| format!("serialize profile: {err}"))?;
    std::fs::write(&profile_path, &bytes).map_err(|err| format!("write profile: {err}"))?;
    std::fs::set_permissions(&profile_path, std::fs::Permissions::from_mode(0o600))
        .map_err(|err| format!("chmod profile: {err}"))?;
    let identity = blake3::hash(&bytes).to_hex().to_string();
    Ok((profile_path, identity))
}

pub(crate) fn run_cli(
    profile_path: &std::path::Path,
    identity: &str,
    extra_args: &[&str],
) -> TestResult<std::process::Output> {
    let profile_str = profile_path.to_string_lossy();
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_kiln-web-service"));
    cmd.args(["ci", "--profile", &profile_str, "--identity", identity])
        .args(extra_args);
    cmd.output().map_err(|err| format!("run cli: {err}"))
}
