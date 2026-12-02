//! Bounded Markdown reply rendering for Kiln Fleet JSON responses.

/// Render a Kiln Fleet JSON response into concise, scrubbed, bounded Markdown.
#[must_use]
pub fn format_command_reply(
    command_kind: &str,
    status_code: u16,
    body: &serde_json::Value,
    max_message_bytes: u32,
) -> String {
    if !(200..=299).contains(&status_code) {
        let err_msg = body
            .get("error")
            .or_else(|| body.get("message"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("request failed");
        let code = body
            .get("code")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("kiln_error");
        let raw =
            format!("**Kiln `{command_kind}` failed** (HTTP {status_code}, `{code}`): {err_msg}");
        return crate::relay::bound_and_scrub_content(&raw, max_message_bytes);
    }

    let rendered = match command_kind {
        "health" => {
            let is_ok = body
                .get("ok")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true);
            let version = body
                .get("version")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("v1");
            format!("**Kiln Health**: `ok={is_ok}` (`{version}`)")
        }
        "machines" => format_machines_table(body),
        "claims" => format_claims_table(body),
        "work" => format_work_table(body),
        "merge-train" => format_merge_train_summary(body),
        "swarms" => format_swarms_table(body),
        "projects" => format_projects_table(body),
        "status" => format_snapshot_summary(body),
        _ => {
            let pretty = serde_json::to_string_pretty(body).unwrap_or_else(|_| "{}".to_owned());
            format!(
                "**Kiln `{command_kind}` succeeded** (HTTP {status_code})\n```json\n{pretty}\n```"
            )
        }
    };

    crate::relay::bound_and_scrub_content(&rendered, max_message_bytes)
}

fn format_machines_table(body: &serde_json::Value) -> String {
    let items = body
        .get("machines")
        .and_then(serde_json::Value::as_array)
        .or_else(|| body.as_array());
    let Some(rows) = items else {
        return "**Machines**: no machine list returned".to_owned();
    };
    if rows.is_empty() {
        return "**Machines**: none enrolled".to_owned();
    }
    let cap = 3 + rows.len().min(super::model::MAX_TABLE_ROWS);
    let mut out = Vec::with_capacity(cap);
    out.push("**Fleet Machines**".to_owned());
    out.push("| Machine | State | Paused |".to_owned());
    out.push("| --- | --- | --- |".to_owned());
    for row in rows.iter().take(super::model::MAX_TABLE_ROWS) {
        let name = str_field(row, "name")
            .or_else(|| str_field(row, "machine"))
            .unwrap_or("?");
        let state = str_field(row, "state")
            .or_else(|| str_field(row, "status"))
            .unwrap_or("unknown");
        let paused = row
            .get("paused")
            .and_then(serde_json::Value::as_bool)
            .map_or("no", |p| if p { "yes" } else { "no" });
        out.push(format!("| `{name}` | {state} | {paused} |"));
    }
    out.join("\n")
}

fn format_claims_table(body: &serde_json::Value) -> String {
    let items = body
        .get("claims")
        .and_then(serde_json::Value::as_array)
        .or_else(|| body.as_array());
    let Some(rows) = items else {
        return "**Claims**: none".to_owned();
    };
    if rows.is_empty() {
        return "**Claims**: no active claims".to_owned();
    }
    let cap = 3 + rows.len().min(super::model::MAX_TABLE_ROWS);
    let mut out = Vec::with_capacity(cap);
    out.push(format!("**Active Claims** ({})", rows.len()));
    out.push("| Fence | Scope | Holder |".to_owned());
    out.push("| --- | --- | --- |".to_owned());
    for row in rows.iter().take(super::model::MAX_TABLE_ROWS) {
        let fence = row
            .get("fence")
            .and_then(serde_json::Value::as_u64)
            .map_or_else(|| "-".to_owned(), |f| f.to_string());
        let scope = str_field(row, "scope").unwrap_or("?");
        let holder = str_field(row, "session")
            .or_else(|| str_field(row, "holder"))
            .unwrap_or("?");
        out.push(format!("| `{fence}` | `{scope}` | `{holder}` |"));
    }
    out.join("\n")
}

fn format_work_table(body: &serde_json::Value) -> String {
    let items = body
        .get("work")
        .or_else(|| body.get("items"))
        .and_then(serde_json::Value::as_array)
        .or_else(|| body.as_array());
    let Some(rows) = items else {
        return "**Work**: empty".to_owned();
    };
    if rows.is_empty() {
        return "**Work**: queue is empty".to_owned();
    }
    let cap = 3 + rows.len().min(super::model::MAX_TABLE_ROWS);
    let mut out = Vec::with_capacity(cap);
    out.push(format!("**Work Queue** ({})", rows.len()));
    out.push("| Repo | State | Title |".to_owned());
    out.push("| --- | --- | --- |".to_owned());
    for row in rows.iter().take(super::model::MAX_TABLE_ROWS) {
        let repo = str_field(row, "repository").unwrap_or("?");
        let state = str_field(row, "state")
            .or_else(|| str_field(row, "status"))
            .unwrap_or("queued");
        let title = str_field(row, "title").unwrap_or("untitled");
        out.push(format!("| `{repo}` | {state} | {title} |"));
    }
    out.join("\n")
}

fn format_merge_train_summary(body: &serde_json::Value) -> String {
    let is_paused = body
        .get("paused")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let target = str_field(body, "target_branch").unwrap_or("dev");
    let queue_len = body
        .get("queue")
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len);
    format!("**Merge Train** (`{target}`): paused=`{is_paused}`, queued=`{queue_len}`")
}

