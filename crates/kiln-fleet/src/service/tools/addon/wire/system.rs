//! Observability, machine lifecycle, disruption budget, finalizer, and claim scope routes.

const MAX_METRICS_READ_BYTES: u64 = 1_024 * 1_024;

pub(super) fn handle(
    name: &str,
    arguments: &serde_json::Value,
    resolve_fence: super::super::ClaimFenceResolver<'_>,
) -> Result<Option<super::super::DispatchRoute>, String> {
    if let Some(route) = observability(name, arguments)? {
        return Ok(Some(route));
    }
    if let Some(route) = machines_and_finalizers(name, arguments)? {
        return Ok(Some(route));
    }
    claim_scope(name, arguments, resolve_fence)
}

fn observability(
    name: &str,
    arguments: &serde_json::Value,
) -> Result<Option<super::super::DispatchRoute>, String> {
    match name {
        "kiln_health" => super::json_get("/v1/health".to_owned()),
        "kiln_snapshot" => super::json_get("/v1/snapshot".to_owned()),
        "kiln_whoami" => super::json_get("/v1/whoami".to_owned()),
        "kiln_repositories" => super::json_get("/v1/repositories".to_owned()),
        "kiln_fairness" => super::json_get("/v1/fairness".to_owned()),
        "kiln_presence" => super::json_get("/v1/presence".to_owned()),
        "kiln_version" => {
            let mut query = Vec::with_capacity(1);
            if let Some(repo) = super::super::check::opt_str(arguments, "repository") {
                query.push(("repository", repo.to_owned()));
            }
            super::json_get(super::super::check::append_query("/v1/version", &query))
        }
        "kiln_watch" => {
            let mut query = Vec::with_capacity(4);
            if let Some(since) = super::super::check::opt_u64(arguments, "since") {
                query.push(("since", since.to_string()));
            }
            if let Some(wait_ms) = super::super::check::opt_u64(arguments, "wait_ms") {
                query.push(("wait_ms", wait_ms.to_string()));
            }
            if let Some(repo) = super::super::check::opt_str(arguments, "repository") {
                query.push(("repository", repo.to_owned()));
            }
            // Force JSON mode for deterministic MCP responses.
            query.push(("format", "json".to_owned()));
            super::json_get(super::super::check::append_query("/v1/watch", &query))
        }
        "kiln_metrics" => Ok(Some(super::super::DispatchRoute::Text {
            method: "GET",
            path: "/v1/metrics".to_owned(),
            body: None,
            read_timeout_ms: None,
            max_bytes: MAX_METRICS_READ_BYTES,
        })),
        _ => Ok(None),
    }
}

const SYSTEM_STATIC_ROUTES: &[super::StaticRoute] = &[
    super::StaticRoute::get("kiln_machines", "/v1/machines"),
    super::StaticRoute::post(
        "kiln_disruption_budgets_set",
        "/v1/disruption-budgets",
        &[super::FieldCheck::Array("disruption_budgets", "an array")],
    ),
];

fn machines_and_finalizers(
    name: &str,
    arguments: &serde_json::Value,
) -> Result<Option<super::super::DispatchRoute>, String> {
    if let Some(route) = super::dispatch_static(name, arguments, SYSTEM_STATIC_ROUTES)? {
        return Ok(Some(route));
    }
    let spec = match name {
        "kiln_machine_spec" => super::IdPostSpec {
            id_key: "machine",
            validate_id: super::super::check::valid_machine,
            prefix: "/v1/machines",
            suffix: "spec",
            checks: &[
                super::FieldCheck::Str("target_rev"),
                super::FieldCheck::Str("target_flake_ref"),
            ],
        },
        "kiln_machine_status" => super::IdPostSpec {
            id_key: "machine",
            validate_id: super::super::check::valid_machine,
            prefix: "/v1/machines",
            suffix: "status",
            checks: &[super::FieldCheck::U64("observed_generation")],
        },
        "kiln_machine_taints" => super::IdPostSpec {
            id_key: "machine",
            validate_id: super::super::check::valid_machine,
            prefix: "/v1/machines",
            suffix: "taints",
            checks: &[super::FieldCheck::Array("taints", "an array")],
        },
        "kiln_machine_drain" => super::IdPostSpec {
            id_key: "machine",
            validate_id: super::super::check::valid_machine,
            prefix: "/v1/machines",
            suffix: "drain",
            checks: &[super::FieldCheck::Bool("draining")],
        },
        "kiln_finalizer_confirm" => super::IdPostSpec {
            id_key: "attempt_id",
            validate_id: super::super::check::valid_finalizer_id,
            prefix: "/v1/finalizers",
            suffix: "confirm",
            checks: &[super::FieldCheck::Str("key")],
        },
        "kiln_finalizer_force_clear" => super::IdPostSpec {
            id_key: "attempt_id",
            validate_id: super::super::check::valid_finalizer_id,
            prefix: "/v1/finalizers",
            suffix: "force-clear",
            checks: &[
                super::FieldCheck::Str("key"),
                super::FieldCheck::Str("reason"),
            ],
        },
        _ => return Ok(None),
    };
    super::checked_id_post(name, arguments, spec)
}

fn claim_scope(
    name: &str,
    arguments: &serde_json::Value,
    resolve_fence: super::super::ClaimFenceResolver<'_>,
) -> Result<Option<super::super::DispatchRoute>, String> {
    if name == "kiln_claim_units" {
        let mut query = Vec::with_capacity(1);
        if let Some(repo) = super::super::check::opt_str(arguments, "repo")
            .or_else(|| super::super::check::opt_str(arguments, "repository"))
        {
            query.push(("repo", repo.to_owned()));
        } else {
            return Err("kiln_claim_units requires repo or repository".to_owned());
        }
        return super::json_get(super::super::check::append_query(
            "/v1/claims/units",
            &query,
        ));
    }
    if name == "kiln_release_session" {
        super::super::check::require_str(arguments, name, "session")?;
        return super::json_post("/v1/claims/release-session".to_owned(), arguments.clone());
    }
    if name == "kiln_claims_liveness" {
        return super::json_post("/v1/claims/liveness".to_owned(), arguments.clone());
    }
    let suffix = match name {
        "kiln_claim_widen" => "widen",
        "kiln_claim_narrow" => "narrow",
        _ => return Ok(None),
    };
    let claim_id = super::super::check::hex_identity(
        super::super::check::req_str(arguments, name, "claim")?,
        "claim",
    )?;
    let fence = resolve_fence(
        &claim_id,
        super::super::check::opt_u64(arguments, "fence"),
        name,
    )?;
    let scope = super::super::check::req_str(arguments, name, "scope")?;
    let mut body = serde_json::json!({ "fence": fence, "scope": scope });
    if suffix == "widen"
        && let (Some(minutes), Some(obj)) = (
            super::super::check::opt_u64(arguments, "lease_minutes"),
            body.as_object_mut(),
        )
    {
        obj.insert("lease_minutes".to_owned(), serde_json::json!(minutes));
    }
    if let (Some(req_id), Some(obj)) = (
        super::super::check::opt_str(arguments, "request_id"),
        body.as_object_mut(),
    ) {
        obj.insert("request_id".to_owned(), serde_json::json!(req_id));
    }
    Ok(Some(super::super::DispatchRoute::Json {
        method: "POST",
        path: format!("/v1/claims/{claim_id}/{suffix}"),
        body: Some(body),
        claim_fence_update: Some((claim_id, fence)),
    }))
}
