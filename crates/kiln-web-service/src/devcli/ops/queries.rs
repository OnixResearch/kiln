//! List and rollup query-string builders with cursor and filter validation.

fn valid_cursor_token(cursor: &str) -> bool {
    (1..=4096).contains(&cursor.len())
        && cursor
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn append_pagination(
    query: &mut impl core::iter::Extend<String>,
    options: &std::collections::BTreeMap<&str, Vec<String>>,
) -> Result<(), String> {
    if let Some(limit) = super::super::actions::first_option(options, "--limit") {
        let parsed = limit
            .parse::<usize>()
            .map_err(|_| "developer --limit invalid".to_owned())?;
        if !(1..=100).contains(&parsed) {
            return Err("developer --limit must be 1..=100".into());
        }
        query.extend(core::iter::once(format!("limit={parsed}")));
    }
    if let Some(cursor) = super::super::actions::first_option(options, "--cursor") {
        if !valid_cursor_token(cursor) {
            return Err("developer --cursor invalid".into());
        }
        query.extend(core::iter::once(format!("cursor={cursor}")));
    }
    if let Some(order) = super::super::actions::first_option(options, "--order") {
        if !matches!(order, "asc" | "desc") {
            return Err("developer --order must be asc or desc".into());
        }
        query.extend(core::iter::once(format!("order={order}")));
    }
    Ok(())
}

fn finish_path(base: &str, query: &[String]) -> String {
    if query.is_empty() {
        base.to_owned()
    } else {
        format!("{base}?{}", query.join("&"))
    }
}

pub fn fanout_list_path(
    options: &std::collections::BTreeMap<&str, Vec<String>>,
) -> Result<String, String> {
    let mut query = Vec::new();
    if let Some(runbook) = super::super::actions::first_option(options, "--runbook") {
        if !crate::runbooks::valid_runbook_id(runbook) {
            return Err("developer runbook identity invalid".into());
        }
        query.push(format!("runbook_id={runbook}"));
    }
    if let Some(admission) = super::super::actions::first_option(options, "--admission") {
        if !matches!(admission, "open" | "paused" | "cancelled") {
            return Err("developer --admission must be open, paused, or cancelled".into());
        }
        query.push(format!("admission={admission}"));
    }
    append_pagination(&mut query, options)?;
    Ok(finish_path("/api/runbooks/fanouts", &query))
}

fn is_valid_outcome(outcome: &str) -> bool {
    let lower = outcome.to_ascii_lowercase();
    matches!(
        outcome,
        "Pending"
            | "Success"
            | "DomainFailure"
            | "Denied"
            | "Cancelled"
            | "TimedOut"
            | "ProviderError"
            | "Unknown"
    ) || matches!(
        lower.as_str(),
        "pending"
            | "success"
            | "domain_failure"
            | "denied"
            | "cancelled"
            | "timed_out"
            | "provider_error"
            | "unknown"
    )
}

pub fn dispatch_list_path(
    options: &std::collections::BTreeMap<&str, Vec<String>>,
) -> Result<String, String> {
    let mut query = Vec::new();
    if let Some(runbook) = super::super::actions::first_option(options, "--runbook") {
        if !crate::runbooks::valid_runbook_id(runbook) {
            return Err("developer runbook identity invalid".into());
        }
        query.push(format!("runbook_id={runbook}"));
    }
    if let Some(outcome) = super::super::actions::first_option(options, "--outcome") {
        if !is_valid_outcome(outcome) {
            return Err("developer --outcome invalid".into());
        }
        query.push(format!("outcome={outcome}"));
    }
    append_pagination(&mut query, options)?;
    Ok(finish_path("/api/runbooks/dispatches", &query))
}

pub fn rollup_path(
    base: &str,
    options: &std::collections::BTreeMap<&str, Vec<String>>,
) -> Result<String, String> {
    let mut query = Vec::new();
    if let Some(status) = super::super::actions::first_option(options, "--status") {
        if !matches!(
            status,
            "pending" | "active" | "success" | "failure" | "unknown" | "skipped"
        ) {
            return Err("developer --status invalid".into());
        }
        query.push(format!("status={status}"));
    }
    append_pagination(&mut query, options)?;
    Ok(finish_path(base, &query))
}
