//! Live status reporting and dashboard rendering.

pub(super) mod monitor;
pub(super) mod rollout_follow;

fn array_len(value: &serde_json::Value, pointer: &str) -> usize {
    value
        .pointer(pointer)
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len)
}

fn open_decisions(value: &serde_json::Value) -> usize {
    value
        .pointer("/decisions")
        .and_then(serde_json::Value::as_array)
        .map_or(0, |rows| {
            rows.iter()
                .filter(|row| {
                    row.get("answer").is_none_or(serde_json::Value::is_null)
                        && row.get("closed_ms").is_none_or(serde_json::Value::is_null)
                })
                .count()
        })
}

fn counts(snapshot: &serde_json::Value) -> (usize, u64, usize, usize) {
    let ready = snapshot
        .pointer("/work/ready_unclaimed")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    (
        array_len(snapshot, "/claims/claims"),
        ready,
        array_len(snapshot, "/attempts/attempts"),
        open_decisions(snapshot),
    )
}

pub(super) fn status(flags: &super::args::Flags) -> Result<i32, super::args::Usage> {
    let client = super::transport::server(flags)?;
    let format = flags.get("--format").map_or("json", String::as_str);
    if !matches!(format, "json" | "waybar" | "tmux") {
        return Err(super::args::Usage(
            "--format must be json, waybar or tmux".into(),
        ));
    }
    let snapshot = super::transport::overview(&client).map_err(super::args::Usage)?;
    let (claims, ready, attempts, decisions) = counts(&snapshot);
    let machine = snapshot
        .pointer("/health/machine")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown");
    match format {
        "waybar" => println!(
            "{}",
            serde_json::json!({
                "text": format!("Fleet C{claims} R{ready} A{attempts} D{decisions}"),
                "alt": "fleet",
                "class": if decisions > 0 { "fleet-attention" } else { "fleet" },
                "tooltip": format!("{machine}: {claims} claims, {ready} ready work, {attempts} attempts, {decisions} open decisions"),
            })
        ),
        "tmux" => println!("Fleet C:{claims} R:{ready} A:{attempts} D:{decisions}"),
        _ => println!(
            "{}",
            serde_json::json!({
                "machine": machine,
                "claims": claims,
                "ready_work": ready,
                "attempts": attempts,
                "open_decisions": decisions,
            })
        ),
    }
    Ok(super::EXIT_OK)
}

fn scope_label(scope: &serde_json::Value) -> String {
    let target = scope
        .pointer("/target/repository")
        .or_else(|| scope.pointer("/target/machine"))
        .or_else(|| scope.get("target"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("?");
    let path = scope
        .pointer("/path/path")
        .or_else(|| scope.get("path"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("whole");
    if path == "whole" {
        target.to_owned()
    } else {
        format!("{target} {path}")
    }
}

fn value_label(value: &serde_json::Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

pub(super) fn dashboard(snapshot: &serde_json::Value) -> String {
    let (claims, ready, attempts, decisions) = counts(snapshot);
    let machine = snapshot
        .pointer("/health/machine")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown");
    let mut text = format!(
        "Fleet {machine}\nclaims {claims}  ready {ready}  attempts {attempts}  open decisions {decisions}\n\nClaims\n"
    );
    if let Some(rows) = snapshot
        .pointer("/claims/claims")
        .and_then(serde_json::Value::as_array)
    {
        for row in rows {
            let identity = row
                .get("identity")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let holder = row
                .pointer("/holder/tool")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("?");
            let purpose = row
                .get("purpose")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            text.push_str(&format!(
                "  {}  {:<40} {}  {}\n",
                identity.chars().take(12).collect::<String>(),
                scope_label(row.get("scope").unwrap_or(&serde_json::Value::Null)),
                holder,
                purpose.chars().take(60).collect::<String>(),
            ));
        }
    }
    text.push_str("\nAttempts\n");
    if let Some(rows) = snapshot
        .pointer("/attempts/attempts")
        .and_then(serde_json::Value::as_array)
    {
        for row in rows {
            let identity = row
                .get("attempt")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let state = row.get("state").cloned().unwrap_or(serde_json::Value::Null);
            let repository = row
                .get("repository")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            text.push_str(&format!(
                "  {}  {:<24} {}\n",
                identity.chars().take(12).collect::<String>(),
                value_label(&state).chars().take(24).collect::<String>(),
                repository,
            ));
        }
    }
    text
}
