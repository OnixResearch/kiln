//! Live, foreign, and expired fleet claim listing handler (`GET /v1/claims`).

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ClaimsStateFilter {
    Live,
    Expired,
    All,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct ClaimsListQuery {
    include: crate::controls::ClaimsInclude,
    state: Option<ClaimsStateFilter>,
    limit: Option<usize>,
    cursor: Option<usize>,
}

impl crate::gateway::core::Service {
    // r[impl kiln.fleet.live_pane_and_machine_census]
    // r[impl kiln.storage.snapshot_slim_pagination]
    pub(in crate::gateway) fn list_claims(
        &self,
        query: Option<&str>,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let parsed = parse_claims_list_query(query)?;
        let mut pool = self.open("GET /v1/claims")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let head_rv = implementer
            .fleet_head_rv()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let state = implementer
            .fleet_state()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;

        let mut payload = if parsed.state.is_none()
            && parsed.limit.is_none()
            && parsed.cursor.is_none()
        {
            let claims: Vec<serde_json::Value> =
                state.claims.live(now_ms).map(project_claim_json).collect();
            let mut body = serde_json::json!({ "claims": claims });
            if parsed.include.expired {
                let (expired_claims, is_expired_truncated) =
                    crate::controls::select_expired_claims(
                        &state.claims.claims,
                        now_ms,
                        crate::controls::MAX_EXPIRED_CLAIMS,
                    );
                let expired_projected: Vec<serde_json::Value> =
                    expired_claims.iter().map(project_claim_json).collect();
                if let Some(obj) = body.as_object_mut() {
                    obj.insert(
                        "expired_claims".to_owned(),
                        serde_json::Value::Array(expired_projected),
                    );
                    obj.insert(
                        "expired_truncated".to_owned(),
                        serde_json::json!(is_expired_truncated),
                    );
                }
            }
            body
        } else {
            build_paginated_claims_payload(&state, parsed, now_ms)
        };

        if parsed.include.foreign {
            let (foreign_claims, foreign_mirror) = self.project_foreign_mirror(now_ms);
            if let Some(obj) = payload.as_object_mut() {
                obj.insert(
                    "foreign_claims".to_owned(),
                    serde_json::Value::Array(foreign_claims),
                );
                obj.insert("foreign_mirror".to_owned(), foreign_mirror);
            }
        }
        let etag = crate::gateway::core::diag::compute_json_etag("rv", head_rv, &payload);
        Ok(crate::http::Response::new(200, payload).with_etag(etag))
    }

    fn project_foreign_mirror(&self, now_ms: u64) -> (Vec<serde_json::Value>, serde_json::Value) {
        match &self.swarm {
            Some(swarm) => match swarm.foreign(now_ms) {
                Ok(rows) => (
                    rows.iter()
                        .map(|claim| crate::controls::project_foreign_claim(claim, now_ms))
                        .collect::<Vec<_>>(),
                    serde_json::json!({
                        "configured": true,
                        "status": "ok",
                        "error": null,
                    }),
                ),
                Err(error) => (
                    Vec::new(),
                    serde_json::json!({
                        "configured": true,
                        "status": "unavailable",
                        "error": error,
                    }),
                ),
            },
            None => (
                Vec::new(),
                serde_json::json!({
                    "configured": false,
                    "status": "unconfigured",
                    "error": null,
                }),
            ),
        }
    }
}

fn build_paginated_claims_payload(
    state: &kiln_implementer::FleetState,
    parsed: ClaimsListQuery,
    now_ms: u64,
) -> serde_json::Value {
    let all_items: Vec<kiln_fleet_core::FleetClaim> = match parsed.state {
        Some(ClaimsStateFilter::Expired) => {
            crate::controls::select_expired_claims(&state.claims.claims, now_ms, usize::MAX).0
        }
        Some(ClaimsStateFilter::All) => {
            let mut items: Vec<_> = state.claims.live(now_ms).cloned().collect();
            items.extend(
                crate::controls::select_expired_claims(&state.claims.claims, now_ms, usize::MAX).0,
            );
            items
        }
        Some(ClaimsStateFilter::Live) | None => state.claims.live(now_ms).cloned().collect(),
    };
    let total = all_items.len();
    let offset = parsed.cursor.unwrap_or(0).min(total);
    let limit = parsed
        .limit
        .unwrap_or(crate::gateway::core::MAX_LISTED_WORK);
    let end = offset.saturating_add(limit).min(total);
    let page: Vec<serde_json::Value> = all_items
        .into_iter()
        .skip(offset)
        .take(end.saturating_sub(offset))
        .map(|claim| project_claim_json(&claim))
        .collect();
    let next_cursor = (end < total).then(|| end.to_string());
    let mut payload = serde_json::json!({
        "claims": page,
        "total": total,
        "next_cursor": next_cursor,
    });
    if parsed.state == Some(ClaimsStateFilter::Expired) {
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("expired_claims".to_owned(), serde_json::json!(page));
            obj.insert(
                "expired_truncated".to_owned(),
                serde_json::json!(end < total),
            );
        }
    } else if parsed.include.expired {
        let (expired_claims, is_expired_truncated) = crate::controls::select_expired_claims(
            &state.claims.claims,
            now_ms,
            crate::controls::MAX_EXPIRED_CLAIMS,
        );
        let expired_projected: Vec<serde_json::Value> =
            expired_claims.iter().map(project_claim_json).collect();
        if let Some(obj) = payload.as_object_mut() {
            obj.insert(
                "expired_claims".to_owned(),
                serde_json::Value::Array(expired_projected),
            );
            obj.insert(
                "expired_truncated".to_owned(),
                serde_json::json!(is_expired_truncated),
            );
        }
    }
    payload
}

