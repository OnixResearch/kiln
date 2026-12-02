//! Imperative readers, SSE digest summary, and HTTP handler for attention inbox.

const MAX_FLEET_ATTEMPT_HINTS: usize = 2_048;

#[derive(serde::Deserialize)]
struct DecisionsEnvelope {
    decisions: Vec<kiln_core::fleet::Decision>,
}

#[derive(serde::Deserialize)]
struct ClaimsWithForeignEnvelope {
    claims: Vec<kiln_core::fleet::FleetClaim>,
    #[serde(default = "Vec::new")]
    foreign_claims: Vec<super::data::ForeignClaimView>,
}

#[derive(serde::Deserialize)]
struct AttemptsEnvelope {
    #[serde(default = "Vec::new")]
    attempts: Vec<serde_json::Value>,
}

fn empty_fleet_input(is_configured: bool, error: Option<&str>) -> super::data::FleetAttentionInput {
    super::data::FleetAttentionInput {
        health: super::data::SourceHealth {
            is_configured,
            is_available: false,
            error: error.map(str::to_owned),
        },
        decisions: Vec::new(),
        claims: Vec::new(),
        foreign_claims: Vec::new(),
        attempt_hints: std::collections::BTreeMap::new(),
    }
}

fn unavailable_fleet_input() -> super::data::FleetAttentionInput {
    empty_fleet_input(true, Some("fleet_unavailable"))
}

fn unconfigured_fleet_input() -> super::data::FleetAttentionInput {
    empty_fleet_input(false, None)
}

fn read_impl_attention(database: Option<&std::path::Path>) -> super::data::ImplAttentionInput {
    let Some(path) = database else {
        return super::data::ImplAttentionInput {
            health: super::data::SourceHealth {
                is_configured: false,
                is_available: false,
                error: None,
            },
            snapshot: None,
        };
    };
    let snapshot = kiln_implementer::observation::ImplementationObservation::open(path)
        .and_then(|observation| observation.snapshot());
    match snapshot {
        Ok(snapshot) => super::data::ImplAttentionInput {
            health: super::data::SourceHealth {
                is_configured: true,
                is_available: true,
                error: None,
            },
            snapshot: Some(snapshot),
        },
        Err(_) => super::data::ImplAttentionInput {
            health: super::data::SourceHealth {
                is_configured: true,
                is_available: false,
                error: Some("implementation_work_unavailable".into()),
            },
            snapshot: None,
        },
    }
}

fn parse_attempt_hints(
    attempts_bytes: Option<&[u8]>,
) -> std::collections::BTreeMap<String, super::data::FleetAttemptHint> {
    let mut attempt_hints = std::collections::BTreeMap::new();
    let Some(bytes) = attempts_bytes else {
        return attempt_hints;
    };
    let Ok(env) = serde_json::from_slice::<AttemptsEnvelope>(bytes) else {
        return attempt_hints;
    };
    for row in env.attempts {
        if attempt_hints.len() >= MAX_FLEET_ATTEMPT_HINTS {
            break;
        }
        let Some(attempt) = row.get("attempt").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let machine = row
            .pointer("/session/machine")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        let session_state = row
            .pointer("/session/state")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        attempt_hints.insert(
            attempt.to_owned(),
            super::data::FleetAttemptHint {
                machine,
                session_state,
            },
        );
    }
    attempt_hints
}

fn parse_fleet_data(
    claims_bytes: Option<&[u8]>,
    decisions_bytes: Option<&[u8]>,
    attempts_bytes: Option<&[u8]>,
) -> Result<super::data::FleetAttentionInput, ()> {
    let claims_env: ClaimsWithForeignEnvelope =
        serde_json::from_slice(claims_bytes.ok_or(())?).map_err(|_| ())?;
    let decisions_env: DecisionsEnvelope =
        serde_json::from_slice(decisions_bytes.ok_or(())?).map_err(|_| ())?;
    let attempt_hints = parse_attempt_hints(attempts_bytes);
    Ok(super::data::FleetAttentionInput {
        health: super::data::SourceHealth {
            is_configured: true,
            is_available: true,
            error: None,
        },
        decisions: decisions_env.decisions,
        claims: claims_env.claims,
        foreign_claims: claims_env.foreign_claims,
        attempt_hints,
    })
}

fn fleet_from_cache(
    cached: Option<&crate::server::CachedFleetData>,
) -> super::data::FleetAttentionInput {
    let Some(cached) = cached else {
        return unconfigured_fleet_input();
    };
    if !cached.available {
        return unavailable_fleet_input();
    }
    parse_fleet_data(
        cached.claims_bytes.as_deref().map(Vec::as_slice),
        cached.decisions_bytes.as_deref().map(Vec::as_slice),
        cached.attempts_bytes.as_deref().map(Vec::as_slice),
    )
    .unwrap_or_else(|()| unavailable_fleet_input())
}

