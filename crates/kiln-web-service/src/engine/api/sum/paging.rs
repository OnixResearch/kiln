pub(super) type DispatchCursor = crate::engine::api::SnapshotCursor;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RollupCursor {
    pub(super) version: u8,
    pub(super) subject_kind: String,
    pub(super) subject_id: String,
    pub(super) index: u16,
    pub(super) target: String,
    pub(super) query: String,
    pub(super) order: String,
}

pub(super) struct RollupPageQuery<'a> {
    pub(super) status_filter: Option<&'static str>,
    pub(super) order: &'a str,
    pub(super) limit: usize,
    pub(super) fingerprint: String,
    pub(super) cursor: Option<RollupCursor>,
}

fn parse_rollup_status(raw: Option<&str>) -> Result<Option<&'static str>, ()> {
    match raw {
        None => Ok(None),
        Some("pending") => Ok(Some("pending")),
        Some("active") => Ok(Some("active")),
        Some("success") => Ok(Some("success")),
        Some("failure") => Ok(Some("failure")),
        Some("unknown") => Ok(Some("unknown")),
        Some("skipped") => Ok(Some("skipped")),
        Some(_) => Err(()),
    }
}

fn decode_rollup_cursor(
    raw: &str,
    subject: (&str, &str),
    fingerprint: &str,
    order: &str,
    valid_anchor: impl Fn(&RollupCursor) -> bool,
) -> Option<RollupCursor> {
    let cursor: RollupCursor = crate::engine::api::decode_base64_cursor(raw)?;
    if cursor.version != 1
        || cursor.subject_kind != subject.0
        || cursor.subject_id != subject.1
        || cursor.query != fingerprint
        || cursor.order != order
        || !valid_anchor(&cursor)
    {
        return None;
    }
    Some(cursor)
}

pub(super) fn parse_rollup_query<'a>(
    params: &std::collections::BTreeMap<&str, &str>,
    subject_kind: &str,
    subject_id: &str,
    valid_anchor: impl Fn(&RollupCursor) -> bool,
) -> Result<Result<RollupPageQuery<'a>, crate::engine::ApiResponse>, String> {
    if params
        .keys()
        .any(|k| !matches!(*k, "status" | "order" | "limit" | "cursor"))
    {
        return Ok(Err(crate::engine::api::error(400, "query_invalid")?));
    }
    let Ok(values) = crate::engine::api::decode_non_cursor_params(params, 256) else {
        return Ok(Err(crate::engine::api::error(400, "query_invalid")?));
    };
    let order = match values.get("order").map(String::as_str) {
        None | Some("asc") => "asc",
        Some("desc") => "desc",
        Some(_) => return Ok(Err(crate::engine::api::error(400, "order_invalid")?)),
    };
    let limit = match values.get("limit").map(|v| v.parse::<usize>()).transpose() {
        Ok(Some(v)) if (1..=100).contains(&v) => v,
        Ok(None) => 50,
        _ => return Ok(Err(crate::engine::api::error(400, "page_bound")?)),
    };
    let Ok(status_filter) = parse_rollup_status(values.get("status").map(String::as_str)) else {
        return Ok(Err(crate::engine::api::error(
            400,
            "rollup_status_invalid",
        )?));
    };
    let fingerprint = crate::engine::identity(&values)?.as_str().to_owned();
    let cursor = match params.get("cursor") {
        None => None,
        Some(raw) => match decode_rollup_cursor(
            raw,
            (subject_kind, subject_id),
            &fingerprint,
            order,
            valid_anchor,
        ) {
            Some(c) => Some(c),
            None => return Ok(Err(crate::engine::api::error(400, "cursor_invalid")?)),
        },
    };
    Ok(Ok(RollupPageQuery {
        status_filter,
        order,
        limit,
        fingerprint,
        cursor,
    }))
}

pub(super) fn paginate_targets(
    mut targets: Vec<crate::rollups::RollupTargetView>,
    subject_kind: &str,
    subject_id: &str,
    query: &RollupPageQuery<'_>,
) -> Result<(Vec<crate::rollups::RollupTargetView>, Option<String>, usize), String> {
    if let Some(status_filter) = query.status_filter {
        targets.retain(|t| t.status == status_filter);
    }
    let total = targets.len();
    targets.sort_by(|left, right| {
        let ord = left
            .index
            .cmp(&right.index)
            .then(left.target.cmp(&right.target));
        if query.order == "desc" {
            ord.reverse()
        } else {
            ord
        }
    });
    if let Some(c) = &query.cursor {
        targets.retain(|t| {
            if query.order == "desc" {
                (t.index, t.target.as_str()) < (c.index, c.target.as_str())
            } else {
                (t.index, t.target.as_str()) > (c.index, c.target.as_str())
            }
        });
    }
    let has_more = targets.len() > query.limit;
    targets.truncate(query.limit);
    let next_cursor = if has_more {
        targets
            .last()
            .map(|last| {
                let c = RollupCursor {
                    version: 1,
                    subject_kind: subject_kind.to_owned(),
                    subject_id: subject_id.to_owned(),
                    index: last.index,
                    target: last.target.clone(),
                    query: query.fingerprint.clone(),
                    order: query.order.to_owned(),
                };
                crate::engine::api::encode_base64_cursor(&c, "rollup cursor encoding failed")
            })
            .transpose()?
    } else {
        None
    };
    Ok((targets, next_cursor, total))
}
