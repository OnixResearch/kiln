//! Swarm board query parsing, read, and post endpoints.

/// Maximum sequence numbers accepted in a single `seqs=...` board query.
const MAX_BOARD_QUERY_SEQS: usize = 4_096;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SwarmPostBody {
    sender: String,
    kind: kiln_fleet_core::BoardPostKind,
    #[serde(default = "crate::runtime::default_empty_vec")]
    mentions: Vec<kiln_fleet_core::MentionTarget>,
    body: String,
    #[serde(default = "crate::runtime::default_none")]
    in_reply_to: Option<u64>,
    #[serde(default = "crate::runtime::default_none")]
    candidate_commit: Option<String>,
}

struct BoardQuery {
    since: Option<u64>,
    limit: Option<usize>,
    seqs: Option<Vec<u64>>,
    member: Option<String>,
}

fn parse_board_seqs(value: &str) -> Result<Vec<u64>, crate::gateway::core::ReplyErr> {
    let token_count = value.split(',').filter(|token| !token.is_empty()).count();
    if token_count > MAX_BOARD_QUERY_SEQS {
        return Err(crate::gateway::core::err_reply(
            400,
            "fleet_query",
            "seqs exceeds maximum query count",
        ));
    }
    let mut parsed = Vec::with_capacity(token_count);
    for token in value.split(',').filter(|token| !token.is_empty()) {
        let seq = token.parse::<u64>().map_err(|_| {
            crate::gateway::core::err_reply(
                400,
                "fleet_query",
                "seqs must be comma-separated integers",
            )
        })?;
        parsed.push(seq);
    }
    Ok(parsed)
}

fn parse_board_query(query: Option<&str>) -> Result<BoardQuery, crate::gateway::core::ReplyErr> {
    let mut parsed = BoardQuery {
        since: None,
        limit: None,
        seqs: None,
        member: None,
    };
    let Some(raw) = query.filter(|text| !text.is_empty()) else {
        return Ok(parsed);
    };
    for pair in raw.split('&') {
        let (key, value) = pair.split_once('=').ok_or_else(|| {
            crate::gateway::core::err_reply(400, "fleet_query", "malformed query parameter")
        })?;
        match key {
            "since" => {
                parsed.since = Some(value.parse::<u64>().map_err(|_| {
                    crate::gateway::core::err_reply(
                        400,
                        "fleet_query",
                        "since must be a non-negative integer",
                    )
                })?);
            }
            "limit" => {
                parsed.limit = Some(value.parse::<usize>().map_err(|_| {
                    crate::gateway::core::err_reply(
                        400,
                        "fleet_query",
                        "limit must be a positive integer",
                    )
                })?);
            }
            "seqs" => {
                parsed.seqs = Some(parse_board_seqs(value)?);
            }
            "member" => {
                if value.is_empty() {
                    return Err(crate::gateway::core::err_reply(
                        400,
                        "fleet_query",
                        "member must not be empty",
                    ));
                }
                parsed.member = Some(value.to_owned());
            }
            _ => {
                return Err(crate::gateway::core::err_reply(
                    400,
                    "fleet_query",
                    "unknown query parameter on board route",
                ));
            }
        }
    }
    Ok(parsed)
}

impl crate::gateway::core::Service {
    // r[impl kiln.fleet.swarm.surface] r[impl kiln.fleet.swarm.model]
    pub(in crate::gateway) fn read_swarm_board(
        &self,
        id: &str,
        query: Option<&str>,
    ) -> crate::gateway::core::Handled {
        let identity = crate::gateway::core::diag::path_identity(id)?;
        let params = parse_board_query(query)?;
        let mut pool = self.open("GET /v1/swarms/{id}/board")?;
        let result = crate::gateway::core::checked_out_mut(&mut pool)?
            .fleet_swarm_read_board(
                &identity,
                params.member.as_deref(),
                params.since,
                params.seqs.as_deref(),
                params.limit,
            )
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(200, serde_json::json!(result)))
    }

    // r[impl kiln.fleet.swarm.surface] r[impl kiln.fleet.swarm.model]
    pub(in crate::gateway) fn post_swarm_board(
        &self,
        machine: &str,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let identity = crate::gateway::core::diag::path_identity(id)?;
        let body: SwarmPostBody = crate::gateway::core::diag::parse_body(body)?;
        let mut pool = self.open("POST /v1/swarms/{id}/board")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        crate::gateway::coord::check_member_host(
            self,
            implementer,
            machine,
            &identity,
            &body.sender,
        )?;
        let post = implementer
            .fleet_swarm_post(
                &identity,
                &body.sender,
                body.kind,
                body.mentions,
                body.body,
                body.in_reply_to,
                body.candidate_commit,
                now_ms,
            )
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(
            201,
            serde_json::json!({ "post": post }),
        ))
    }
}
