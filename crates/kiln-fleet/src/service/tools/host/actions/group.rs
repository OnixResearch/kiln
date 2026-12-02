//! Swarm run management and board request builders.

pub(super) fn build_create(
    arguments: &serde_json::Value,
) -> Result<super::PreparedRequest, String> {
    let allowed_scopes = arguments
        .get("allowed_scopes")
        .and_then(serde_json::Value::as_array)
        .ok_or("kiln_swarm_create needs an array allowed_scopes")?;
    let mut body = serde_json::json!({
        "title": super::require_str(arguments, "kiln_swarm_create", "title")?,
        "allowed_scopes": allowed_scopes,
    });
    if let Some(object) = body.as_object_mut() {
        for key in [
            "max_concurrency",
            "max_repair_rounds",
            "budget_ceiling_units",
            "stale_after_ms",
        ] {
            if let Some(value) = super::opt_u64(arguments, key) {
                object.insert(key.into(), serde_json::json!(value));
            }
        }
    }
    Ok(super::json_post("/v1/swarms".to_owned(), body))
}

pub(super) fn build_spawn(
    arguments: &serde_json::Value,
    default_harness: &str,
) -> Result<super::PreparedRequest, String> {
    let swarm = super::super::codec::identity(&super::require_str(
        arguments,
        "kiln_swarm_spawn",
        "swarm",
    )?)?;
    let mut body = serde_json::json!({
        "name": super::require_str(arguments, "kiln_swarm_spawn", "name")?,
        "role": super::require_str(arguments, "kiln_swarm_spawn", "role")?,
        "harness": super::opt_str(arguments, "harness")
            .map_or_else(|| default_harness.to_owned(), str::to_owned),
        "model": super::require_str(arguments, "kiln_swarm_spawn", "model")?,
        "brief": super::require_str(arguments, "kiln_swarm_spawn", "brief")?,
    });
    if let Some(object) = body.as_object_mut() {
        for key in ["host", "scope", "requester"] {
            if let Some(value) = super::opt_str(arguments, key) {
                object.insert(key.into(), serde_json::json!(value));
            }
        }
        if let Some(attempt) = super::opt_str(arguments, "attempt") {
            object.insert(
                "attempt".into(),
                serde_json::json!(super::super::codec::identity(attempt)?),
            );
        }
        if let Some(claim) = super::opt_str(arguments, "claim_identity") {
            object.insert(
                "claim_identity".into(),
                serde_json::json!(super::super::codec::identity(claim)?),
            );
        }
        if let Some(fence) = super::opt_u64(arguments, "claim_fence") {
            object.insert("claim_fence".into(), serde_json::json!(fence));
        }
    }
    Ok(super::json_post(
        format!("/v1/swarms/{swarm}/members"),
        body,
    ))
}

pub(super) fn build_post(arguments: &serde_json::Value) -> Result<super::PreparedRequest, String> {
    let swarm =
        super::super::codec::identity(&super::require_str(arguments, "kiln_swarm_post", "swarm")?)?;
    let mut body = serde_json::json!({
        "sender": super::require_str(arguments, "kiln_swarm_post", "sender")?,
        "kind": super::require_str(arguments, "kiln_swarm_post", "kind")?,
        "body": super::require_str(arguments, "kiln_swarm_post", "body")?,
        "mentions": arguments
            .get("mentions")
            .cloned()
            .unwrap_or_else(|| serde_json::json!([])),
    });
    if let Some(object) = body.as_object_mut() {
        if let Some(reply) = super::opt_u64(arguments, "in_reply_to") {
            object.insert("in_reply_to".into(), serde_json::json!(reply));
        }
        if let Some(commit) = super::opt_str(arguments, "candidate_commit") {
            object.insert("candidate_commit".into(), serde_json::json!(commit));
        }
    }
    Ok(super::json_post(format!("/v1/swarms/{swarm}/board"), body))
}

