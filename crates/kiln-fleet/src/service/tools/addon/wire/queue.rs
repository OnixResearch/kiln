//! Work item mutation, attempt control, decision answer, and dispatcher routes.

pub(super) fn handle(
    name: &str,
    arguments: &serde_json::Value,
) -> Result<Option<super::super::DispatchRoute>, String> {
    if let Some(route) = work_mutations(name, arguments)? {
        return Ok(Some(route));
    }
    if let Some(route) = attempts(name, arguments)? {
        return Ok(Some(route));
    }
    decisions_and_dispatch(name, arguments)
}

fn work_mutations(
    name: &str,
    arguments: &serde_json::Value,
) -> Result<Option<super::super::DispatchRoute>, String> {
    match name {
        "kiln_work_admit" => {
            super::super::check::require_str(arguments, name, "repository")?;
            super::super::check::require_str(arguments, name, "title")?;
            super::super::check::require_str(arguments, name, "requested_outcome")?;
            super::json_post("/v1/work/admit".to_owned(), arguments.clone())
        }
        "kiln_work_priority" => {
            let id = super::super::check::hex_identity(
                super::super::check::req_str(arguments, name, "work")?,
                "work",
            )?;
            super::super::check::require_field(
                arguments,
                name,
                "priority",
                "an integer",
                super::super::check::opt_u64,
            )?;
            super::json_post(
                format!("/v1/work/{id}/priority"),
                super::super::check::strip_keys(arguments, &["work"]),
            )
        }
        "kiln_work_reset_budget" => {
            let id = super::super::check::hex_identity(
                super::super::check::req_str(arguments, name, "work")?,
                "work",
            )?;
            super::super::check::require_field(
                arguments,
                name,
                "add_attempts",
                "an integer",
                super::super::check::opt_u64,
            )?;
            super::json_post(
                format!("/v1/work/{id}/reset-budget"),
                super::super::check::strip_keys(arguments, &["work"]),
            )
        }
        "kiln_work_promote_fleet" => {
            let id = super::super::check::hex_identity(
                super::super::check::req_str(arguments, name, "work")?,
                "work",
            )?;
            let mut body = super::super::check::strip_keys(arguments, &["work"]);
            if body.get("interactive").is_none()
                && let Some(obj) = body.as_object_mut()
            {
                obj.insert("interactive".to_owned(), serde_json::json!(true));
            }
            super::json_post(format!("/v1/work/{id}/promote-fleet"), body)
        }
        "kiln_work_cancel" => {
            let id = super::super::check::hex_identity(
                super::super::check::req_str(arguments, name, "work")?,
                "work",
            )?;
            super::super::check::require_str(arguments, name, "reason")?;
            super::json_post(
                format!("/v1/work/{id}/cancel"),
                super::super::check::strip_keys(arguments, &["work"]),
            )
        }
        _ => Ok(None),
    }
}

fn attempts(
    name: &str,
    arguments: &serde_json::Value,
) -> Result<Option<super::super::DispatchRoute>, String> {
    match name {
        "kiln_attempt_pane" => {
            let id = super::super::check::hex_identity(
                super::super::check::req_str(arguments, name, "attempt")?,
                "attempt",
            )?;
            let mut query = Vec::with_capacity(1);
            if let Some(lines) = super::super::check::opt_u64(arguments, "lines") {
                query.push(("lines", lines.to_string()));
            }
            super::json_get(super::super::check::append_query(
                &format!("/v1/attempts/{id}/pane"),
                &query,
            ))
        }
        "kiln_attempt_prompt" => {
            let id = super::super::check::hex_identity(
                super::super::check::req_str(arguments, name, "attempt")?,
                "attempt",
            )?;
            super::super::check::require_str(arguments, name, "text")?;
            super::json_post(
                format!("/v1/attempts/{id}/prompt"),
                super::super::check::strip_keys(arguments, &["attempt"]),
            )
        }
        "kiln_attempt_interrupt" => {
            let id = super::super::check::hex_identity(
                super::super::check::req_str(arguments, name, "attempt")?,
                "attempt",
            )?;
            super::json_post(
                format!("/v1/attempts/{id}/interrupt"),
                super::super::check::strip_keys(arguments, &["attempt"]),
            )
        }
        "kiln_attempt_cancel" => {
            let id = super::super::check::hex_identity(
                super::super::check::req_str(arguments, name, "attempt")?,
                "attempt",
            )?;
            super::super::check::require_str(arguments, name, "reason")?;
            super::json_post(
                format!("/v1/attempts/{id}/cancel"),
                super::super::check::strip_keys(arguments, &["attempt"]),
            )
        }
        _ => Ok(None),
    }
}

fn decisions_and_dispatch(
    name: &str,
    arguments: &serde_json::Value,
) -> Result<Option<super::super::DispatchRoute>, String> {
    match name {
        "kiln_decision_answer" => {
            let id = super::super::check::hex_identity(
                super::super::check::req_str(arguments, name, "decision")?,
                "decision",
            )?;
            super::super::check::require_str(arguments, name, "text")?;
            super::json_post(
                format!("/v1/decisions/{id}/answer"),
                super::super::check::strip_keys(arguments, &["decision"]),
            )
        }
        "kiln_dispatch_status" => super::json_get("/v1/dispatch/status".to_owned()),
        "kiln_dispatch_pause" => {
            super::json_post("/v1/dispatch/pause".to_owned(), arguments.clone())
        }
        "kiln_dispatch_resume" => {
            super::json_post("/v1/dispatch/resume".to_owned(), arguments.clone())
        }
        _ => Ok(None),
    }
}
