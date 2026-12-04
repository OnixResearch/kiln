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

fn capture_rex_ansi_snapshot(
    rex: &kiln_adapter_rex::RexClient,
    target: &CaptureTarget<'_>,
) -> crate::gateway::core::Handled {
    let (pane_meta, size, raw) = rex
        .read_observed_block_ansi(target.host, target.pane_id)
        .map_err(crate::gateway::core::diag::html::rex_read_error)?;
    let window = crate::pane_hub::rex_pane_to_wire(&pane_meta);
    let pane = crate::controls::bound_ansi_output(
        &raw,
        target.requested_lines,
        crate::gateway::core::MAX_WINDOW_ANSI_BYTES,
    );
    crate::log::info(
        "api.rex_block_captured",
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

fn capture_rex_text_snapshot(
    rex: &kiln_adapter_rex::RexClient,
    target: &CaptureTarget<'_>,
) -> crate::gateway::core::Handled {
    let (pane_meta, raw) = rex
        .read_observed_block(target.host, target.pane_id)
        .map_err(crate::gateway::core::diag::html::rex_read_error)?;
    let window = crate::pane_hub::rex_pane_to_wire(&pane_meta);
    let pane = crate::controls::sanitize_pane_output(
        &raw,
        target.requested_lines,
        crate::gateway::core::MAX_WINDOW_TEXT_BYTES,
    );
    crate::log::info(
        "api.rex_block_captured",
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
        if kiln_fleet_core::wire_types::PaneHandle::parse(pane_id).is_err() {
            return Err(crate::gateway::core::err_reply(
                400,
                "fleet_herdr_window_invalid",
                "invalid native pane ID",
            ));
        }
        let (query, connection_id) =
            crate::controls::parse_window_capture_query_with_connection(request.query.as_deref())
                .map_err(|message| crate::gateway::core::err_reply(400, "fleet_query", message))?;
        if kiln_adapter_rex::is_rex_block_id(pane_id) {
            if !crate::config::machine_label(host) || !self.config.machines().contains(host) {
                return Err(crate::gateway::core::err_reply(
                    404,
                    "fleet_herdr_host_unknown",
                    "host is not configured in fleet",
                ));
            }
            let Some(rex) = self.rex_client() else {
                return Err(crate::gateway::core::err_reply(
                    503,
                    "fleet_rex_unavailable",
                    "Rex is not attached on this coordinator",
                ));
            };
            let target = CaptureTarget {
                actor,
                connection_id: connection_id
                    .as_deref()
                    .unwrap_or(kiln_fleet_core::wire_types::HC_CONNECTION_ALL_ID),
                host,
                pane_id,
                requested_lines: query.lines,
            };
            if query.format == crate::controls::WindowCaptureFormat::Ansi {
                return capture_rex_ansi_snapshot(&rex, &target);
            }
            return capture_rex_text_snapshot(&rex, &target);
        }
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
