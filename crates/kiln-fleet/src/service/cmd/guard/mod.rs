//! Claim acquisition upgrades, session release, PreToolUse guard, and PostToolUse touched hooks.

pub(super) mod cache;
pub(super) mod claims;
pub(super) mod hook;
pub(super) mod touched;
pub(crate) mod units;
pub(super) mod vcs;

/// Parsed CLI options for `kiln-fleet release`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ReleaseTarget {
    Single {
        claim: String,
        fence: u64,
        note: Option<String>,
        server: Option<String>,
    },
    Session {
        session: String,
        tool: Option<String>,
        note: Option<String>,
        server: Option<String>,
    },
}

/// Parse `kiln-fleet release` in either single-claim or `--session` mode.
pub(crate) fn parse_release(arguments: &[String]) -> Result<ReleaseTarget, super::args::Usage> {
    let parsed = super::args::flags(
        arguments,
        &[],
        &[
            "--claim",
            "--fence",
            "--session",
            "--tool",
            "--note",
            "--server",
        ],
    )?;
    if let Some(session) = parsed.get("--session") {
        if parsed.contains_key("--claim") || parsed.contains_key("--fence") {
            return Err(super::args::Usage(
                "--session cannot be combined with --claim or --fence".to_owned(),
            ));
        }
        if session.trim().is_empty() {
            return Err(super::args::Usage("--session must not be empty".to_owned()));
        }
        return Ok(ReleaseTarget::Session {
            session: session.clone(),
            tool: parsed.get("--tool").cloned(),
            note: parsed.get("--note").cloned(),
            server: parsed.get("--server").cloned(),
        });
    }
    if parsed.contains_key("--tool") {
        return Err(super::args::Usage(
            "--tool is only valid with release --session".to_owned(),
        ));
    }
    Ok(ReleaseTarget::Single {
        claim: super::args::identity(&parsed, "--claim")?,
        fence: super::args::number(&parsed, "--fence")?,
        note: parsed.get("--note").cloned(),
        server: parsed.get("--server").cloned(),
    })
}

/// Convert a parsed [`ReleaseTarget`] into its wire [`super::args::ParsedRequest`].
#[must_use]
pub(crate) fn release_to_request(target: &ReleaseTarget) -> super::args::ParsedRequest {
    match target {
        ReleaseTarget::Single {
            claim,
            fence,
            note,
            server,
        } => {
            let mut body = serde_json::json!({ "fence": fence });
            if let (Some(note_text), Some(obj)) = (note.as_deref(), body.as_object_mut()) {
                obj.insert("note".into(), serde_json::json!(note_text));
            }
            super::args::ParsedRequest {
                server: server.clone(),
                method: "POST",
                path: format!("/v1/claims/{claim}/release"),
                body: Some(body),
            }
        }
        ReleaseTarget::Session {
            session,
            tool,
            note,
            server,
        } => {
            let mut body = serde_json::json!({ "session": session });
            if let Some(obj) = body.as_object_mut() {
                if let Some(tool_name) = tool.as_deref() {
                    obj.insert("tool".into(), serde_json::json!(tool_name));
                }
                if let Some(note_text) = note.as_deref() {
                    obj.insert("note".into(), serde_json::json!(note_text));
                }
            }
            super::args::ParsedRequest {
                server: server.clone(),
                method: "POST",
                path: "/v1/claims/release-session".to_owned(),
                body: Some(body),
            }
        }
    }
}

/// Execute `kiln-fleet release` (single claim or `--session` with local cache cleanup).
pub(crate) fn handle_release(rest: &[String]) -> Result<i32, super::args::Usage> {
    let target = parse_release(rest)?;
    let request = release_to_request(&target);
    let exit_code = super::transport::execute_parsed(request)?;
    if exit_code == super::EXIT_OK
        && let ReleaseTarget::Session { session, .. } = &target
        && let Some(dir) = self::cache::default_dir()
    {
        let path = self::cache::path_in(&dir, session);
        self::cache::remove_at(&path);
    }
    Ok(exit_code)
}

