const MAX_ACTIVE_AGENT_HOSTS: usize = 4_096;

pub(in crate::cockpit) fn claim_is_open(c: &serde_json::Value) -> bool {
    match c.get("state") {
        None | Some(serde_json::Value::Null) => true,
        Some(serde_json::Value::String(s)) => s.eq_ignore_ascii_case("open"),
        Some(serde_json::Value::Object(map)) => {
            map.contains_key("open") || map.contains_key("Open")
        }
        Some(
            serde_json::Value::Bool(_) | serde_json::Value::Number(_) | serde_json::Value::Array(_),
        ) => false,
    }
}

pub(in crate::cockpit) fn count_active_agents_by_host(
    claims: Option<&[serde_json::Value]>,
) -> std::collections::BTreeMap<String, usize> {
    let mut counts = std::collections::BTreeMap::new();
    let Some(rows) = claims else {
        return counts;
    };
    for c in rows {
        if !claim_is_open(c) {
            continue;
        }
        let Some(host) = c
            .pointer("/holder/host")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let key = host.to_ascii_lowercase();
        if let Some(entry) = counts.get_mut(&key) {
            *entry = entry.saturating_add(1);
        } else if counts.len() < MAX_ACTIVE_AGENT_HOSTS {
            counts.insert(key, 1);
        }
    }
    counts
}

pub(in crate::cockpit) fn render_active_agents_section(
    claims: Option<&[serde_json::Value]>,
) -> String {
    let Some(rows) = claims else {
        return "<section class=\"card\"><div class=\"card-title\">ACTIVE AGENTS RIGHT NOW (0)</div><div class=\"muted\">Active agent telemetry unavailable.</div></section>".to_owned();
    };
    let open_claims: Vec<&serde_json::Value> =
        rows.iter().filter(|c| claim_is_open(c)).collect();
    let total_open = open_claims.len();
    if total_open == 0 {
        return "<section class=\"card\"><div class=\"card-title\">ACTIVE AGENTS RIGHT NOW (0)</div><div class=\"muted\">No active agents holding open claims.</div></section>".to_owned();
    }
    let limit = crate::cockpit::core::constants::MAX_INLINE_ROWS;
    let mut tbody = String::new();
    let mut shown = 0usize;
    for c in open_claims.iter().take(limit) {
        shown += 1;
        tbody.push_str(&render_active_agent_row(c));
    }
    let count_badge = if total_open > shown {
        format!(" <span class=\"pill\">Showing {shown} of {total_open} total</span>")
    } else {
        String::new()
    };
    format!(
        "<section class=\"card\"><div class=\"row\"><div class=\"row-head\"><div class=\"card-title\">ACTIVE AGENTS RIGHT NOW ({total_open})</div>{count_badge}</div></div><div class=\"tbl-wrap\"><table class=\"tbl\"><thead><tr><th>Host</th><th>Tool</th><th>Target</th><th>Scope</th><th>Purpose</th><th>Fence</th><th>Touched</th></tr></thead><tbody>{tbody}</tbody></table></div></section>"
    )
}

fn render_active_agent_row(c: &serde_json::Value) -> String {
    let host = c
        .pointer("/holder/host")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("-");
    let tool = c
        .pointer("/holder/tool")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("agent");
    let target = c
        .pointer("/scope/target/repository")
        .or_else(|| c.pointer("/scope/target/machine"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("-");
    let raw_scope = c
        .pointer("/scope/path/path")
        .or_else(|| c.pointer("/scope/path"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let scope = match raw_scope {
        Some("whole") => ".",
        Some(path) => path,
        None => "-",
    };
    let purpose = c
        .get("purpose")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("-");
    let fence = c
        .get("fence")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let touched = c
        .get("touched")
        .and_then(serde_json::Value::as_array)
        .map(Vec::len)
        .or_else(|| {
            c.get("touched_count")
                .and_then(serde_json::Value::as_u64)
                .and_then(|n| usize::try_from(n).ok())
        })
        .unwrap_or(0);
    format!(
        "<tr><td class=\"col-nowrap\"><strong>{}</strong></td><td class=\"col-nowrap\">{}</td><td>{}</td><td>{}</td><td class=\"muted\">{}</td><td class=\"col-nowrap\">#{fence}</td><td class=\"col-nowrap\">{touched}</td></tr>",
        crate::cockpit::core::util::escape_html(host),
        crate::cockpit::core::util::escape_html(tool),
        crate::cockpit::core::util::escape_html(target),
        crate::cockpit::core::util::escape_html(scope),
        crate::cockpit::core::util::escape_html(purpose),
    )
}
