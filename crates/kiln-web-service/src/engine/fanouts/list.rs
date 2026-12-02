#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PageCursor {
    version: u8,
    snapshot: u64,
    ordinal: u64,
    id: String,
    query: String,
    order: String,
}

struct PageQuery {
    order: String,
    limit: usize,
    runbook_filter: Option<String>,
    admission_filter: Option<kiln_core::implementation::FanoutAdmissionState>,
    fingerprint: String,
}

impl crate::engine::Engine {
    pub(in crate::engine) fn list_fanouts(
        &self,
        params: &std::collections::BTreeMap<&str, &str>,
    ) -> Result<crate::engine::ApiResponse, String> {
        let query = match parse_list_query(params)? {
            Ok(parsed) => parsed,
            Err(response) => return Ok(response),
        };
        let cursor = match decode_page_cursor(params.get("cursor").copied(), &query, self)? {
            Ok(parsed) => parsed,
            Err(response) => return Ok(response),
        };
        let snapshot = cursor.as_ref().map_or_else(
            || {
                self.state
                    .fanouts
                    .values()
                    .map(|item| item.ordinal)
                    .max()
                    .unwrap_or(0)
            },
            |parsed| parsed.snapshot,
        );
        let items = collect_matching_runs(self, &query, snapshot, cursor.as_ref());
        let total = items.total;
        let has_more = items.remaining.len() > query.limit;
        let page_items: Vec<&kiln_core::implementation::FanOutRun> =
            items.remaining.into_iter().take(query.limit).collect();
        let next_cursor =
            build_next_cursor(has_more, page_items.last().copied(), snapshot, &query)?;
        crate::engine::api::json_response(
            200,
            crate::fanouts::FanoutPage {
                schema: crate::fanouts::FANOUT_LIST_SCHEMA,
                fanouts: page_items
                    .into_iter()
                    .map(crate::fanouts::fanout_view)
                    .collect(),
                next_cursor,
                total,
                bounded: true,
            },
        )
    }

    pub(in crate::engine) fn get_fanout(
        &self,
        fanout_id: &str,
    ) -> Result<crate::engine::ApiResponse, String> {
        if !crate::fanouts::valid_fanout_id(fanout_id) {
            return crate::engine::api::error(400, "fanout_id_invalid");
        }
        let Some(fanout) = self.state.fanouts.get(fanout_id) else {
            return crate::engine::api::error(404, "fanout_not_found");
        };
        crate::engine::api::json_response(200, crate::fanouts::fanout_view(fanout))
    }
}

struct MatchingRuns<'a> {
    total: usize,
    remaining: Vec<&'a kiln_core::implementation::FanOutRun>,
}

