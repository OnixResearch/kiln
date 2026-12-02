//! Herdr terminal window snapshot capture endpoint (text and ANSI).

struct CaptureTarget<'a> {
    actor: &'a str,
    connection_id: &'a str,
    host: &'a str,
    pane_id: &'a str,
    requested_lines: u32,
}

fn capture_ansi_snapshot(
    herdr: &crate::hc_connections::ScopedHcClient,
    target: &CaptureTarget<'_>,
) -> crate::gateway::core::Handled {
    let (window, size, raw) = herdr
        .read_observed_pane_ansi(target.host, target.pane_id, target.requested_lines)
        .map_err(crate::gateway::core::diag::html::window_read_error)?;
    let pane = crate::controls::bound_ansi_output(
        &raw,
        target.requested_lines,
        crate::gateway::core::MAX_WINDOW_ANSI_BYTES,
    );
    crate::log::info(
        "api.herdr_window_captured",
        serde_json::json!({
            "actor": target.actor,
            "connection": target.connection_id,
            "machine": target.host,
            "pane_id": target.pane_id,
            "requested_lines": target.requested_lines,
            "format": "ansi",
        }),
    );
    Ok(crate::http::Response::new(
        200,
        serde_json::json!({
            "machine": target.host,
            "window": window,
            "requested_lines": target.requested_lines,
            "format": "ansi",
            "source": "visible",
            "columns": size.map(|dims| dims.columns),
            "rows": size.map(|dims| dims.rows),
            "line_count": pane.line_count,
            "truncated": pane.truncated,
            "ansi": pane.text,
        }),
    ))
}

fn capture_text_snapshot(
    herdr: &crate::hc_connections::ScopedHcClient,
    target: &CaptureTarget<'_>,
) -> crate::gateway::core::Handled {
    let (window, raw) = herdr
        .read_observed_pane(target.host, target.pane_id, target.requested_lines)
        .map_err(crate::gateway::core::diag::html::window_read_error)?;
    let pane = crate::controls::sanitize_pane_output(
        &raw,
        target.requested_lines,
        crate::gateway::core::MAX_WINDOW_TEXT_BYTES,
    );
    crate::log::info(
        "api.herdr_window_captured",
        serde_json::json!({
            "actor": target.actor,
            "connection": target.connection_id,
            "machine": target.host,
            "pane_id": target.pane_id,
            "requested_lines": target.requested_lines,
        }),
    );
    Ok(crate::http::Response::new(
        200,
        serde_json::json!({
            "machine": target.host,
            "window": window,
            "requested_lines": target.requested_lines,
            "line_count": pane.line_count,
            "truncated": pane.truncated,
            "text": pane.text,
        }),
    ))
}

impl crate::gateway::core::Service {
    // POST deliberately uses the Web bridge's operator-only, same-origin JSON admission.
    pub(in crate::gateway) fn capture_herdr_window(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        host: &str,
        pane_id: &str,
        request: &crate::http::Request,
    ) -> crate::gateway::core::Handled {
        let actor = principal.machine.as_str();
        self.operator(actor)?;
        if !matches!(
            crate::gateway::core::diag::parse_body::<serde_json::Value>(&request.body)?,
            serde_json::Value::Object(fields) if fields.is_empty()
        ) {
            return Err(crate::gateway::core::err_reply(
                400,
                "fleet_body",
                "capture expects an empty JSON object",
            ));
        }
        if !kiln_adapter_herdr::client::pane_handle(pane_id) {
            return Err(crate::gateway::core::err_reply(
                400,
                "fleet_herdr_window_invalid",
                "invalid native pane ID",
            ));
        }
        let (query, connection_id) =
            crate::controls::parse_window_capture_query_with_connection(request.query.as_deref())
                .map_err(|message| crate::gateway::core::err_reply(400, "fleet_query", message))?;
        let (resolved, herdr) = self.window_host_for(host, connection_id.as_deref(), principal)?;
        let target = CaptureTarget {
            actor,
            connection_id: &resolved.connection_id,
            host,
            pane_id,
            requested_lines: query.lines,
        };
        if query.format == crate::controls::WindowCaptureFormat::Ansi {
            return capture_ansi_snapshot(&herdr, &target);
        }
        capture_text_snapshot(&herdr, &target)
    }
}
