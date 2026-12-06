const DEFAULT_SERVICE_ID: &str = "kiln-local";
pub(crate) const DEFAULT_LISTEN_PORT: u16 = 9443;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct WorkspacePlanInput {
    pub(crate) repo_path: std::path::PathBuf,
    pub(crate) out_dir: std::path::PathBuf,
    pub(crate) project_id: String,
    pub(crate) project_label: String,
    pub(crate) reference: String,
    pub(crate) owner_uid: u32,
    pub(crate) listen_port: u16,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PlannedWorkspace {
    pub(crate) kiln_json: String,
    pub(crate) service_json: String,
    pub(crate) access_json: String,
    pub(crate) sources_json: String,
    pub(crate) start_here_txt: String,
    pub(crate) summary_text: String,
}

/// Purely plan every generated file and operator next-step summary.
pub(crate) fn plan_workspace(input: &WorkspacePlanInput) -> Result<PlannedWorkspace, String> {
    if !super::checks::is_clean_absolute(&input.repo_path) {
        return Err("resolved repository path must be clean and absolute".to_owned());
    }
    if !super::checks::is_clean_absolute(&input.out_dir) {
        return Err("resolved output directory must be clean and absolute".to_owned());
    }
    super::checks::validate_path_text(&input.repo_path, "--repo")?;
    super::checks::validate_path_text(&input.out_dir, "--out")?;
    super::checks::validate_project_id(&input.project_id)?;
    super::checks::validate_label(&input.project_label)?;
    super::checks::validate_reference(&input.reference)?;
    if input.listen_port == 0 {
        return Err("listen port must be non-zero".to_owned());
    }

    let op_seed = format!("kiln.init.local-node.v1:{}:build", input.project_id);
    let operation_identity = kiln_codec::identity_from_bytes(op_seed.as_bytes())
        .map_err(|error| format!("failed to derive node operation identity: {error}"))?;

    let service_value = build_service_value(input, operation_identity.as_str());
    let access_value = serde_json::json!({
        "schema": "kiln.web-access.v1",
        "viewers": []
    });
    let sources_value = serde_json::json!({
        "schema": "kiln.web-sources.v1",
        "sources": [{
            "id": input.project_id,
            "label": input.project_label,
            "kind": "git",
            "path": input.repo_path
        }]
    });
    let kiln_value = serde_json::json!({
        "schema": "kiln.factory-workspace.v1",
        "profile": "service.json",
        "access": "access.json",
        "sources": "sources.json"
    });

    Ok(PlannedWorkspace {
        kiln_json: pretty_json(&kiln_value, "kiln.json")?,
        service_json: pretty_json(&service_value, "service.json")?,
        access_json: pretty_json(&access_value, "access.json")?,
        sources_json: pretty_json(&sources_value, "sources.json")?,
        start_here_txt: build_start_here_text(input),
        summary_text: build_summary_text(input),
    })
}

fn pretty_json(value: &serde_json::Value, name: &str) -> Result<String, String> {
    let rendered = serde_json::to_string_pretty(value)
        .map_err(|error| format!("{name} serialization failed: {error}"))?;
    Ok(format!("{rendered}\n"))
}

fn build_service_value(input: &WorkspacePlanInput, operation_identity: &str) -> serde_json::Value {
    let listen_address = format!("127.0.0.1:{}", input.listen_port);
    let origin = format!("https://127.0.0.1:{}", input.listen_port);
    serde_json::json!({
        "schema": "kiln.web-service.v1",
        "service_id": DEFAULT_SERVICE_ID,
        "listen_address": listen_address,
        "origin": origin,
        "tls": {
            "certificate_path": input.out_dir.join("cert.pem"),
            "private_key_path": input.out_dir.join("key.pem"),
            "min_version": "TLS1.3"
        },
        "operator_token_file": input.out_dir.join("operator.token"),
        "worker_token_file": input.out_dir.join("worker.token"),
        "state_directory": input.out_dir.join("state"),
        "projects": [build_project_value(input, operation_identity)],
        "bounds": build_service_bounds_value()
    })
}

fn build_project_value(input: &WorkspacePlanInput, operation_identity: &str) -> serde_json::Value {
    serde_json::json!({
        "id": input.project_id,
        "label": input.project_label,
        "repository_path": input.repo_path,
        "reference": input.reference,
        "source_limits": {
            "max_entries": 4096,
            "max_path_bytes": 1024,
            "max_file_bytes": 1_048_576,
            "max_total_bytes": 16_777_216
        },
        "workflow": {
            "socket_path": input.out_dir.join("lattice.sock"),
            "allowed_user_ids": [input.owner_uid],
            "transport_limits": {
                "maximum_frame_bytes": 1_048_576,
                "maximum_log_bytes": 65_536,
                "maximum_connections": 4,
                "read_deadline_milliseconds": 1000,
                "write_deadline_milliseconds": 1000
            },
            "adapter_limits": {
                "maximum_request_bytes": 1_048_576,
                "maximum_response_bytes": 1_048_576
            },
            "policy_id": "local-default",
            "provider_profile_id": "local-lattice",
            "platform": "linux-x86_64",
            "nodes": [{
                "id": "build",
                "kind": "build",
                "effect_class": "build",
                "adapter_kind": "local",
                "operation_identity": operation_identity
            }],
            "edges": [],
            "controls": { "cancel": true, "pause": false, "resume": false },
            "bounds": {
                "max_nodes": 8,
                "max_edges": 16,
                "max_log_references": 32,
                "max_log_read_bytes": 16_384,
                "max_total_log_bytes": 65_536
            }
        }
    })
}

fn build_service_bounds_value() -> serde_json::Value {
    serde_json::json!({
        "max_request_bytes": 524_288,
        "max_response_bytes": 4_194_304,
        "max_header_bytes": 16_384,
        "max_connections": 8,
        "timeout_seconds": 5,
        "poll_interval_ms": 500,
        "max_projects": 16,
        "max_runs": 256,
        "max_artifact_bytes": 65_536,
        "max_artifacts": 32,
        "max_run_artifact_bytes": 524_288,
        "max_total_artifact_bytes": 8_388_608,
        "max_log_read_bytes": 16_384,
        "max_requests": 4096,
        "max_events_per_run": 128,
        "max_state_bytes": 16_777_216
    })
}

fn build_start_here_text(input: &WorkspacePlanInput) -> String {
    let origin = format!("https://127.0.0.1:{}", input.listen_port);
    let kiln_path = input.out_dir.join("kiln.json");
    let doctor_cmd = format!("kiln doctor --config {}", kiln_path.display());
    let check_cmd = format!("kiln check --config {}", kiln_path.display());
    let serve_cmd = format!("kiln serve --config {}", kiln_path.display());
    format!(
        "\
Kiln Local Workspace
====================
Project:    {}
Repository: {}
Reference:  {}
Console:    {origin}

Generated files:
  kiln.json        Unified factory workspace configuration (kiln.factory-workspace.v1)
  service.json     Service profile (HTTPS listen address, project allowlist, bounds)
  access.json      Viewer access policy (operator uses operator.token by default)
  sources.json     Read-only local source browser configuration
  cert.pem         Self-signed localhost TLS 1.3 certificate (for local use only)
  key.pem          Private TLS key (mode 0600)
  operator.token   Operator bearer credential (mode 0600)
  worker.token     Worker bearer credential (mode 0600)
  state/           Private SQLite + artifact directory (mode 0700)

1. Run workspace diagnostics:
   {doctor_cmd}

2. Validate the workspace (offline; contacts no external providers):
   {check_cmd}

3. Start the local HTTPS API server:
   {serve_cmd}

   (If running from a source checkout instead of installed binaries, prefix with:
    cargo run --locked -p onix-kiln-cli -- ...)

4. Query {origin}/healthz or authenticated /api/* endpoints (pinning {cert})
   using the operator bearer token inside:
   {op_token}

Note: `kiln` delegates service checks/serving to `kiln-web-service`.
Starting real workflow jobs also requires a separate Lattice worker listening at:
  {sock}
",
        input.project_id,
        input.repo_path.display(),
        input.reference,
        cert = input.out_dir.join("cert.pem").display(),
        op_token = input.out_dir.join("operator.token").display(),
        sock = input.out_dir.join("lattice.sock").display(),
    )
}

fn build_summary_text(input: &WorkspacePlanInput) -> String {
    let origin = format!("https://127.0.0.1:{}", input.listen_port);
    let kiln_path = input.out_dir.join("kiln.json");
    let doctor_cmd = format!("kiln doctor --config {}", kiln_path.display());
    let check_cmd = format!("kiln check --config {}", kiln_path.display());
    let serve_cmd = format!("kiln serve --config {}", kiln_path.display());
    format!(
        "\
Initialized local Kiln workspace at {}
  Project: {} ({} @ {})

Next steps:
  1. Run workspace diagnostics:
     {doctor_cmd}
  2. Validate configuration (no network or providers contacted):
     {check_cmd}
  3. Start the local HTTPS API server:
     {serve_cmd}
  4. Query {origin}/healthz or /api/* with the operator token in:
     {}
     (See {} for file details.)",
        input.out_dir.display(),
        input.project_id,
        input.repo_path.display(),
        input.reference,
        input.out_dir.join("operator.token").display(),
        input.out_dir.join("START_HERE.txt").display(),
    )
}
