//! Composite `kiln_status` operator/agent digest assembly with graceful partial-failure degradation.

impl super::McpServer {
    pub(super) fn perform_status_digest(
        &self,
        req: super::super::actions::StatusRequest,
    ) -> serde_json::Value {
        let mut errors = serde_json::Map::new();
        let mut succeeded = 0_usize;

        let cluster = match self.fetch_json("/v1/health") {
            Ok(value) => {
                succeeded = succeeded.saturating_add(1);
                summarize_cluster(&value)
            }
            Err(err) => {
                errors.insert("cluster".to_owned(), serde_json::Value::String(err.clone()));
                serde_json::json!({ "error": err })
            }
        };

        let open_claims_count = match self.fetch_json("/v1/claims") {
            Ok(value) => {
                succeeded = succeeded.saturating_add(1);
                let count = value
                    .get("claims")
                    .and_then(serde_json::Value::as_array)
                    .map_or(0, Vec::len);
                serde_json::json!(count)
            }
            Err(err) => {
                errors.insert("claims".to_owned(), serde_json::Value::String(err));
                serde_json::Value::Null
            }
        };

        let machines = match self.fetch_json("/v1/machines") {
            Ok(value) => {
                succeeded = succeeded.saturating_add(1);
                summarize_machines(&value)
            }
            Err(err) => {
                errors.insert(
                    "machines".to_owned(),
                    serde_json::Value::String(err.clone()),
                );
                serde_json::json!({ "error": err })
            }
        };

        let work_path = build_status_work_path(&req);
        let work = match self.fetch_json(&work_path) {
            Ok(value) => {
                succeeded = succeeded.saturating_add(1);
                summarize_work(&value)
            }
            Err(err) => {
                errors.insert("work".to_owned(), serde_json::Value::String(err.clone()));
                serde_json::json!({ "error": err })
            }
        };

        let open_decisions_count = match self.fetch_json("/v1/decisions") {
            Ok(value) => {
                succeeded = succeeded.saturating_add(1);
                serde_json::json!(count_open_decisions(&value))
            }
            Err(err) => {
                errors.insert("decisions".to_owned(), serde_json::Value::String(err));
                serde_json::Value::Null
            }
        };

        let is_degraded = !errors.is_empty();
        let all_failed = succeeded == 0;
        let digest = serde_json::json!({
            "ok": !is_degraded,
            "degraded": is_degraded,
            "errors": serde_json::Value::Object(errors),
            "cluster": cluster,
            "open_claims_count": open_claims_count,
            "machines": machines,
            "work": work,
            "open_decisions_count": open_decisions_count,
        });
        super::invoke::wrap_call_result(all_failed, digest.clone(), digest.to_string())
    }

    fn fetch_json(&self, path: &str) -> Result<serde_json::Value, String> {
        let (status, value) = self
            .client
            .request("GET", path, None)
            .map_err(|err| format!("GET {path} failed: {err}"))?;
        if (200..300).contains(&status) {
            Ok(value)
        } else {
            let detail = value
                .get("error")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("request failed");
            Err(format!("GET {path} returned HTTP {status}: {detail}"))
        }
    }
}

fn build_status_work_path(req: &super::super::actions::StatusRequest) -> String {
    let mut params = Vec::with_capacity(4);
    params.push(("actionable_only", "true".to_owned()));
    params.push(("compact", "true".to_owned()));
    params.push(("limit", req.work_limit.to_string()));
    if let Some(ref repo) = req.repo {
        params.push(("repo", repo.clone()));
    }
    super::super::actions::ergonomics::append_encoded_query("/v1/work", &params)
}

