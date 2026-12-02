//! State version long-poll endpoint and shared watch/version query parsing.

const OBSERVATION_VERSION_HEX_LEN: usize = 64;

struct VersionQuery<'a> {
    after: Option<&'a str>,
    wait_ms: u64,
}

pub(super) struct WatchQuery {
    pub(super) since_rv: u64,
    pub(super) is_sse_format: bool,
    pub(super) wait_ms: u64,
    pub(super) repo_filter: Option<String>,
}

impl crate::gateway::core::Service {
    pub(in crate::gateway) fn state_version(
        &self,
        machine: &str,
        query: Option<&str>,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let parsed = parse_version_query(query)?;
        let deadline_ms = (parsed.wait_ms > 0)
            .then(|| crate::runtime::now_monotonic_ms().saturating_add(parsed.wait_ms));
        let version = self.poll_state_version(parsed.after, deadline_ms)?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "machine": self.config.machine,
                "peer": machine,
                "version": version,
                "observed_ms": now_ms,
            }),
        ))
    }

    fn poll_state_version(
        &self,
        after: Option<&str>,
        deadline_ms: Option<u64>,
    ) -> Result<String, crate::gateway::core::ReplyErr> {
        let mut latest = String::new();
        for _ in 0..crate::gateway::core::MAX_WATCH_WAIT_SPINS {
            let epoch = self.watch_epoch();
            let mut pool = self.open("GET /v1/version")?;
            let current = crate::gateway::core::checked_out_mut(&mut pool)?
                .fleet_observation_version()
                .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
            if let (Some(expected), Some(deadline)) = (after, deadline_ms)
                && current == expected
                && self.wait_watch_change(epoch, deadline).is_some()
            {
                latest = current;
                continue;
            }
            return Ok(current);
        }
        Ok(latest)
    }
}

fn parse_version_query(
    query: Option<&str>,
) -> Result<VersionQuery<'_>, crate::gateway::core::ReplyErr> {
    let mut after: Option<&str> = None;
    let mut wait_ms: u64 = 0;
    let Some(raw) = query else {
        return Ok(VersionQuery { after, wait_ms });
    };
    for pair in raw.split('&').filter(|part| !part.is_empty()) {
        let (key, val) = pair.split_once('=').ok_or_else(|| {
            crate::gateway::core::err_reply(
                400,
                "fleet_query",
                "version query must be key=value pairs",
            )
        })?;
        match key {
            "after" => {
                if val.len() != OBSERVATION_VERSION_HEX_LEN
                    || !val
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                {
                    return Err(crate::gateway::core::err_reply(
                        400,
                        "fleet_query",
                        "after must be a 64-character lowercase hex version",
                    ));
                }
                after = Some(val);
            }
            "wait_ms" => wait_ms = parse_bounded_wait_ms(val)?,
            _ => {
                return Err(crate::gateway::core::err_reply(
                    400,
                    "fleet_query",
                    "version accepts only after and wait_ms parameters",
                ));
            }
        }
    }
    Ok(VersionQuery { after, wait_ms })
}

pub(super) fn parse_watch_query(
    query: Option<&str>,
) -> Result<WatchQuery, crate::gateway::core::ReplyErr> {
    let mut since_rv: u64 = 0;
    let mut is_sse_format = false;
    let mut wait_ms: u64 = 0;
    let mut repo_filter: Option<String> = None;
    let Some(raw) = query else {
        return Ok(WatchQuery {
            since_rv,
            is_sse_format,
            wait_ms,
            repo_filter,
        });
    };
    for pair in raw.split('&').filter(|part| !part.is_empty()) {
        let (key, val) = pair.split_once('=').ok_or_else(|| {
            crate::gateway::core::err_reply(
                400,
                "fleet_query",
                "watch query must be key=value pairs",
            )
        })?;
        match key {
            "since" => {
                since_rv = val.parse::<u64>().map_err(|_| {
                    crate::gateway::core::err_reply(
                        400,
                        "fleet_query",
                        "since must be an unsigned integer",
                    )
                })?;
            }
            "format" => match val {
                "sse" => is_sse_format = true,
                "json" => is_sse_format = false,
                _ => {
                    return Err(crate::gateway::core::err_reply(
                        400,
                        "fleet_query",
                        "format must be json or sse",
                    ));
                }
            },
            "wait_ms" => wait_ms = parse_bounded_wait_ms(val)?,
            "repo" if repo_filter.is_none() => {
                repo_filter = Some(crate::gateway::core::diag::decode_query_repo(val)?);
            }
            _ => {
                return Err(crate::gateway::core::err_reply(
                    400,
                    "fleet_query",
                    "watch accepts only since, format, wait_ms, and repo parameters",
                ));
            }
        }
    }
    Ok(WatchQuery {
        since_rv,
        is_sse_format,
        wait_ms,
        repo_filter,
    })
}

fn parse_bounded_wait_ms(raw: &str) -> Result<u64, crate::gateway::core::ReplyErr> {
    let parsed = raw.parse::<u64>().map_err(|_| {
        crate::gateway::core::err_reply(400, "fleet_query", "wait_ms must be an unsigned integer")
    })?;
    if parsed > crate::gateway::core::MAX_WATCH_WAIT_MS {
        return Err(crate::gateway::core::err_reply(
            400,
            "fleet_query",
            format!(
                "wait_ms must be at most {}",
                crate::gateway::core::MAX_WATCH_WAIT_MS
            ),
        ));
    }
    Ok(parsed)
}
