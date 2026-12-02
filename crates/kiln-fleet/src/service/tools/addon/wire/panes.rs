//! Terminal window, presence heartbeat, Slurm, and Herdr connection routes.

const MAX_STREAM_READ_BYTES: u64 = 256 * 1_024;
const DEFAULT_STREAM_TIMEOUT_MS: u64 = 1_500;
const MIN_STREAM_TIMEOUT_MS: u64 = 100;
const MAX_STREAM_TIMEOUT_MS: u64 = 10_000;

pub(super) fn handle(
    name: &str,
    arguments: &serde_json::Value,
) -> Result<Option<super::super::DispatchRoute>, String> {
    if let Some(route) = window_reads(name, arguments)? {
        return Ok(Some(route));
    }
    if let Some(route) = window_control(name, arguments)? {
        return Ok(Some(route));
    }
    if let Some(route) = window_inputs(name, arguments)? {
        return Ok(Some(route));
    }
    presence_slurm_hc(name, arguments)
}

fn machine_and_window(
    arguments: &serde_json::Value,
    name: &str,
) -> Result<(String, String), String> {
    let machine = super::super::check::valid_machine(super::super::check::req_str(
        arguments, name, "machine",
    )?)?;
    let window =
        super::super::check::valid_pane(super::super::check::req_str(arguments, name, "pane")?)?;
    Ok((machine, window))
}

fn window_reads(
    name: &str,
    arguments: &serde_json::Value,
) -> Result<Option<super::super::DispatchRoute>, String> {
    match name {
        "kiln_windows" => {
            let mut query = Vec::with_capacity(2);
            if let Some(conn) = super::super::check::opt_str(arguments, "connection") {
                query.push(("connection", conn.to_owned()));
            }
            if let Some(is_fresh) = super::super::check::opt_bool(arguments, "fresh") {
                query.push(("fresh", super::super::check::bool_query(is_fresh)));
            }
            super::json_get(super::super::check::append_query("/v1/windows", &query))
        }
        "kiln_machine_windows" => {
            let machine = super::super::check::valid_machine(super::super::check::req_str(
                arguments, name, "machine",
            )?)?;
            let mut query = Vec::with_capacity(1);
            if let Some(conn) = super::super::check::opt_str(arguments, "connection") {
                query.push(("connection", conn.to_owned()));
            }
            super::json_get(super::super::check::append_query(
                &format!("/v1/machines/{machine}/windows"),
                &query,
            ))
        }
        "kiln_machine_window_capture" => {
            let (machine, window) = machine_and_window(arguments, name)?;
            let mut query = Vec::with_capacity(2);
            if let Some(lines) = super::super::check::opt_u64(arguments, "lines") {
                query.push(("lines", lines.to_string()));
            }
            if let Some(conn) = super::super::check::opt_str(arguments, "connection") {
                query.push(("connection", conn.to_owned()));
            }
            super::json_post(
                super::super::check::append_query(
                    &format!("/v1/machines/{machine}/windows/{window}/capture"),
                    &query,
                ),
                serde_json::json!({}),
            )
        }
        _ => Ok(None),
    }
}

fn window_control(
    name: &str,
    arguments: &serde_json::Value,
) -> Result<Option<super::super::DispatchRoute>, String> {
    match name {
        "kiln_machine_window_control_get" => {
            let (machine, window) = machine_and_window(arguments, name)?;
            super::json_get(format!("/v1/machines/{machine}/windows/{window}/control"))
        }
        "kiln_machine_window_control_acquire" => {
            let (machine, window) = machine_and_window(arguments, name)?;
            super::json_post(
                format!("/v1/machines/{machine}/windows/{window}/control/acquire"),
                super::super::check::strip_keys(arguments, &["machine", "pane"]),
            )
        }
        "kiln_machine_window_control_release" => {
            let (machine, window) = machine_and_window(arguments, name)?;
            super::json_post(
                format!("/v1/machines/{machine}/windows/{window}/control/release"),
                super::super::check::strip_keys(arguments, &["machine", "pane"]),
            )
        }
        "kiln_machine_window_stream" => window_stream(name, arguments),
        _ => Ok(None),
    }
}