fn read_fleet_attention(context: &crate::server::Context<'_>) -> super::data::FleetAttentionInput {
    let Some(client) = context.fleet else {
        return unconfigured_fleet_input();
    };
    if let Some(cached) = context.events.and_then(|hub| hub.cached_fleet_attention()) {
        return fleet_from_cache(Some(&cached));
    }
    let claims_reply = match client.call("GET", "/v1/claims?include=foreign,expired", None) {
        Ok(reply) if (200..300).contains(&reply.status) => reply,
        Ok(reply) if matches!(reply.status, 400 | 404) => {
            let Ok(fallback) = client.call("GET", "/v1/claims", None) else {
                return unavailable_fleet_input();
            };
            if !(200..300).contains(&fallback.status) {
                return unavailable_fleet_input();
            }
            fallback
        }
        _ => return unavailable_fleet_input(),
    };
    let Ok(decisions_reply) = client.call("GET", "/v1/decisions", None) else {
        return unavailable_fleet_input();
    };
    if !(200..300).contains(&decisions_reply.status) {
        return unavailable_fleet_input();
    }
    let attempts_bytes = client
        .call("GET", "/v1/attempts", None)
        .ok()
        .filter(|reply| (200..300).contains(&reply.status))
        .map(|reply| reply.body);
    parse_fleet_data(
        Some(&claims_reply.body),
        Some(&decisions_reply.body),
        attempts_bytes.as_deref(),
    )
    .unwrap_or_else(|()| unavailable_fleet_input())
}

pub(crate) fn attention_summary_for_event(
    now_ms: u64,
    ci_runs: Vec<crate::engine::model::RunView>,
    ci_repositories: Vec<String>,
    implementation_work: Option<&std::path::Path>,
    fleet_cached: Option<&crate::server::CachedFleetData>,
) -> Option<(String, Vec<u8>)> {
    let ci = super::data::CiAttentionInput {
        health: super::data::SourceHealth {
            is_configured: true,
            is_available: true,
            error: None,
        },
        runs: ci_runs,
        repositories: ci_repositories,
    };
    let impl_work = read_impl_attention(implementation_work);
    let fleet = fleet_from_cache(fleet_cached);
    let projection = super::merge::assemble_attention(now_ms, ci, impl_work, fleet);
    let ids: Vec<&str> = projection
        .items
        .iter()
        .map(|item| item.id.as_str())
        .collect();
    let digest_input = serde_json::to_vec(&(&ids, &projection.counts, &projection.sources)).ok()?;
    let digest = blake3::hash(&digest_input).to_hex().to_string();
    let payload = serde_json::to_vec(&serde_json::json!({
        "invalidated": true,
        "total": projection.total,
        "digest": digest,
        "counts": projection.counts,
        "sources": projection.sources,
    }))
    .ok()?;
    Some((digest, payload))
}

// r[impl kiln.implementation.campaign.unified_attention_and_recovery]
pub(crate) fn attention_response(
    request: &crate::server::Request,
    context: &crate::server::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    if principal.role == crate::engine::Role::Worker {
        return crate::server::error_response(403, "attention_forbidden");
    }
    if request.method != "GET" {
        return crate::server::error_response(405, "attention_read_only");
    }
    if request.target != "/api/implementation/attention" || !request.body.is_empty() {
        return crate::server::error_response(400, "attention_query_invalid");
    }
    let Ok(now_ms) = crate::engine::host_time_ms() else {
        return crate::server::error_response(503, "clock_unavailable");
    };
    let ci = match context.engine.lock() {
        Ok(engine) => super::data::CiAttentionInput {
            health: super::data::SourceHealth {
                is_configured: true,
                is_available: true,
                error: None,
            },
            runs: engine.attention_runs(),
            repositories: engine.project_repositories(),
        },
        Err(_) => super::data::CiAttentionInput {
            health: super::data::SourceHealth {
                is_configured: true,
                is_available: false,
                error: Some("ci_engine_unavailable".into()),
            },
            runs: Vec::new(),
            repositories: Vec::new(),
        },
    };
    let impl_work = read_impl_attention(context.implementation_work);
    let fleet = read_fleet_attention(context);
    let projection = super::merge::assemble_attention(now_ms, ci, impl_work, fleet);
    match serde_json::to_vec(&projection) {
        Ok(body) if body.len() <= super::super::MAXIMUM_RESPONSE_BYTES => {
            crate::engine::ApiResponse {
                status: 200,
                content_type: "application/json",
                body,
                download_name: None,
                headers: Vec::new(),
            }
        }
        _ => crate::server::error_response(503, "attention_projection_byte_bound"),
    }
}