fn summarize_cluster(health: &serde_json::Value) -> serde_json::Value {
    let cluster = health.pointer("/control_plane/cluster");
    let enabled = cluster
        .and_then(|obj| obj.get("enabled"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let role = cluster.and_then(|obj| obj.get("role")).cloned();
    let term = cluster.and_then(|obj| obj.get("term")).cloned();
    let quorum = cluster
        .and_then(|obj| obj.get("has_quorum").or_else(|| obj.get("quorum")))
        .cloned();
    let quorum_size = cluster.and_then(|obj| obj.get("quorum_size")).cloned();
    let commit_index = cluster.and_then(|obj| obj.get("commit_index")).cloned();
    let leader_id = cluster.and_then(|obj| obj.get("leader_id")).cloned();
    let healthy = health
        .pointer("/control_plane/healthy")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    serde_json::json!({
        "machine": health.get("machine").cloned().unwrap_or(serde_json::Value::Null),
        "version": health.get("version").cloned().unwrap_or(serde_json::Value::Null),
        "healthy": healthy,
        "enabled": enabled,
        "role": role.unwrap_or(serde_json::Value::Null),
        "term": term.unwrap_or(serde_json::Value::Null),
        "quorum": quorum.unwrap_or(serde_json::Value::Null),
        "quorum_size": quorum_size.unwrap_or(serde_json::Value::Null),
        "commit_index": commit_index.unwrap_or(serde_json::Value::Null),
        "leader_id": leader_id.unwrap_or(serde_json::Value::Null),
    })
}

fn summarize_machines(payload: &serde_json::Value) -> serde_json::Value {
    let entries = payload
        .get("machines")
        .and_then(serde_json::Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let mut available = 0_usize;
    let mut draining = 0_usize;
    let mut overloaded = 0_usize;
    let mut drifted = 0_usize;
    let mut total_free_slots = 0_u64;
    let mut hosts = Vec::with_capacity(entries.len());

    for entry in entries {
        let health = entry
            .get("health")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown");
        if health == "available" {
            available = available.saturating_add(1);
        }
        let is_draining = entry
            .get("draining")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        if is_draining {
            draining = draining.saturating_add(1);
        }
        let drift_state = entry
            .pointer("/drift/state")
            .and_then(serde_json::Value::as_str);
        if drift_state == Some("drifted") {
            drifted = drifted.saturating_add(1);
        }
        let is_overloaded = entry
            .pointer("/pressure/overloaded")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        if is_overloaded {
            overloaded = overloaded.saturating_add(1);
        }
        let pressure_score = entry
            .pointer("/pressure/score_permille")
            .and_then(serde_json::Value::as_u64);
        let host_free_slots = sum_free_slots(entry.get("slots"));
        total_free_slots = total_free_slots.saturating_add(host_free_slots);

        hosts.push(serde_json::json!({
            "machine": entry.get("machine").cloned().unwrap_or(serde_json::Value::Null),
            "health": health,
            "draining": is_draining,
            "drift_state": drift_state,
            "pressure_overloaded": is_overloaded,
            "pressure_score_permille": pressure_score,
            "free_slots": host_free_slots,
        }));
    }

    serde_json::json!({
        "total": entries.len(),
        "available": available,
        "draining": draining,
        "overloaded": overloaded,
        "drifted": drifted,
        "free_slots": total_free_slots,
        "hosts": hosts,
    })
}

fn sum_free_slots(slots: Option<&serde_json::Value>) -> u64 {
    let Some(map) = slots.and_then(serde_json::Value::as_object) else {
        return 0;
    };
    let mut sum = 0_u64;
    for entry in map.values() {
        if let Some(free) = entry.get("free").and_then(serde_json::Value::as_u64) {
            sum = sum.saturating_add(free);
        }
    }
    sum
}

fn summarize_work(payload: &serde_json::Value) -> serde_json::Value {
    let ranked = payload
        .get("ranked")
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    let actionable = payload
        .get("actionable_total")
        .or_else(|| payload.get("total_matched"))
        .or_else(|| payload.get("total_ranked"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or_else(|| u64::try_from(ranked.len()).unwrap_or(u64::MAX));
    let deferred = payload
        .get("deferred_total")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let total = payload
        .get("queue_total")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or_else(|| actionable.saturating_add(deferred));
    let ready_unclaimed = payload
        .get("ready_unclaimed")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    serde_json::json!({
        "total": total,
        "actionable": actionable,
        "deferred": deferred,
        "ready_unclaimed": ready_unclaimed,
        "top_actionable": ranked,
    })
}

fn count_open_decisions(payload: &serde_json::Value) -> usize {
    let Some(items) = payload
        .get("decisions")
        .and_then(serde_json::Value::as_array)
    else {
        return 0;
    };
    items
        .iter()
        .filter(|item| {
            let unanswered = item.get("answer").is_none_or(serde_json::Value::is_null);
            let unclosed = item.get("closed_ms").is_none_or(serde_json::Value::is_null);
            unanswered && unclosed
        })
        .count()
}
