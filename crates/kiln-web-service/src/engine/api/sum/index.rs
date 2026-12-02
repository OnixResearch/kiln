struct DispatchQuery {
    order: &'static str,
    limit: usize,
    runbook_filter: Option<String>,
    outcome_filter: Option<&'static str>,
    fingerprint: String,
}

fn parse_dispatch_query(
    params: &std::collections::BTreeMap<&str, &str>,
) -> Result<Result<DispatchQuery, crate::engine::ApiResponse>, String> {
    if params
        .keys()
        .any(|k| !matches!(*k, "runbook_id" | "outcome" | "order" | "limit" | "cursor"))
    {
        return Ok(Err(crate::engine::api::error(400, "query_invalid")?));
    }
    let values = match params
        .iter()
        .filter(|(key, _)| **key != "cursor")
        .map(|(key, value)| match crate::engine::api::decoded(value) {
            Ok(v) if v.len() <= 256 && !v.bytes().any(|b| b.is_ascii_control()) => Ok((*key, v)),
            Ok(_) | Err(()) => Err(()),
        })
        .collect::<Result<std::collections::BTreeMap<_, _>, ()>>()
    {
        Ok(v) => v,
        Err(()) => return Ok(Err(crate::engine::api::error(400, "query_invalid")?)),
    };
    let order = match values.get("order").map(String::as_str) {
        None | Some("desc") => "desc",
        Some("asc") => "asc",
        Some(_) => return Ok(Err(crate::engine::api::error(400, "order_invalid")?)),
    };
    let limit = match values.get("limit").map(|v| v.parse::<usize>()).transpose() {
        Ok(Some(v)) if (1..=100).contains(&v) => v,
        Ok(None) => 50,
        _ => return Ok(Err(crate::engine::api::error(400, "page_bound")?)),
    };
    let runbook_filter = values.get("runbook_id").cloned();
    if runbook_filter
        .as_deref()
        .is_some_and(|id| !crate::runbooks::valid_runbook_id(id))
    {
        return Ok(Err(crate::engine::api::error(400, "runbook_id_invalid")?));
    }
    let outcome_filter = match values.get("outcome").map(String::as_str) {
        None => None,
        Some(raw) => match super::paging::normalize_outcome_filter(raw) {
            Some(norm) => Some(norm),
            None => return Ok(Err(crate::engine::api::error(400, "outcome_invalid")?)),
        },
    };
    let fingerprint = crate::engine::identity(&values)?.as_str().to_owned();
    Ok(Ok(DispatchQuery {
        order,
        limit,
        runbook_filter,
        outcome_filter,
        fingerprint,
    }))
}

fn decode_dispatch_cursor(
    raw: &str,
    query: &DispatchQuery,
    runs: &std::collections::BTreeMap<String, crate::engine::model::RunRecord>,
) -> Option<super::paging::DispatchCursor> {
    let decoded_bytes =
        base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, raw)
            .ok()
            .filter(|v| v.len() <= 4096)?;
    let cursor: super::paging::DispatchCursor = serde_json::from_slice(&decoded_bytes).ok()?;
    if cursor.version != 1
        || cursor.query != query.fingerprint
        || cursor.order != query.order
        || cursor.ordinal > cursor.snapshot
        || runs.get(&cursor.id).is_none_or(|r| {
            r.ordinal != cursor.ordinal || r.runbook.is_none() || r.fanout_run_id.is_some()
        })
    {
        return None;
    }
    Some(cursor)
}

fn encode_dispatch_cursor(
    last: Option<&&crate::engine::model::RunRecord>,
    query: &DispatchQuery,
    snapshot: u64,
) -> Result<Option<String>, String> {
    let Some(run) = last else {
        return Ok(None);
    };
    let encoded = serde_json::to_vec(&super::paging::DispatchCursor {
        version: 1,
        snapshot,
        ordinal: run.ordinal,
        id: run.id.clone(),
        query: query.fingerprint.clone(),
        order: query.order.to_owned(),
    })
    .map_err(|_| "dispatch cursor encoding failed")?;
    Ok(Some(base64::Engine::encode(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
        encoded,
    )))
}