fn project_claim_json(claim: &kiln_fleet_core::FleetClaim) -> serde_json::Value {
    let mut value = serde_json::json!(claim);
    if let Some(obj) = value.as_object_mut() {
        obj.insert("orphaned".to_owned(), serde_json::json!(claim.is_orphaned()));
    }
    value
}

fn parse_claims_list_query(
    query: Option<&str>,
) -> Result<ClaimsListQuery, crate::gateway::core::ReplyErr> {
    let Some(raw) = query else {
        return Ok(ClaimsListQuery::default());
    };
    if raw.is_empty() {
        return Err(crate::gateway::core::err_reply(
            400,
            "fleet_query",
            "query must not be empty",
        ));
    }
    let mut parsed = ClaimsListQuery::default();
    let mut seen_include = false;
    for pair in raw.split('&') {
        if pair.is_empty() {
            return Err(crate::gateway::core::err_reply(
                400,
                "fleet_query",
                "malformed query parameter",
            ));
        }
        let Some((key, value)) = pair.split_once('=') else {
            return Err(crate::gateway::core::err_reply(
                400,
                "fleet_query",
                "malformed query parameter",
            ));
        };
        match key {
            "include" if !seen_include => {
                seen_include = true;
                let include_only = format!("include={value}");
                parsed.include = crate::controls::parse_claims_query(Some(&include_only))
                    .map_err(|msg| crate::gateway::core::err_reply(400, "fleet_query", msg))?;
            }
            "state" if parsed.state.is_none() => {
                parsed.state = Some(match value {
                    "live" => ClaimsStateFilter::Live,
                    "expired" => ClaimsStateFilter::Expired,
                    "all" => ClaimsStateFilter::All,
                    _ => {
                        return Err(crate::gateway::core::err_reply(
                            400,
                            "fleet_query",
                            "state must be live, expired, or all",
                        ));
                    }
                });
            }
            "limit" if parsed.limit.is_none() => {
                let limit = value.parse::<usize>().map_err(|_| {
                    crate::gateway::core::err_reply(
                        400,
                        "fleet_query",
                        "limit must be a positive integer",
                    )
                })?;
                if limit == 0 || limit > crate::gateway::core::MAX_LISTED_WORK {
                    return Err(crate::gateway::core::err_reply(
                        400,
                        "fleet_query",
                        format!(
                            "limit must be within 1..={}",
                            crate::gateway::core::MAX_LISTED_WORK
                        ),
                    ));
                }
                parsed.limit = Some(limit);
            }
            "cursor" if parsed.cursor.is_none() => {
                if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(crate::gateway::core::err_reply(
                        400,
                        "fleet_query",
                        "cursor must be an unsigned integer offset",
                    ));
                }
                let offset = value.parse::<usize>().map_err(|_| {
                    crate::gateway::core::err_reply(
                        400,
                        "fleet_query",
                        "cursor must be an unsigned integer offset",
                    )
                })?;
                parsed.cursor = Some(offset);
            }
            _ => {
                return Err(crate::gateway::core::err_reply(
                    400,
                    "fleet_query",
                    format!("duplicate or unknown claims query parameter `{key}`"),
                ));
            }
        }
    }
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    fn test_service(root: &std::path::Path) -> Result<crate::gateway::core::Service, String> {
        let enrollment = kiln_impl_core::Enrollment {
            repositories: std::collections::BTreeSet::from(["onix/kiln".to_owned()]),
            actors: std::collections::BTreeSet::from(["operator".to_owned()]),
        };
        let enrollment_path = root.join("enrollment.json");
        std::fs::write(
            &enrollment_path,
            serde_json::to_vec(&enrollment).map_err(|err| err.to_string())?,
        )
        .map_err(|err| err.to_string())?;
        let doc = serde_json::json!({
            "schema": "kiln.fleet.v1",
            "machine": "britton-desktop",
            "listen": ["127.0.0.1:8095"],
            "peers": {},
            "operators": ["britton-desktop"],
            "tailscale": root.join("tailscale"),
            "implementer": {
                "database": root.join("implementer.sqlite"),
                "enrollment": enrollment_path,
            },
            "inventory": root.join("inventory.json"),
            "swarm": null,
            "capture": null,
            "policy": {},
            "dispatch": { "enabled": false, "kinds": [] },
            "authority_operator": "britton-desktop",
        });
        let config = crate::config::FleetConfig::from_json(
            &serde_json::to_vec(&doc).map_err(|err| err.to_string())?,
        )?;
        crate::gateway::core::Service::new(config)
    }

    #[test]
    // r[verify kiln.storage.snapshot_slim_pagination]
    fn claims_cursor_pagination_walks_expired_and_live_slices_with_etags() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
        let service = test_service(dir.path())?;

        for path in ["crates/a", "crates/b", "crates/c"] {
            let body = serde_json::json!({
                "scope": format!("onix/kiln {path}"),
                "tool": "omp",
                "session": format!("s-{path}"),
                "purpose": "paginate expired claims",
                "lease_minutes": 1,
            })
            .to_string()
            .into_bytes();
            let req = crate::http::Request::new("POST".into(), "/v1/claims".into(), None, body);
            assert_eq!(service.route("britton-desktop", &req, 1_000).status, 201);
        }

        // Page 1 of expired claims (limit=2)
        let p1 = service.route(
            "britton-desktop",
            &crate::http::Request::new(
                "GET".into(),
                "/v1/claims".into(),
                Some("state=expired&limit=2".into()),
                Vec::new(),
            ),
            120_000,
        );
        assert_eq!(p1.status, 200, "{}", p1.body);
        assert!(p1.etag.is_some());
        assert_eq!(p1.body.get("total"), Some(&serde_json::json!(3)));
        assert_eq!(
            p1.body
                .get("expired_claims")
                .and_then(serde_json::Value::as_array)
                .map(Vec::len),
            Some(2)
        );
        assert_eq!(
            p1.body.get("expired_truncated"),
            Some(&serde_json::json!(true))
        );
        let cursor = p1
            .body
            .get("next_cursor")
            .and_then(serde_json::Value::as_str)
            .ok_or("missing next_cursor on claims page 1")?
            .to_owned();

        // Page 2 via next_cursor
        let p2 = service.route(
            "britton-desktop",
            &crate::http::Request::new(
                "GET".into(),
                "/v1/claims".into(),
                Some(format!("state=expired&limit=2&cursor={cursor}")),
                Vec::new(),
            ),
            120_000,
        );
        assert_eq!(p2.status, 200, "{}", p2.body);
        assert_ne!(p1.etag, p2.etag);
        assert_eq!(
            p2.body
                .get("expired_claims")
                .and_then(serde_json::Value::as_array)
                .map(Vec::len),
            Some(1)
        );
        assert_eq!(
            p2.body.get("expired_truncated"),
            Some(&serde_json::json!(false))
        );
        assert_eq!(p2.body.get("next_cursor"), Some(&serde_json::Value::Null));

        // All 3 unique identities collected across pages
        let mut seen = std::collections::BTreeSet::new();
        for resp in [&p1, &p2] {
            if let Some(arr) = resp
                .body
                .get("expired_claims")
                .and_then(serde_json::Value::as_array)
            {
                for item in arr {
                    if let Some(id) = item.get("identity").and_then(serde_json::Value::as_str) {
                        seen.insert(id.to_owned());
                    }
                }
            }
        }
        assert_eq!(seen.len(), 3);
        Ok(())
    }
}