fn collect_matching_runs<'a>(
    engine: &'a crate::engine::Engine,
    query: &PageQuery,
    snapshot: u64,
    cursor: Option<&PageCursor>,
) -> MatchingRuns<'a> {
    let mut items: Vec<&kiln_core::implementation::FanOutRun> = engine
        .state
        .fanouts
        .values()
        .filter(|item| item.ordinal <= snapshot)
        .filter(|item| {
            query
                .runbook_filter
                .as_deref()
                .is_none_or(|id| item.runbook_id == id)
        })
        .filter(|item| {
            query
                .admission_filter
                .is_none_or(|admission| item.admission == admission)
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
    if let Some(parsed) = cursor {
        items.retain(|item| {
            if query.order == "desc" {
                (item.ordinal, item.id.as_str()) < (parsed.ordinal, parsed.id.as_str())
            } else {
                (item.ordinal, item.id.as_str()) > (parsed.ordinal, parsed.id.as_str())
            }
        });
    }
    MatchingRuns {
        total,
        remaining: items,
    }
}

fn parse_list_query(
    params: &std::collections::BTreeMap<&str, &str>,
) -> Result<Result<PageQuery, crate::engine::ApiResponse>, String> {
    let has_unknown = params.keys().any(|key| {
        !matches!(
            *key,
            "runbook_id" | "admission" | "order" | "limit" | "cursor"
        )
    });
    if has_unknown {
        return crate::engine::api::error(400, "query_invalid").map(Err);
    }
    let values = match decode_query_values(params)? {
        Ok(decoded) => decoded,
        Err(response) => return Ok(Err(response)),
    };
    let order = values.get("order").map_or("desc", String::as_str);
    if !matches!(order, "asc" | "desc") {
        return crate::engine::api::error(400, "order_invalid").map(Err);
    }
    let limit = match values
        .get("limit")
        .map(|value| value.parse::<usize>())
        .transpose()
    {
        Ok(Some(value)) if (1..=100).contains(&value) => value,
        Ok(None) => 50,
        Ok(Some(_)) | Err(_) => return crate::engine::api::error(400, "page_bound").map(Err),
    };
    let runbook_filter = values.get("runbook_id").cloned();
    if runbook_filter
        .as_deref()
        .is_some_and(|id| !crate::runbooks::valid_runbook_id(id))
    {
        return crate::engine::api::error(400, "runbook_id_invalid").map(Err);
    }
    let admission_filter = match parse_admission_filter(values.get("admission").map(String::as_str))
    {
        Ok(filter) => filter,
        Err(()) => return crate::engine::api::error(400, "fanout_admission_invalid").map(Err),
    };
    let fingerprint = crate::engine::identity(&values)?.as_str().to_owned();
    Ok(Ok(PageQuery {
        order: order.to_owned(),
        limit,
        runbook_filter,
        admission_filter,
        fingerprint,
    }))
}

fn decode_query_values<'a>(
    params: &std::collections::BTreeMap<&'a str, &str>,
) -> Result<Result<std::collections::BTreeMap<&'a str, String>, crate::engine::ApiResponse>, String>
{
    let decoded: Result<std::collections::BTreeMap<&'a str, String>, ()> = params
        .iter()
        .filter(|(key, _)| **key != "cursor")
        .map(|(key, value)| {
            crate::engine::api::decoded(value)
                .ok()
                .filter(|item| {
                    item.len() <= 256 && !item.bytes().any(|byte| byte.is_ascii_control())
                })
                .map(|item| (*key, item))
                .ok_or(())
        })
        .collect();
    match decoded {
        Ok(values) => Ok(Ok(values)),
        Err(()) => crate::engine::api::error(400, "query_invalid").map(Err),
    }
}

fn parse_admission_filter(
    raw: Option<&str>,
) -> Result<Option<kiln_core::implementation::FanoutAdmissionState>, ()> {
    match raw {
        None => Ok(None),
        Some("open") => Ok(Some(kiln_core::implementation::FanoutAdmissionState::Open)),
        Some("paused") => Ok(Some(
            kiln_core::implementation::FanoutAdmissionState::Paused,
        )),
        Some("cancelled") => Ok(Some(
            kiln_core::implementation::FanoutAdmissionState::Cancelled,
        )),
        Some(_) => Err(()),
    }
}

fn decode_page_cursor(
    raw: Option<&str>,
    query: &PageQuery,
    engine: &crate::engine::Engine,
) -> Result<Result<Option<PageCursor>, crate::engine::ApiResponse>, String> {
    let Some(encoded) = raw else {
        return Ok(Ok(None));
    };
    let decoded_bytes =
        base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, encoded);
    let cursor: PageCursor = match decoded_bytes
        .ok()
        .filter(|bytes| bytes.len() <= 4096)
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
    {
        Some(parsed) => parsed,
        None => return crate::engine::api::error(400, "cursor_invalid").map(Err),
    };
    let is_invalid = cursor.version != 1
        || cursor.query != query.fingerprint
        || cursor.order != query.order
        || cursor.ordinal > cursor.snapshot
        || engine
            .state
            .fanouts
            .get(&cursor.id)
            .is_none_or(|item| item.ordinal != cursor.ordinal);
    if is_invalid {
        return crate::engine::api::error(400, "cursor_invalid").map(Err);
    }
    Ok(Ok(Some(cursor)))
}

fn build_next_cursor(
    has_more: bool,
    last_item: Option<&kiln_core::implementation::FanOutRun>,
    snapshot: u64,
    query: &PageQuery,
) -> Result<Option<String>, String> {
    if !has_more {
        return Ok(None);
    }
    let Some(last) = last_item else {
        return Ok(None);
    };
    let cursor = PageCursor {
        version: 1,
        snapshot,
        ordinal: last.ordinal,
        id: last.id.clone(),
        query: query.fingerprint.clone(),
        order: query.order.clone(),
    };
    let bytes =
        serde_json::to_vec(&cursor).map_err(|_| "fanout cursor encoding failed".to_owned())?;
    Ok(Some(base64::Engine::encode(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
        bytes,
    )))
}