pub(super) fn build_read(arguments: &serde_json::Value) -> Result<super::PreparedRequest, String> {
    let swarm =
        super::super::codec::identity(&super::require_str(arguments, "kiln_swarm_read", "swarm")?)?;
    let mut query = Vec::with_capacity(4);
    if let Some(since) = super::opt_u64(arguments, "since") {
        query.push(format!("since={since}"));
    }
    if let Some(limit) = super::opt_u64(arguments, "limit") {
        query.push(format!("limit={limit}"));
    }
    if let Some(seqs) = arguments.get("seqs").and_then(serde_json::Value::as_array) {
        let mut list = Vec::with_capacity(seqs.len());
        for item in seqs {
            let seq = item
                .as_u64()
                .ok_or("kiln_swarm_read seqs must be integers")?;
            list.push(seq.to_string());
        }
        query.push(format!("seqs={}", list.join(",")));
    }
    if let Some(member) = super::opt_str(arguments, "member") {
        query.push(format!(
            "member={}",
            super::super::codec::valid_member_name(member)?
        ));
    }
    let path = if query.is_empty() {
        format!("/v1/swarms/{swarm}/board")
    } else {
        format!("/v1/swarms/{swarm}/board?{}", query.join("&"))
    };
    Ok(super::json_get(path))
}

pub(super) fn build_verdict(
    arguments: &serde_json::Value,
) -> Result<super::PreparedRequest, String> {
    let swarm = super::super::codec::identity(&super::require_str(
        arguments,
        "kiln_swarm_verdict",
        "swarm",
    )?)?;
    let mut body = serde_json::json!({
        "verifier": super::require_str(arguments, "kiln_swarm_verdict", "verifier")?,
        "author": super::require_str(arguments, "kiln_swarm_verdict", "author")?,
        "commit": super::require_str(arguments, "kiln_swarm_verdict", "commit")?,
        "verdict": super::require_str(arguments, "kiln_swarm_verdict", "verdict")?,
    });
    if let Some(object) = body.as_object_mut() {
        if let Some(findings) = arguments
            .get("findings")
            .and_then(serde_json::Value::as_array)
        {
            object.insert("findings".into(), serde_json::json!(findings));
        }
        if let Some(reason) = super::opt_str(arguments, "reason") {
            object.insert("reason".into(), serde_json::json!(reason));
        }
    }
    Ok(super::json_post(
        format!("/v1/swarms/{swarm}/verdicts"),
        body,
    ))
}

pub(super) fn build_watchdog(
    arguments: &serde_json::Value,
) -> Result<super::PreparedRequest, String> {
    let swarm = super::super::codec::identity(&super::require_str(
        arguments,
        "kiln_swarm_watchdog",
        "swarm",
    )?)?;
    let should_apply = arguments
        .get("apply")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    Ok(super::json_post(
        format!("/v1/swarms/{swarm}/watchdog"),
        serde_json::json!({ "apply": should_apply }),
    ))
}

pub(super) fn build_failover(
    arguments: &serde_json::Value,
) -> Result<super::PreparedRequest, String> {
    let swarm = super::super::codec::identity(&super::require_str(
        arguments,
        "kiln_swarm_failover",
        "swarm",
    )?)?;
    let mut body = serde_json::json!({
        "member": super::require_str(arguments, "kiln_swarm_failover", "member")?,
        "replacement_model": super::require_str(
            arguments,
            "kiln_swarm_failover",
            "replacement_model",
        )?,
    });
    if let Some(object) = body.as_object_mut() {
        for key in ["replacement_harness", "replacement_host", "reason"] {
            if let Some(value) = super::opt_str(arguments, key) {
                object.insert(key.into(), serde_json::json!(value));
            }
        }
    }
    Ok(super::json_post(
        format!("/v1/swarms/{swarm}/failover"),
        body,
    ))
}

pub(super) fn build_status(
    arguments: &serde_json::Value,
) -> Result<super::PreparedRequest, String> {
    if let Some(swarm) = super::opt_str(arguments, "swarm") {
        Ok(super::json_get(format!(
            "/v1/swarms/{}",
            super::super::codec::identity(swarm)?
        )))
    } else {
        Ok(super::json_get("/v1/swarms".to_owned()))
    }
}