fn format_swarms_table(body: &serde_json::Value) -> String {
    let items = body
        .get("swarms")
        .and_then(serde_json::Value::as_array)
        .or_else(|| body.as_array());
    let Some(rows) = items else {
        return "**Swarms**: none".to_owned();
    };
    if rows.is_empty() {
        return "**Swarms**: no active swarms".to_owned();
    }
    let cap = 3 + rows.len().min(super::model::MAX_TABLE_ROWS);
    let mut out = Vec::with_capacity(cap);
    out.push(format!("**Swarms** ({})", rows.len()));
    out.push("| Swarm | State |".to_owned());
    out.push("| --- | --- |".to_owned());
    for row in rows.iter().take(super::model::MAX_TABLE_ROWS) {
        let id = str_field(row, "swarm_id")
            .or_else(|| str_field(row, "id"))
            .unwrap_or("?");
        let state = str_field(row, "state").unwrap_or("active");
        out.push(format!("| `{id}` | {state} |"));
    }
    out.join("\n")
}

fn format_projects_table(body: &serde_json::Value) -> String {
    let items = body
        .get("projects")
        .and_then(serde_json::Value::as_array)
        .or_else(|| body.as_array());
    let Some(rows) = items else {
        return "**Projects**: none".to_owned();
    };
    if rows.is_empty() {
        return "**Projects**: none enrolled".to_owned();
    }
    let cap = 3 + rows.len().min(super::model::MAX_TABLE_ROWS);
    let mut out = Vec::with_capacity(cap);
    out.push(format!("**Enrolled Projects** ({})", rows.len()));
    out.push("| Repository | Mode |".to_owned());
    out.push("| --- | --- |".to_owned());
    for row in rows.iter().take(super::model::MAX_TABLE_ROWS) {
        let repo = str_field(row, "repository").unwrap_or("?");
        let mode = str_field(row, "mode").unwrap_or("observed");
        out.push(format!("| `{repo}` | {mode} |"));
    }
    out.join("\n")
}

fn format_snapshot_summary(body: &serde_json::Value) -> String {
    let machines = body
        .get("machines")
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len);
    let claims = body
        .get("claims")
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len);
    let work = body
        .get("work")
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len);
    let swarms = body
        .get("swarms")
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len);
    format!(
        "**Kiln Fleet Snapshot**: machines=`{machines}`, claims=`{claims}`, work=`{work}`, swarms=`{swarms}`"
    )
}

fn str_field<'a>(value: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(serde_json::Value::as_str)
}
