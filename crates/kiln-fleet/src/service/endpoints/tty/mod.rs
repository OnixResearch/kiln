//! Herdr connection, terminal window inventory, capture, control, and floor-lease endpoints.

pub(in crate::gateway) mod floor;
pub(in crate::gateway) mod grab;
pub(in crate::gateway) mod input;
pub(in crate::gateway) mod links;
pub(in crate::gateway) mod listing;

pub(in crate::gateway) fn parse_optional_connection_query(
    query: Option<&str>,
) -> Result<Option<String>, crate::gateway::core::ReplyErr> {
    let Some(raw) = query else {
        return Ok(None);
    };
    if raw.is_empty() {
        return Err(crate::gateway::core::err_reply(
            400,
            "fleet_query",
            "query must not be empty",
        ));
    }
    let mut connection: Option<String> = None;
    for pair in raw.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            return Err(crate::gateway::core::err_reply(
                400,
                "fleet_query",
                "malformed query parameter",
            ));
        };
        if key == "connection" && connection.is_none() {
            let parsed = kiln_fleet_core::wire_types::HcConnectionId::parse(value)
                .map_err(|msg| crate::gateway::core::err_reply(400, "fleet_query", msg))?;
            connection = Some(parsed.into_inner());
        } else {
            return Err(crate::gateway::core::err_reply(
                400,
                "fleet_query",
                format!("duplicate or unknown query parameter `{key}`"),
            ));
        }
    }
    Ok(connection)
}

fn parse_pane_history_value(value: &str) -> Result<u32, crate::gateway::core::ReplyErr> {
    let parsed = value.parse::<u32>().map_err(|_| {
        crate::gateway::core::err_reply(400, "fleet_query", "history must be an unsigned integer")
    })?;
    if parsed > crate::pane_hub::PANE_STREAM_MAX_HISTORY {
        return Err(crate::gateway::core::err_reply(
            400,
            "fleet_query",
            format!(
                "history must be within 0..={}",
                crate::pane_hub::PANE_STREAM_MAX_HISTORY
            ),
        ));
    }
    Ok(parsed)
}

pub(in crate::gateway) fn parse_pane_stream_query(
    query: Option<&str>,
) -> Result<(u32, Option<String>), crate::gateway::core::ReplyErr> {
    let mut history = crate::pane_hub::PANE_STREAM_DEFAULT_HISTORY;
    let mut connection: Option<String> = None;
    let Some(raw) = query else {
        return Ok((history, connection));
    };
    let mut has_seen_history = false;
    let mut has_seen_observe = false;
    for pair in raw.split('&').filter(|part| !part.is_empty()) {
        let Some((key, value)) = pair.split_once('=') else {
            return Err(crate::gateway::core::err_reply(
                400,
                "fleet_query",
                "malformed query parameter",
            ));
        };
        match key {
            "history" if !has_seen_history => {
                has_seen_history = true;
                history = parse_pane_history_value(value)?;
            }
            "observe" if !has_seen_observe => {
                has_seen_observe = true;
                if value != "true" && value != "false" {
                    return Err(crate::gateway::core::err_reply(
                        400,
                        "fleet_query",
                        "observe must be true or false",
                    ));
                }
            }
            "connection" if connection.is_none() => {
                let parsed = kiln_fleet_core::wire_types::HcConnectionId::parse(value)
                    .map_err(|msg| crate::gateway::core::err_reply(400, "fleet_query", msg))?;
                connection = Some(parsed.into_inner());
            }
            _ => {
                return Err(crate::gateway::core::err_reply(
                    400,
                    "fleet_query",
                    format!("duplicate or unknown query parameter `{key}`"),
                ));
            }
        }
    }
    Ok((history, connection))
}
