impl crate::engine::Engine {
    /// Direct retry children of one run, oldest first. Recorded run outcome
    /// only: a passing child never rewrites the parent's failed outcome.
    fn retry_children(&self, id: &str) -> serde_json::Value {
        let mut children: Vec<_> = self
            .state
            .runs
            .values()
            .filter(|run| run.parent_run_id.as_deref() == Some(id))
            .collect();
        children.sort_by_key(|run| run.ordinal);
        serde_json::json!(
            children
                .iter()
                .map(|run| serde_json::json!({
                    "run_id": run.id,
                    "outcome": run.outcome(),
                    "automatic": run.auto_retry.is_some(),
                    "selected_nodes": run.selected_nodes.len(),
                }))
                .collect::<Vec<_>>()
        )
    }

    /// Exact run view plus its retry children.
    pub(crate) fn run_view_with_retries(
        &self,
        id: &str,
    ) -> Result<crate::engine::ApiResponse, String> {
        let run = self.state.runs.get(id).ok_or("run missing")?;
        let mut value = serde_json::to_value(run.view()).map_err(|_| "run view encoding failed")?;
        if let Some(object) = value.as_object_mut() {
            object.insert("retries".into(), self.retry_children(id));
        }
        crate::engine::api::json_response(200, value)
    }

    pub(crate) fn run_list(
        &self,
        params: &std::collections::BTreeMap<&str, &str>,
        role: crate::engine::Role,
    ) -> Result<crate::engine::ApiResponse, String> {
        let spec =
            match super::criteria::parse_run_list_spec(params, role, self.profile.bounds.max_runs)?
            {
                Ok(v) => v,
                Err(resp) => return Ok(resp),
            };
        let cursor = match params.get("cursor") {
            None => None,
            Some(raw) => match super::criteria::decode_run_cursor(raw, &spec, &self.state.runs) {
                Some(c) => Some(c),
                None => return crate::engine::api::error(400, "cursor_invalid"),
            },
        };
        let snapshot = match &cursor {
            Some(c) => c.snapshot,
            None => self
                .state
                .runs
                .values()
                .map(|r| r.ordinal)
                .max()
                .unwrap_or(0),
        };
        let mut runs: Vec<_> = self
            .state
            .runs
            .values()
            .filter(|r| super::criteria::matches_run_spec(r, &spec, snapshot, role))
            .collect();
        runs.sort_by(|a, b| a.ordinal.cmp(&b.ordinal).then_with(|| a.id.cmp(&b.id)));
        if spec.order == "desc" {
            runs.reverse();
        }
        let total = runs.len();
        if let Some(c) = &cursor {
            runs.retain(|r| {
                if spec.order == "desc" {
                    (r.ordinal, &r.id) < (c.ordinal, &c.id)
                } else {
                    (r.ordinal, &r.id) > (c.ordinal, &c.id)
                }
            });
        }
        let has_more = runs.len() > spec.limit;
        runs.truncate(spec.limit);
        let next_cursor = if has_more {
            super::criteria::encode_next_run_cursor(runs.last(), &spec, snapshot)?
        } else {
            None
        };
        let rows = self.encode_run_rows(&runs)?;
        crate::engine::api::json_response(
            200,
            serde_json::json!({
                "runs": rows,
                "next_cursor": next_cursor,
                "total": total,
                "bounded": true,
            }),
        )
    }

    fn encode_run_rows(
        &self,
        runs: &[&crate::engine::model::RunRecord],
    ) -> Result<Vec<serde_json::Value>, String> {
        runs.iter()
            .map(|run| {
                let mut value =
                    serde_json::to_value(run.view()).map_err(|_| "run view encoding failed")?;
                if let Some(object) = value.as_object_mut() {
                    object.insert("retries".into(), self.retry_children(&run.id));
                }
                Ok(value)
            })
            .collect()
    }
}
