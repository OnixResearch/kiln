//! Synthetic fleet HTTP endpoint dispatchers.

fn handle_attempt_pane(
    req: &crate::app::net::http::Request,
    attempt_id: &str,
) -> kiln_web_service::engine::ApiResponse {
    if req.method != "GET" {
        return crate::app::error(405, "Fleet attempt pane is read-only");
    }
    let attempt_active = "d".repeat(64);
    let attempt_stale = crate::app::hex_id("synthetic-fleet-attempt-stale-2");
    if attempt_id != attempt_active && attempt_id != attempt_stale {
        return crate::app::error(404, "Simulated fleet attempt not found");
    }
    let is_active = attempt_id == attempt_active;
    let text = "[synthetic example] No live agent process is attached.\nSimulated worker session output for website exploration.\n";
    crate::app::json(
        200,
        serde_json::json!({
            "synthetic": true,
            "attempt": attempt_id,
            "pane_id": "synth:p1",
            "machine": if is_active { "example-desktop" } else { "example-stale" },
            "session_state": if is_active { "working" } else { "blocked" },
            "line_count": 2,
            "truncated": false,
            "text": text
        }),
    )
}

fn handle_swarm_detail(
    req: &crate::app::net::http::Request,
    rest: &str,
) -> crate::app::Result<kiln_web_service::engine::ApiResponse> {
    if req.method != "GET" {
        return Ok(crate::app::error(
            405,
            "Fleet swarm inspection is read-only",
        ));
    }
    let swarm_id = crate::app::hex_id("synthetic-fleet-swarm-run-1");
    if let Some(id) = rest.strip_suffix("/graph") {
        if id != swarm_id {
            return Ok(crate::app::error(404, "Unknown synthetic swarm run"));
        }
        let up_to_seq = match req.target.split_once('?') {
            None => None,
            Some((_, query)) => {
                let Some(raw) = query.strip_prefix("up_to_seq=") else {
                    return Ok(crate::app::error(400, "Invalid swarm graph query"));
                };
                let Ok(seq) = raw.parse::<u64>() else {
                    return Ok(crate::app::error(400, "Invalid swarm graph sequence"));
                };
                Some(seq)
            }
        };
        return Ok(crate::app::json(
            200,
            crate::data::fleet::swarms::graph_json(up_to_seq),
        ));
    }
    if rest == swarm_id {
        return Ok(crate::app::json(
            200,
            serde_json::json!({
                "synthetic": true,
                "swarm": crate::data::fleet::swarms::run_json(crate::app::now_ms()?),
            }),
        ));
    }
    Ok(crate::app::error(404, "Unknown synthetic swarm run"))
}

fn handle_streams_and_claims(
    req: &crate::app::net::http::Request,
    path: &str,
) -> crate::app::routes::DispatchResult {
    if path == "/api/fleet/events" {
        if req.method != "GET" {
            return Ok(Some(crate::app::error(
                405,
                "Fleet events stream is read-only",
            )));
        }
        let Ok(after) = crate::app::net::query::parse_fleet_event_after(&req.target) else {
            return Ok(Some(crate::app::error(400, "Invalid fleet events cursor")));
        };
        let version = crate::data::fleet::nodes::version();
        if after.as_deref() == Some(version.as_str()) {
            return Ok(Some(crate::app::bytes(
                "text/event-stream",
                b": heartbeat\n\n",
            )));
        }
        let snapshot = crate::data::fleet::nodes::snapshot_json(crate::app::now_ms()?);
        return Ok(Some(crate::app::bytes(
            "text/event-stream",
            format!("event: snapshot\ndata: {snapshot}\n\n").as_bytes(),
        )));
    }
    if path == "/api/fleet/claims" {
        if req.method != "GET" {
            return Ok(Some(crate::app::error(
                405,
                "Simulated fleet claims are read-only",
            )));
        }
        let Ok(include) = crate::app::net::query::parse_claims_include(&req.target) else {
            return Ok(Some(crate::app::error(
                400,
                "Invalid fleet claims include query",
            )));
        };
        return Ok(Some(crate::app::json(
            200,
            crate::data::fleet::nodes::claims_payload(crate::app::now_ms()?, include),
        )));
    }
    Ok(None)
}

fn handle_exact_fleet_get(
    req: &crate::app::net::http::Request,
    path: &str,
) -> crate::app::routes::DispatchResult {
    let (method_msg, query_msg, body) = match path {
        "/api/fleet/machines" => (
            "Fleet machines endpoint is read-only",
            "Invalid fleet machines query",
            crate::data::fleet::nodes::machines_json(crate::app::now_ms()?),
        ),
        "/api/fleet/dispatch/status" => (
            "Fleet dispatch status is read-only",
            "Invalid fleet dispatch status query",
            crate::data::fleet::nodes::dispatch_status_json(crate::app::now_ms()?),
        ),
        "/api/fleet/work" => (
            "Fleet work is read-only",
            "Invalid fleet work query",
            crate::data::fleet::activity::work_json(),
        ),
        "/api/fleet/attempts" => (
            "Fleet attempts are read-only",
            "Invalid fleet attempts query",
            crate::data::fleet::activity::attempts_json(crate::app::now_ms()?),
        ),
        "/api/fleet/placement/guest-move" => (
            "Guest move overview is read-only",
            "Invalid guest move query",
            crate::data::fleet::activity::guest_move_json(),
        ),
        "/api/fleet/swarms" => (
            "Fleet swarms are read-only",
            "Invalid fleet swarms query",
            serde_json::json!({
                "synthetic": true,
                "swarms": [crate::data::fleet::swarms::run_json(crate::app::now_ms()?)],
            }),
        ),
        _ => return Ok(None),
    };
    if let Some(err) = crate::app::routes::require_exact_get(req, path, method_msg, query_msg) {
        return Ok(Some(err));
    }
    Ok(Some(crate::app::json(200, body)))
}

pub(crate) fn handle_fleet(
    req: &crate::app::net::http::Request,
    path: &str,
) -> crate::app::routes::DispatchResult {
    if let Some(resp) = handle_streams_and_claims(req, path)? {
        return Ok(Some(resp));
    }
    if let Some(attempt_id) = path
        .strip_prefix("/api/fleet/attempts/")
        .and_then(|rest| rest.strip_suffix("/pane"))
    {
        return Ok(Some(handle_attempt_pane(req, attempt_id)));
    }
    if let Some(rest) = path.strip_prefix("/api/fleet/swarms/") {
        return Ok(Some(handle_swarm_detail(req, rest)?));
    }
    if path == "/api/fleet/health" {
        if req.method != "GET" {
            return Ok(Some(crate::app::error(
                405,
                "Fleet health endpoint is read-only",
            )));
        }
        return Ok(Some(crate::app::json(
            200,
            crate::data::fleet::nodes::health_json(),
        )));
    }
    if path == "/api/fleet/decisions" {
        if req.method != "GET" {
            return Ok(Some(crate::app::error(
                405,
                "Fleet decisions are read-only",
            )));
        }
        return Ok(Some(crate::app::json(
            200,
            crate::data::fleet::activity::decisions_json(crate::app::now_ms()?),
        )));
    }
    handle_exact_fleet_get(req, path)
}
