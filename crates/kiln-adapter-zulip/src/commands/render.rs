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
        "machines" => format_table(
            body,
            TableSpec {
                keys: &["machines"],
                missing: "**Machines**: no machine list returned",
                empty: "**Machines**: none enrolled",
                title: "**Fleet Machines**",
                show_count: false,
                header: "| Machine | State | Paused |",
                separator: "| --- | --- | --- |",
            },
            |row| {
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
                format!("| `{name}` | {state} | {paused} |")
            },
        ),
        "claims" => format_table(
            body,
            TableSpec {
                keys: &["claims"],
                missing: "**Claims**: none",
                empty: "**Claims**: no active claims",
                title: "**Active Claims**",
                show_count: true,
                header: "| Fence | Scope | Holder |",
                separator: "| --- | --- | --- |",
            },
            |row| {
                let fence = row
                    .get("fence")
                    .and_then(serde_json::Value::as_u64)
                    .map_or_else(|| "-".to_owned(), |f| f.to_string());
                let scope = str_field(row, "scope").unwrap_or("?");
                let holder = str_field(row, "session")
                    .or_else(|| str_field(row, "holder"))
                    .unwrap_or("?");
                format!("| `{fence}` | `{scope}` | `{holder}` |")
            },
        ),
        "work" => format_table(
            body,
            TableSpec {
                keys: &["work", "items"],
                missing: "**Work**: empty",
                empty: "**Work**: queue is empty",
                title: "**Work Queue**",
                show_count: true,
                header: "| Repo | State | Title |",
                separator: "| --- | --- | --- |",
            },
            |row| {
                let repo = str_field(row, "repository").unwrap_or("?");
                let state = str_field(row, "state")
                    .or_else(|| str_field(row, "status"))
                    .unwrap_or("queued");
                let title = str_field(row, "title").unwrap_or("untitled");
                format!("| `{repo}` | {state} | {title} |")
            },
        ),
        "merge-train" => format_merge_train_summary(body),
        "swarms" => format_table(
            body,
            TableSpec {
                keys: &["swarms"],
                missing: "**Swarms**: none",
                empty: "**Swarms**: no active swarms",
                title: "**Swarms**",
                show_count: true,
                header: "| Swarm | State |",
                separator: "| --- | --- |",
            },
            |row| {
                let id = str_field(row, "swarm_id")
                    .or_else(|| str_field(row, "id"))
                    .unwrap_or("?");
                let state = str_field(row, "state").unwrap_or("active");
                format!("| `{id}` | {state} |")
            },
        ),
        "projects" => format_table(
            body,
            TableSpec {
                keys: &["projects"],
                missing: "**Projects**: none",
                empty: "**Projects**: none enrolled",
                title: "**Enrolled Projects**",
                show_count: true,
                header: "| Repository | Mode |",
                separator: "| --- | --- |",
            },
            |row| {
                let repo = str_field(row, "repository").unwrap_or("?");
                let mode = str_field(row, "mode").unwrap_or("observed");
                format!("| `{repo}` | {mode} |")
            },
        ),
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

struct TableSpec {
    keys: &'static [&'static str],
    missing: &'static str,
    empty: &'static str,
    title: &'static str,
    show_count: bool,
    header: &'static str,
    separator: &'static str,
}

fn format_table(
    body: &serde_json::Value,
    spec: TableSpec,
    format_row: impl Fn(&serde_json::Value) -> String,
) -> String {
    let items = spec
        .keys
        .iter()
        .find_map(|key| body.get(*key))
        .and_then(serde_json::Value::as_array)
        .or_else(|| body.as_array());
    let Some(rows) = items else {
        return spec.missing.to_owned();
    };
    if rows.is_empty() {
        return spec.empty.to_owned();
    }
    let cap = 3 + rows.len().min(super::model::MAX_TABLE_ROWS);
    let mut out = Vec::with_capacity(cap);
    if spec.show_count {
        out.push(format!("{} ({})", spec.title, rows.len()));
    } else {
        out.push(spec.title.to_owned());
    }
    out.push(spec.header.to_owned());
    out.push(spec.separator.to_owned());
    for row in rows.iter().take(super::model::MAX_TABLE_ROWS) {
        out.push(format_row(row));
    }
    out.join("\n")
}

fn format_merge_train_summary(body: &serde_json::Value) -> String {
    let is_paused = body
        .get("paused")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let target = str_field(body, "target_branch").unwrap_or("dev");
    let queue_len = array_len(body, "queue");
    format!("**Merge Train** (`{target}`): paused=`{is_paused}`, queued=`{queue_len}`")
}

fn format_snapshot_summary(body: &serde_json::Value) -> String {
    let machines = array_len(body, "machines");
    let claims = array_len(body, "claims");
    let work = array_len(body, "work");
    let swarms = array_len(body, "swarms");
    format!(
        "**Kiln Fleet Snapshot**: machines=`{machines}`, claims=`{claims}`, work=`{work}`, swarms=`{swarms}`"
    )
}

fn array_len(body: &serde_json::Value, key: &str) -> usize {
    body.get(key)
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len)
}

fn str_field<'a>(value: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(serde_json::Value::as_str)
}
