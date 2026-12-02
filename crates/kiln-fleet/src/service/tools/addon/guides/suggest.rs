//! MCP `completion/complete` suggestions for prompt arguments and URI template parameters.

pub(super) fn values(params: &serde_json::Value) -> Result<serde_json::Value, String> {
    let arg_name = params
        .pointer("/argument/name")
        .and_then(serde_json::Value::as_str)
        .ok_or("completion/complete needs argument.name")?;
    let prefix = params
        .pointer("/argument/value")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();

    let matches: Vec<&str> = candidates_for(arg_name)
        .iter()
        .copied()
        .filter(|item| item.to_ascii_lowercase().starts_with(&prefix))
        .collect();

    Ok(serde_json::json!({
        "completion": {
            "values": matches,
            "total": matches.len(),
            "hasMore": false,
        }
    }))
}

fn candidates_for(arg_name: &str) -> &'static [&'static str] {
    match arg_name {
        "agent_kind" => &["omp", "claude", "codex", "agy"],
        "partition" => &["batch", "compute"],
        "mode" => &["dispatchable", "observe_only", "paused"],
        "kind" => &["split", "move", "guest-move"],
        "artifact" => &["proposal", "design", "tasks"],
        "format" => &["json", "dot", "mermaid"],
        "action" => &["add", "remove"],
        "level" => &[
            "debug",
            "info",
            "notice",
            "warning",
            "error",
            "critical",
            "alert",
            "emergency",
        ],
        "machine" | "name" => &["britton-desktop", "aspen1", "aspen3"],
        "repository" => &[
            "onixresearch/kiln",
            "onixcomputer/onix-core",
            "brittonr/aspen",
            "onixresearch/cairn",
            "onixresearch/lattice",
            "onixresearch/mantle",
            "onixresearch/noble-lang",
        ],
        _ => &[],
    }
}