fn window_stream(
    name: &str,
    arguments: &serde_json::Value,
) -> Result<Option<super::super::DispatchRoute>, String> {
    let (machine, window) = machine_and_window(arguments, name)?;
    let mut query = Vec::with_capacity(1);
    if let Some(conn) = super::super::check::opt_str(arguments, "connection") {
        query.push(("connection", conn.to_owned()));
    }
    let timeout = super::super::check::opt_u64(arguments, "read_timeout_ms")
        .unwrap_or(DEFAULT_STREAM_TIMEOUT_MS)
        .clamp(MIN_STREAM_TIMEOUT_MS, MAX_STREAM_TIMEOUT_MS);
    Ok(Some(super::super::DispatchRoute::Text {
        method: "GET",
        path: super::super::check::append_query(
            &format!("/v1/machines/{machine}/windows/{window}/stream"),
            &query,
        ),
        body: None,
        read_timeout_ms: Some(timeout),
        max_bytes: MAX_STREAM_READ_BYTES,
    }))
}

fn window_inputs(
    name: &str,
    arguments: &serde_json::Value,
) -> Result<Option<super::super::DispatchRoute>, String> {
    let (machine, window) = match name {
        "kiln_machine_window_send"
        | "kiln_machine_window_keys"
        | "kiln_machine_window_interrupt" => machine_and_window(arguments, name)?,
        _ => return Ok(None),
    };
    let mut query = Vec::with_capacity(1);
    if let Some(conn) = super::super::check::opt_str(arguments, "connection") {
        query.push(("connection", conn.to_owned()));
    }
    match name {
        "kiln_machine_window_send" => {
            super::super::check::require_str(arguments, name, "text")?;
            super::json_post(
                super::super::check::append_query(
                    &format!("/v1/machines/{machine}/windows/{window}/send"),
                    &query,
                ),
                super::super::check::strip_keys(arguments, &["machine", "pane", "connection"]),
            )
        }
        "kiln_machine_window_keys" => {
            super::super::check::require_array(arguments, name, "keys", "an array")?;
            super::json_post(
                super::super::check::append_query(
                    &format!("/v1/machines/{machine}/windows/{window}/keys"),
                    &query,
                ),
                super::super::check::strip_keys(arguments, &["machine", "pane", "connection"]),
            )
        }
        "kiln_machine_window_interrupt" => super::json_post(
            super::super::check::append_query(
                &format!("/v1/machines/{machine}/windows/{window}/interrupt"),
                &query,
            ),
            serde_json::json!({}),
        ),
        _ => Ok(None),
    }
}

fn presence_slurm_hc(
    name: &str,
    arguments: &serde_json::Value,
) -> Result<Option<super::super::DispatchRoute>, String> {
    match name {
        "kiln_presence_heartbeat" => {
            super::super::check::require_str(arguments, name, "view")?;
            super::json_post("/v1/presence".to_owned(), arguments.clone())
        }
        "kiln_slurm_status" => super::json_get("/v1/slurm/status".to_owned()),
        "kiln_slurm_submit" => {
            super::super::check::require_str(arguments, name, "partition")?;
            super::super::check::require_u64(arguments, name, "cpus")?;
            super::super::check::require_u64(arguments, name, "memory_mb")?;
            super::super::check::require_u64(arguments, name, "time_limit_minutes")?;
            super::super::check::require_array(arguments, name, "command", "an argv array")?;
            super::json_post("/v1/slurm/submit".to_owned(), arguments.clone())
        }
        "kiln_slurm_job_get" => {
            let job_id = super::super::check::valid_slurm_job_id(super::super::check::req_str(
                arguments, name, "job_id",
            )?)?;
            super::json_get(format!("/v1/slurm/jobs/{job_id}"))
        }
        "kiln_slurm_job_cancel" => {
            let job_id = super::super::check::valid_slurm_job_id(super::super::check::req_str(
                arguments, name, "job_id",
            )?)?;
            super::json_post(
                format!("/v1/slurm/jobs/{job_id}/cancel"),
                super::super::check::strip_keys(arguments, &["job_id"]),
            )
        }
        "kiln_slurm_cairn_dag_launch" => {
            super::super::check::require_str(arguments, name, "repository")?;
            super::json_post("/v1/slurm/cairn-dag/launch".to_owned(), arguments.clone())
        }
        "kiln_hc_connections" => super::json_get("/v1/hc/connections".to_owned()),
        "kiln_hc_connection_register" => {
            super::super::check::require_str(arguments, name, "label")?;
            super::json_post("/v1/hc/connections/register".to_owned(), arguments.clone())
        }
        "kiln_hc_connection_remove" => {
            super::super::check::require_str(arguments, name, "id")?;
            super::json_post("/v1/hc/connections/remove".to_owned(), arguments.clone())
        }
        _ => Ok(None),
    }
}
