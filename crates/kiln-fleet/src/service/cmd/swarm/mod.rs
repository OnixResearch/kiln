//! Swarm subcommand routing.

mod board;
mod manage;
mod ops;

// r[impl kiln.fleet.swarm.surface]
pub(super) fn handle(arguments: &[String]) -> Result<i32, super::args::Usage> {
    let Some((sub, rest)) = arguments.split_first() else {
        return Err(super::args::Usage("swarm requires a subcommand".into()));
    };
    match sub.as_str() {
        "list" => manage::list(rest),
        "status" => manage::status(rest),
        "create" => manage::create(rest),
        "spawn" => manage::spawn(rest),
        "member-state" => manage::member_state(rest),
        "post" => board::post_entry(rest),
        "read" => board::read_entries(rest),
        "verdict" => ops::verdict(rest),
        "watchdog" => ops::watchdog(rest),
        "failover" => ops::failover(rest),
        "graph" => ops::graph(rest),
        other => Err(super::args::Usage(format!(
            "unknown swarm subcommand {other}"
        ))),
    }
}

pub(super) fn insert_opt_strings(
    body: &mut serde_json::Value,
    parsed: &super::args::Flags,
    fields: &[(&str, &str)],
) {
    if let Some(object) = body.as_object_mut() {
        for &(flag, key) in fields {
            if let Some(value) = parsed.get(flag) {
                object.insert((*key).into(), serde_json::json!(value));
            }
        }
    }
}

pub(super) fn build_body(
    parsed: &super::args::Flags,
    required: &[(&str, &str)],
    optional: &[(&str, &str)],
) -> Result<serde_json::Value, super::args::Usage> {
    let mut object = serde_json::Map::new();
    for &(flag, key) in required {
        object.insert(
            key.into(),
            serde_json::json!(super::args::required(parsed, flag)?),
        );
    }
    let mut body = serde_json::Value::Object(object);
    insert_opt_strings(&mut body, parsed, optional);
    Ok(body)
}

pub(super) fn post_swarm(
    parsed: &super::args::Flags,
    suffix: &str,
    body: serde_json::Value,
) -> Result<i32, super::args::Usage> {
    let path = format!(
        "/v1/swarms/{}/{suffix}",
        super::args::identity(parsed, "--swarm")?
    );
    super::transport::call(parsed, "POST", path, Some(body))
}
