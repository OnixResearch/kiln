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

fn swarm_post(
    arguments: &serde_json::Value,
    tool: &str,
    suffix: &str,
    required_strs: &[&str],
    customize: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>) -> Result<(), String>,
) -> Result<super::PreparedRequest, String> {
    let swarm = super::super::codec::identity(&super::require_str(arguments, tool, "swarm")?)?;
    let mut object = serde_json::Map::new();
    for &key in required_strs {
        object.insert(
            key.into(),
            serde_json::json!(super::require_str(arguments, tool, key)?),
        );
    }
    customize(&mut object)?;
    Ok(super::json_post(
        format!("/v1/swarms/{swarm}/{suffix}"),
        serde_json::Value::Object(object),
    ))
}

pub(super) fn build_spawn(
    arguments: &serde_json::Value,
    default_harness: &str,
) -> Result<super::PreparedRequest, String> {
    swarm_post(
        arguments,
        "kiln_swarm_spawn",
        "members",
        &["name", "role", "model", "brief"],
        |object| {
            let harness = super::opt_str(arguments, "harness")
                .map_or_else(|| default_harness.to_owned(), str::to_owned);
            object.insert("harness".into(), serde_json::json!(harness));
            super::copy_opt_strs(arguments, object, &["host", "scope", "requester"]);
            for key in ["attempt", "claim_identity"] {
                if let Some(raw) = super::opt_str(arguments, key) {
                    object.insert(
                        key.into(),
                        serde_json::json!(super::super::codec::identity(raw)?),
                    );
                }
            }
            if let Some(fence) = super::opt_u64(arguments, "claim_fence") {
                object.insert("claim_fence".into(), serde_json::json!(fence));
            }
            Ok(())
        },
    )
}

pub(super) fn build_post(arguments: &serde_json::Value) -> Result<super::PreparedRequest, String> {
    swarm_post(
        arguments,
        "kiln_swarm_post",
        "board",
        &["sender", "kind", "body"],
        |object| {
            object.insert(
                "mentions".into(),
                arguments
                    .get("mentions")
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!([])),
            );
            if let Some(reply) = super::opt_u64(arguments, "in_reply_to") {
                object.insert("in_reply_to".into(), serde_json::json!(reply));
            }
            super::copy_opt_strs(arguments, object, &["candidate_commit"]);
            Ok(())
        },
    )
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
    swarm_post(
        arguments,
        "kiln_swarm_verdict",
        "verdicts",
        &["verifier", "author", "commit", "verdict"],
        |object| {
            if let Some(findings) = arguments
                .get("findings")
                .and_then(serde_json::Value::as_array)
            {
                object.insert("findings".into(), serde_json::json!(findings));
            }
            super::copy_opt_strs(arguments, object, &["reason"]);
            Ok(())
        },
    )
}

pub(super) fn build_watchdog(
    arguments: &serde_json::Value,
) -> Result<super::PreparedRequest, String> {
    let should_apply = arguments
        .get("apply")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    super::build_id_post(
        arguments,
        "kiln_swarm_watchdog",
        "swarm",
        super::super::codec::identity,
        |swarm| format!("/v1/swarms/{swarm}/watchdog"),
        serde_json::json!({ "apply": should_apply }),
    )
}

pub(super) fn build_failover(
    arguments: &serde_json::Value,
) -> Result<super::PreparedRequest, String> {
    swarm_post(
        arguments,
        "kiln_swarm_failover",
        "failover",
        &["member", "replacement_model"],
        |object| {
            super::copy_opt_strs(
                arguments,
                object,
                &["replacement_harness", "replacement_host", "reason"],
            );
            Ok(())
        },
    )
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
