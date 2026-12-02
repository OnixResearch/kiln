fn collect_run_events(
    run: &crate::engine::model::RunRecord,
) -> Result<Vec<(u64, serde_json::Value)>, String> {
    let mut items = Vec::with_capacity(run.events.len());
    for (index, event) in run.events.iter().enumerate() {
        items.push((
            run.ordinal,
            serde_json::json!({
                "kind": "canonical",
                "run_id": run.id,
                "project_id": run.project_id,
                "ordinal": run.ordinal,
                "event_index": index,
                "recorded_at_ms": run.event_recorded_at_ms.get(index).copied().flatten(),
                "event_identity": crate::engine::identity(event)?,
                "event": event,
            }),
        ));
    }
    Ok(items)
}

impl crate::engine::Engine {
    pub(crate) fn activity(
        &self,
        id: Option<&str>,
        params: &std::collections::BTreeMap<&str, &str>,
    ) -> Result<crate::engine::ApiResponse, String> {
        if params.keys().any(|k| !matches!(*k, "limit" | "cursor")) {
            return crate::engine::api::error(400, "query_invalid");
        }
        let limit = match params.get("limit").map(|v| v.parse::<usize>()).transpose() {
            Ok(Some(v)) if (1..=100).contains(&v) => v,
            Ok(None) => 50,
            _ => return crate::engine::api::error(400, "page_bound"),
        };
        let offset = match params.get("cursor") {
            None => 0usize,
            Some(raw) => {
                let Ok(parsed) = raw.parse::<u64>() else {
                    return crate::engine::api::error(400, "cursor_invalid");
                };
                let Ok(idx) = usize::try_from(parsed) else {
                    return crate::engine::api::error(400, "cursor_invalid");
                };
                idx
            }
        };
        let mut items = self.collect_activity_items(id)?;
        items.sort_by(|a, b| {
            b.1.get("recorded_at_ms")
                .and_then(serde_json::Value::as_u64)
                .cmp(
                    &a.1.get("recorded_at_ms")
                        .and_then(serde_json::Value::as_u64),
                )
                .then_with(|| b.0.cmp(&a.0))
                .then_with(|| {
                    b.1.get("event_index")
                        .and_then(serde_json::Value::as_u64)
                        .cmp(&a.1.get("event_index").and_then(serde_json::Value::as_u64))
                })
        });
        let total = items.len();
        if offset > total {
            return crate::engine::api::error(400, "cursor_invalid");
        }
        let has_more = total.saturating_sub(offset) > limit;
        let page: Vec<_> = items
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|(_, v)| v)
            .collect();
        let next_cursor = has_more.then(|| offset.saturating_add(limit).to_string());
        let audit_window = self.profile.bounds.max_requests.saturating_mul(4).max(64);
        crate::engine::api::json_response(
            200,
            serde_json::json!({
                "items": page,
                "next_cursor": next_cursor,
                "total": total,
                "bounded": true,
                "audit_window": audit_window,
            }),
        )
    }

    fn collect_activity_items(
        &self,
        id: Option<&str>,
    ) -> Result<Vec<(u64, serde_json::Value)>, String> {
        let event_count: usize = self
            .state
            .runs
            .values()
            .filter(|r| id.is_none_or(|target| r.id == target))
            .map(|r| r.events.len())
            .sum();
        let mut items = Vec::with_capacity(event_count.saturating_add(self.state.audit.len()));
        for run in self
            .state
            .runs
            .values()
            .filter(|r| id.is_none_or(|target| r.id == target))
        {
            items.extend(collect_run_events(run)?);
        }
        for audit in self
            .state
            .audit
            .iter()
            .filter(|a| id.is_none_or(|target| a.run_id.as_deref() == Some(target)))
        {
            items.push((
                audit.ordinal,
                serde_json::json!({
                    "kind": "audit",
                    "audit": audit,
                    "run_id": audit.run_id,
                    "ordinal": audit.ordinal,
                    "recorded_at_ms": audit.recorded_at_ms,
                }),
            ));
        }
        Ok(items)
    }
}
