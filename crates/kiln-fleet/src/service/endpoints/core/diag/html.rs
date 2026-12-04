//! Herdr error response mappers and standalone HTML console pointer responses.

pub(in crate::gateway) fn window_read_error(
    failure: kiln_adapter_herdr::HerdrFailure,
) -> crate::http::Response {
    if failure.is_code(kiln_adapter_herdr::client::codes::PANE_NOT_FOUND) {
        crate::http::Response::error(
            404,
            "fleet_herdr_window_unknown",
            "window is not present on this host",
        )
    } else if failure.class == kiln_adapter_herdr::FailureClass::Unavailable {
        crate::http::Response::error(
            503,
            "fleet_herdr_unavailable",
            "Herdr is unavailable on this host",
        )
    } else {
        crate::http::Response::error(
            502,
            "fleet_herdr_window_read",
            "Herdr returned an invalid or refused window read",
        )
    }
}

pub(in crate::gateway) fn window_control_error(
    failure: kiln_adapter_herdr::HerdrFailure,
) -> crate::http::Response {
    if failure.is_code(kiln_adapter_herdr::client::codes::PANE_NOT_FOUND) {
        crate::http::Response::error(
            404,
            "fleet_herdr_window_unknown",
            "window is not present on this host",
        )
    } else if failure.class == kiln_adapter_herdr::FailureClass::Unavailable {
        crate::http::Response::error(
            503,
            "fleet_herdr_unavailable",
            "Herdr is unavailable on this host",
        )
    } else if failure.class == kiln_adapter_herdr::FailureClass::Rejected {
        crate::http::Response::error(
            400,
            "fleet_herdr_window_rejected",
            "Herdr rejected the window control request",
        )
    } else {
        crate::http::Response::error(
            502,
            "fleet_herdr_window_control",
            "Herdr returned an uncertain or invalid window control outcome",
        )
    }
}

pub(in crate::gateway) fn rex_read_error(
    failure: kiln_adapter_rex::RexFailure,
) -> crate::http::Response {
    match failure.class {
        kiln_adapter_rex::RexFailureClass::Unavailable => crate::http::Response::error(
            503,
            "fleet_rex_unavailable",
            "Rex is unavailable on this host",
        ),
        kiln_adapter_rex::RexFailureClass::Rejected => {
            if failure.detail.contains("not in this host's live inventory") {
                crate::http::Response::error(
                    404,
                    "fleet_herdr_window_unknown",
                    "Rex block is not present on this host",
                )
            } else {
                crate::http::Response::error(502, "fleet_rex_window_read", failure.detail)
            }
        }
        kiln_adapter_rex::RexFailureClass::Unknown => crate::http::Response::error(
            502,
            "fleet_rex_window_read",
            "Rex returned an uncertain or timed-out window read",
        ),
    }
}

pub(in crate::gateway) fn rex_control_error(
    failure: kiln_adapter_rex::RexFailure,
) -> crate::http::Response {
    match failure.class {
        kiln_adapter_rex::RexFailureClass::Unavailable => crate::http::Response::error(
            503,
            "fleet_rex_unavailable",
            "Rex is unavailable on this host",
        ),
        kiln_adapter_rex::RexFailureClass::Rejected => {
            if failure.detail.contains("not in this host's live inventory") {
                crate::http::Response::error(
                    404,
                    "fleet_herdr_window_unknown",
                    "Rex block is not present on this host",
                )
            } else {
                crate::http::Response::error(400, "fleet_rex_window_rejected", failure.detail)
            }
        }
        kiln_adapter_rex::RexFailureClass::Unknown => crate::http::Response::error(
            502,
            "fleet_rex_window_control",
            "Rex returned an uncertain or timed-out window control outcome",
        ),
    }
}

pub(in crate::gateway) fn herdr_error_response(
    failure: &kiln_adapter_herdr::HerdrFailure,
) -> crate::http::Response {
    let (status, code) = match failure.class {
        kiln_adapter_herdr::FailureClass::Unavailable => (503, "fleet_herdr_unavailable"),
        kiln_adapter_herdr::FailureClass::Rejected
            if failure.is_code(kiln_adapter_herdr::client::codes::AGENT_NOT_FOUND) =>
        {
            (404, "fleet_agent_gone")
        }
        kiln_adapter_herdr::FailureClass::Rejected => (409, "fleet_herdr_rejected"),
        kiln_adapter_herdr::FailureClass::Unknown => (502, "fleet_herdr_unknown"),
    };
    crate::http::Response::new(
        status,
        serde_json::json!({
            "error": failure.to_string(),
            "code": code,
            "failure": {
                "class": failure.class.as_str(),
                "code": failure.code,
                "detail": failure.detail,
            },
        }),
    )
}

pub(in crate::gateway) fn console_pointer_response(
    console_url: Option<&str>,
) -> crate::http::Response {
    match console_url {
        Some(raw) => match crate::config::fleet_console_target(raw) {
            Ok(target) => crate::http::Response::redirect(target.clone(), redirect_markup(&target)),
            Err(error) => crate::http::Response::error(500, "fleet_console_url", error),
        },
        None => crate::http::Response::html(200, unconfigured_pointer_markup()),
    }
}

fn escape_markup(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(ch),
        }
    }
    out
}

fn redirect_markup(target: &str) -> String {
    let escaped = escape_markup(target);
    format!(
        "<!doctype html>\n<html lang=\"en\">\n<head><meta charset=\"utf-8\"><title>Kiln Steering Cockpit</title></head>\n<body>\n<h1>Kiln Fleet</h1>\n<p>The Fleet UI has moved to the unified Kiln Factory Control Plane Steering Cockpit.</p>\n<p><a href=\"{escaped}\">Open Steering Cockpit</a></p>\n</body>\n</html>\n"
    )
}

fn unconfigured_pointer_markup() -> String {
    "<!doctype html>\n<html lang=\"en\">\n<head><meta charset=\"utf-8\"><title>Kiln Steering Cockpit</title></head>\n<body>\n<h1>Kiln Fleet</h1>\n<p>The standalone Fleet UI has been combined into the unified <code>kiln-web-service</code> Factory Control Plane Steering Cockpit (<code>/cockpit/</code>).</p>\n<p>Configure <code>console_url</code> (or <code>KILN_CONSOLE_URL</code> / <code>--console-url</code>) on <code>kiln-fleet</code> to redirect <code>/</code> and <code>/ui</code> to your Steering Cockpit, or use the <code>kiln-fleet</code> CLI (<code>kiln-fleet status</code>, <code>kiln-fleet watch</code>, <code>kiln-fleet claims</code>) and <code>/v1/*</code> API endpoints.</p>\n</body>\n</html>\n".to_owned()
}