/// Format an actionable stderr diagnostic for a 409 claim conflict response.
#[must_use]
pub(crate) fn format_conflict_409(repo: &str, unit: &str, value: &serde_json::Value) -> String {
    let mut lines = vec![format!(
        "kiln-fleet guard: conflict claiming `{repo} {unit}`"
    )];
    if let Some(holder) = extract_holder_summary(value) {
        lines.push(format!("  holder: {holder}"));
    }
    let touched = extract_string_list(
        value,
        &[
            "/conflict/touched",
            "/holder_touched",
            "/claim/touched",
            "/existing/touched",
            "/touched",
        ],
    );
    if touched.is_empty() {
        lines.push("  holder touched: (none reported)".to_owned());
    } else {
        lines.push(format!("  holder touched: {}", touched.join(", ")));
    }
    if let Some(carve) = extract_carve_waiter_summary(value) {
        lines.push(format!("  carve/waiter: {carve}"));
    }
    let suggested = extract_suggested_units(value);
    if !suggested.is_empty() {
        lines.push(format!("  suggested units: {}", suggested.join(", ")));
    }
    if let Some(msg) = value
        .pointer("/error")
        .or_else(|| value.pointer("/message"))
        .or_else(|| value.pointer("/hint"))
        .and_then(serde_json::Value::as_str)
    {
        lines.push(format!("  detail: {msg}"));
    }
    lines.join("\n")
}

fn extract_holder_summary(value: &serde_json::Value) -> Option<String> {
    let holder = value
        .pointer("/conflict/holder")
        .or_else(|| value.pointer("/holder"))
        .or_else(|| value.pointer("/claim/holder"))
        .or_else(|| value.pointer("/existing/holder"))?;
    let tool = holder
        .get("tool")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown");
    let session = holder
        .get("session")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown");
    let machine = holder.get("machine").and_then(serde_json::Value::as_str);
    let mut summary = match machine {
        Some(host) => format!("{tool} on {host}, session {session}"),
        None => format!("{tool}, session {session}"),
    };
    if let Some(scope) = value
        .pointer("/conflict/scope")
        .or_else(|| value.pointer("/existing/scope"))
        .or_else(|| value.pointer("/claim/scope"))
        .and_then(serde_json::Value::as_str)
    {
        summary.push_str(&format!(" (scope: {scope})"));
    }
    Some(summary)
}

fn extract_carve_waiter_summary(value: &serde_json::Value) -> Option<String> {
    let mut parts = Vec::new();
    let carved = extract_string_list(
        value,
        &[
            "/conflict/carved_units",
            "/claim/carved_units",
            "/carved_units",
        ],
    );
    if !carved.is_empty() {
        parts.push(format!("carved=[{}]", carved.join(", ")));
    }
    if let Some(can_carve) = value
        .pointer("/conflict/can_carve")
        .or_else(|| value.pointer("/can_carve"))
        .and_then(serde_json::Value::as_bool)
    {
        parts.push(format!("can_carve={can_carve}"));
    }
    if let Some(auto_carve) = value
        .pointer("/waiter/auto_carve_at_ms")
        .or_else(|| value.pointer("/conflict/auto_carve_at_ms"))
        .or_else(|| value.pointer("/auto_carve_at_ms"))
        .and_then(serde_json::Value::as_u64)
    {
        parts.push(format!("waiter_auto_carve_at_ms={auto_carve}"));
    }
    if let Some(waiters) = value
        .pointer("/conflict/waiter_count")
        .or_else(|| value.pointer("/waiter_count"))
        .and_then(serde_json::Value::as_u64)
    {
        parts.push(format!("waiters={waiters}"));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("; "))
    }
}

fn extract_suggested_units(value: &serde_json::Value) -> Vec<String> {
    let mut out = extract_string_list(
        value,
        &[
            "/suggested_units",
            "/conflict/suggested_units",
            "/known_units",
            "/conflict/known_units",
        ],
    );
    if out.is_empty()
        && let Some(neighbors) = value
            .pointer("/open_neighbors")
            .or_else(|| value.pointer("/conflict/open_neighbors"))
            .and_then(serde_json::Value::as_array)
    {
        for entry in neighbors {
            if let Some(unit) = entry
                .as_str()
                .or_else(|| entry.get("unit").and_then(serde_json::Value::as_str))
                .or_else(|| entry.get("scope").and_then(serde_json::Value::as_str))
            {
                out.push(unit.to_owned());
            }
        }
    }
    out
}

fn extract_string_list(value: &serde_json::Value, pointers: &[&str]) -> Vec<String> {
    for ptr in pointers {
        if let Some(items) = value.pointer(ptr).and_then(serde_json::Value::as_array) {
            return items
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_owned)
                .collect();
        }
    }
    Vec::new()
}