fn filter_and_sort_dispatches<'a>(
    runs: &'a std::collections::BTreeMap<String, crate::engine::model::RunRecord>,
    query: &DispatchQuery,
    cursor: Option<&super::paging::DispatchCursor>,
    snapshot: u64,
) -> (Vec<&'a crate::engine::model::RunRecord>, usize) {
    let mut items: Vec<&crate::engine::model::RunRecord> = runs
        .values()
        .filter(|r| r.runbook.is_some() && r.fanout_run_id.is_none() && r.ordinal <= snapshot)
        .filter(|r| {
            query
                .runbook_filter
                .as_deref()
                .is_none_or(|id| r.runbook.as_ref().is_some_and(|rb| rb.runbook_id == id))
        })
        .filter(|r| {
            query
                .outcome_filter
                .is_none_or(|o| super::paging::outcome_name(r.outcome()) == o)
        })
        .collect();
    let total = items.len();
    items.sort_by(|left, right| {
        let ord = left
            .ordinal
            .cmp(&right.ordinal)
            .then(left.id.cmp(&right.id));
        if query.order == "desc" {
            ord.reverse()
        } else {
            ord
        }
    });
    if let Some(c) = cursor {
        items.retain(|r| {
            if query.order == "desc" {
                (r.ordinal, r.id.as_str()) < (c.ordinal, c.id.as_str())
            } else {
                (r.ordinal, r.id.as_str()) > (c.ordinal, c.id.as_str())
            }
        });
    }
    (items, total)
}

impl crate::engine::Engine {
    pub(crate) fn list_runbook_dispatches(
        &self,
        params: &std::collections::BTreeMap<&str, &str>,
        impl_work: &crate::rollups::ImplementationWorkIndex,
    ) -> Result<crate::engine::ApiResponse, String> {
        let query = match parse_dispatch_query(params)? {
            Ok(v) => v,
            Err(resp) => return Ok(resp),
        };
        let cursor = match params.get("cursor") {
            None => None,
            Some(raw) => match decode_dispatch_cursor(raw, &query, &self.state.runs) {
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
                .filter(|r| r.runbook.is_some() && r.fanout_run_id.is_none())
                .map(|r| r.ordinal)
                .max()
                .unwrap_or(0),
        };
        let (items, total) =
            filter_and_sort_dispatches(&self.state.runs, &query, cursor.as_ref(), snapshot);
        let has_more = items.len() > query.limit;
        let page_items: Vec<&crate::engine::model::RunRecord> =
            items.into_iter().take(query.limit).collect();
        let next_cursor = if has_more {
            encode_dispatch_cursor(page_items.last(), &query, snapshot)?
        } else {
            None
        };
        let dispatches: Vec<crate::rollups::RunbookDispatchSummary> = page_items
            .into_iter()
            .filter_map(|run| self.build_dispatch_summary(run, impl_work))
            .collect();
        crate::engine::api::json_response(
            200,
            crate::rollups::RunbookDispatchPage {
                schema: crate::rollups::RUNBOOK_DISPATCHES_VIEW_SCHEMA,
                dispatches,
                next_cursor,
                total,
                bounded: true,
                grants_authority: false,
                non_claims: crate::rollups::ROLLUP_NON_CLAIMS.to_vec(),
            },
        )
    }

    fn build_dispatch_summary(
        &self,
        run: &crate::engine::model::RunRecord,
        impl_work: &crate::rollups::ImplementationWorkIndex,
    ) -> Option<crate::rollups::RunbookDispatchSummary> {
        let rb = run.runbook.as_ref()?;
        let status = crate::rollups::outcome_to_rollup_status(run.outcome());
        let source_revision = run.source.exact_revision.native_id.as_str().to_owned();
        let repository = run.source.repository.native_id.as_str();
        let patchgate = crate::rollups::extract_patchgate_receipt(Some(run), status);
        let verification = crate::rollups::extract_verification_receipt(
            Some(run),
            status,
            &run.project_id,
            repository,
            &source_revision,
            &self.state.runs,
            impl_work,
        );
        let (_, prs) = crate::rollups::extract_pull_requests(
            Some(run),
            status,
            &run.project_id,
            repository,
            &source_revision,
            impl_work,
        );
        Some(crate::rollups::RunbookDispatchSummary {
            run_id: run.id.clone(),
            ordinal: run.ordinal,
            runbook_id: rb.runbook_id.clone(),
            mode: rb.mode,
            target: rb.target.clone(),
            project_id: run.project_id.clone(),
            source_revision,
            outcome: run.outcome(),
            phase: run.phase.clone(),
            status,
            lattice_bundle_id: rb.lattice_bundle_id.clone(),
            lattice_workflow_name: rb.lattice_workflow_name.clone(),
            lattice_workflow_revision: rb.lattice_workflow_revision.clone(),
            params_identity: rb.params_identity.clone(),
            created_at_ms: run.created_at_ms,
            completed_at_ms: run.completed_at_ms,
            patchgate_receipt_state: patchgate.state,
            verification_receipt_state: verification.state,
            pull_request_count: prs.len(),
        })
    }
}
