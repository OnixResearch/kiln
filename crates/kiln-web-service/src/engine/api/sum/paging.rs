#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DispatchCursor {
    pub(super) version: u8,
    pub(super) snapshot: u64,
    pub(super) ordinal: u64,
    pub(super) id: String,
    pub(super) query: String,
    pub(super) order: String,
}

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

pub(super) fn normalize_outcome_filter(raw: &str) -> Option<&'static str> {
    match raw {
        "DomainFailure" => Some("domain_failure"),
        "TimedOut" => Some("timed_out"),
        "ProviderError" => Some("provider_error"),
        _ => match raw.to_ascii_lowercase().as_str() {
            "pending" => Some("pending"),
            "success" => Some("success"),
            "domain_failure" => Some("domain_failure"),
            "denied" => Some("denied"),
            "cancelled" => Some("cancelled"),
            "timed_out" => Some("timed_out"),
            "provider_error" => Some("provider_error"),
            "unknown" => Some("unknown"),
            _ => None,
        },
    }
}

pub(super) fn outcome_name(outcome: kiln_ci_core::domain::Outcome) -> &'static str {
    match outcome {
        kiln_ci_core::domain::Outcome::Pending => "pending",
        kiln_ci_core::domain::Outcome::Success => "success",
        kiln_ci_core::domain::Outcome::DomainFailure => "domain_failure",
        kiln_ci_core::domain::Outcome::Denied => "denied",
        kiln_ci_core::domain::Outcome::Cancelled => "cancelled",
        kiln_ci_core::domain::Outcome::TimedOut => "timed_out",
        kiln_ci_core::domain::Outcome::ProviderError => "provider_error",
        kiln_ci_core::domain::Outcome::Unknown => "unknown",
    }
}

fn decode_query_values<'a>(
    params: &std::collections::BTreeMap<&'a str, &str>,
) -> Result<std::collections::BTreeMap<&'a str, String>, ()> {
    params
        .iter()
        .filter(|(key, _)| **key != "cursor")
        .map(|(key, value)| match crate::engine::api::decoded(value) {
            Ok(v) if v.len() <= 256 && !v.bytes().any(|b| b.is_ascii_control()) => Ok((*key, v)),
            Ok(_) | Err(()) => Err(()),
        })
        .collect()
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
    let decoded_bytes =
        base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, raw)
            .ok()
            .filter(|v| v.len() <= 4096)?;
    let cursor: RollupCursor = serde_json::from_slice(&decoded_bytes).ok()?;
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
    let Ok(values) = decode_query_values(params) else {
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
                serde_json::to_vec(&c)
                    .map(|bytes| {
                        base64::Engine::encode(
                            &base64::engine::general_purpose::URL_SAFE_NO_PAD,
                            bytes,
                        )
                    })
                    .map_err(|_| "rollup cursor encoding failed".to_owned())
            })
            .transpose()?
    } else {
        None
    };
    Ok((targets, next_cursor, total))
}
