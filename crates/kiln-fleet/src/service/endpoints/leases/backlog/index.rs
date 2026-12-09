//! Work attribution cache, fleet CAS checks, and work list query filtering.

impl crate::gateway::core::Service {
    pub(in crate::gateway) fn work_meta_for(
        &self,
        work_id: &str,
    ) -> Option<crate::gateway::core::WorkMeta> {
        self.work_meta
            .lock()
            .ok()
            .and_then(|guard| guard.get(work_id).cloned())
    }

    pub(in crate::gateway) fn record_work_meta(
        &self,
        work_id: &str,
        tenant: Option<String>,
        owner: String,
    ) {
        if let Ok(mut guard) = self.work_meta.lock() {
            if guard.len() >= crate::gateway::core::MAX_WORK_META_ENTRIES
                && !guard.contains_key(work_id)
                && let Some(first_key) = guard.keys().next().cloned()
            {
                let _evicted = guard.remove(&first_key);
            }
            let _replaced = guard.insert(
                work_id.to_owned(),
                crate::gateway::core::WorkMeta { tenant, owner },
            );
        }
    }

    pub(in crate::gateway) fn propagate_work_meta(&self, old_work_id: &str, new_work_id: &str) {
        if old_work_id == new_work_id {
            return;
        }
        if let Ok(mut guard) = self.work_meta.lock()
            && let Some(meta) = guard.get(old_work_id).cloned()
        {
            let _replaced = guard.insert(new_work_id.to_owned(), meta);
        }
    }

    pub(in crate::gateway) fn current_fleet_rv(
        &self,
    ) -> Result<u64, crate::gateway::core::ReplyErr> {
        if let Some(rv) = self.store.fleet_head_rv_read_only() {
            return Ok(rv);
        }
        let mut pool = self.open("GET /v1/snapshot")?;
        crate::gateway::core::checked_out_mut(&mut pool)?
            .fleet_head_rv()
            .map_err(|error| crate::gateway::core::diag::store_error(&error).into())
    }

    pub(in crate::gateway) fn check_fleet_cas(
        &self,
        expected_rv: Option<u64>,
        current_rv: u64,
    ) -> Result<(), crate::gateway::core::ReplyErr> {
        let Some(expected) = expected_rv else {
            return Ok(());
        };
        if expected == current_rv {
            Ok(())
        } else {
            Err(crate::http::Response::new(
                409,
                serde_json::json!({
                    "code": "fleet_cas_conflict",
                    "error": format!(
                        "fleet resource version conflict: expected rv {expected}, current rv {current_rv}"
                    ),
                    "expected_rv": expected,
                    "current_rv": current_rv,
                }),
            )
            .into())
        }
    }
}

pub(in crate::gateway) fn find_work_repository(
    implementer: &mut kiln_implementer::Implementer,
    work_id: &kiln_types::ContentId,
) -> Result<Option<String>, crate::gateway::core::ReplyErr> {
    let ledger = implementer
        .work()
        .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
    Ok(ledger
        .current()
        .find(|work| work.identity().is_ok_and(|id| &id == work_id))
        .map(|work| work.repository.clone()))
}

/// Maximum page limit accepted by `GET /v1/work?limit=...`.
pub(super) const MAX_WORK_PAGE_LIMIT: usize = 200;

/// Parsed query options for `GET /v1/work`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct WorkEndpointQuery {
    pub(super) base: crate::gateway::core::WorkListQuery,
    pub(super) actionable_only: bool,
    pub(super) compact: bool,
    pub(super) offset: Option<usize>,
}

struct WorkQueryAccumulator {
    filter: crate::gateway::core::WorkFilter,
    has_seen_filter: bool,
    has_seen_mine: bool,
    actionable_only: Option<bool>,
    compact: Option<bool>,
    limit: Option<usize>,
    offset: Option<usize>,
    cursor: Option<usize>,
}

impl WorkQueryAccumulator {
    const fn new() -> Self {
        Self {
            filter: crate::gateway::core::WorkFilter::empty(),
            has_seen_filter: false,
            has_seen_mine: false,
            actionable_only: None,
            compact: None,
            limit: None,
            offset: None,
            cursor: None,
        }
    }
}

pub(super) fn parse_work_endpoint_query(
    query: Option<&str>,
    principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
) -> Result<WorkEndpointQuery, crate::gateway::core::ReplyErr> {
    let Some(raw) = query else {
        return Ok(WorkEndpointQuery::default());
    };
    if raw.is_empty() {
        return Ok(WorkEndpointQuery::default());
    }
    let mut acc = WorkQueryAccumulator::new();
    for pair in raw.split('&').filter(|part| !part.is_empty()) {
        apply_work_query_param(&mut acc, pair, principal)?;
    }
    if acc.offset.is_some() && acc.cursor.is_some() {
        return Err(crate::gateway::core::err_reply(
            400,
            "fleet_query",
            "offset and cursor cannot both be specified",
        ));
    }
    Ok(WorkEndpointQuery {
        base: crate::gateway::core::WorkListQuery {
            filter: acc.has_seen_filter.then_some(acc.filter),
            limit: acc.limit,
            cursor: acc.cursor,
        },
        actionable_only: acc.actionable_only.unwrap_or(false),
        compact: acc.compact.unwrap_or(false),
        offset: acc.offset,
    })
}

fn parse_bool_param(key: &str, value: &str) -> Result<bool, crate::gateway::core::ReplyErr> {
    match value {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(crate::gateway::core::err_reply(
            400,
            "fleet_query",
            format!("{key} must be true or false"),
        )),
    }
}

fn parse_unsigned_offset(key: &str, value: &str) -> Result<usize, crate::gateway::core::ReplyErr> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(crate::gateway::core::err_reply(
            400,
            "fleet_query",
            format!("{key} must be an unsigned integer offset"),
        ));
    }
    value.parse::<usize>().map_err(|_| {
        crate::gateway::core::err_reply(
            400,
            "fleet_query",
            format!("{key} must be an unsigned integer offset"),
        )
    })
}

fn apply_work_query_param(
    acc: &mut WorkQueryAccumulator,
    pair: &str,
    principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
) -> Result<(), crate::gateway::core::ReplyErr> {
    let Some((key, value)) = pair.split_once('=') else {
        return Err(crate::gateway::core::err_reply(
            400,
            "fleet_query",
            "malformed query parameter",
        ));
    };
    match key {
        "repo" if acc.filter.repo.is_none() => {
            acc.has_seen_filter = true;
            acc.filter.repo = Some(crate::gateway::core::diag::decode_query_repo(value)?);
        }
        "owner" if acc.filter.owner.is_none() => {
            if value.is_empty() || value.len() > 128 || value.bytes().any(|b| b.is_ascii_control())
            {
                return Err(crate::gateway::core::err_reply(
                    400,
                    "fleet_query",
                    "owner must be non-empty single-line text within 128 bytes",
                ));
            }
            acc.has_seen_filter = true;
            acc.filter.owner = Some(value.to_owned());
        }
        "tenant" if acc.filter.tenant.is_none() => {
            let parsed = kiln_fleet_core::wire_types::TenantId::parse(value)
                .map_err(|msg| crate::gateway::core::err_reply(400, "fleet_query", msg))?;
            acc.has_seen_filter = true;
            acc.filter.tenant = Some(parsed.into_inner());
        }
        "mine" if !acc.has_seen_mine => {
            acc.has_seen_mine = true;
            acc.has_seen_filter = true;
            if parse_bool_param("mine", value)? {
                acc.filter.mine_principal = Some(principal.display_name());
            }
        }
        "actionable_only" if acc.actionable_only.is_none() => {
            acc.actionable_only = Some(parse_bool_param("actionable_only", value)?);
        }
        "compact" if acc.compact.is_none() => {
            acc.compact = Some(parse_bool_param("compact", value)?);
        }
        "limit" if acc.limit.is_none() => {
            if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err(crate::gateway::core::err_reply(
                    400,
                    "fleet_query",
                    "limit must be a positive integer",
                ));
            }
            let parsed = value.parse::<usize>().map_err(|_| {
                crate::gateway::core::err_reply(
                    400,
                    "fleet_query",
                    "limit must be a positive integer",
                )
            })?;
            if parsed == 0 || parsed > MAX_WORK_PAGE_LIMIT {
                return Err(crate::gateway::core::err_reply(
                    400,
                    "fleet_query",
                    format!("limit must be within 1..={MAX_WORK_PAGE_LIMIT}"),
                ));
            }
            acc.limit = Some(parsed);
        }
        "offset" if acc.offset.is_none() => {
            acc.offset = Some(parse_unsigned_offset("offset", value)?);
        }
        "cursor" if acc.cursor.is_none() => {
            acc.cursor = Some(parse_unsigned_offset("cursor", value)?);
        }
        _ => {
            return Err(crate::gateway::core::err_reply(
                400,
                "fleet_query",
                format!("duplicate or unknown query parameter `{key}`"),
            ));
        }
    }
    Ok(())
}

pub(in crate::gateway) fn work_matches_filter(
    filter: &crate::gateway::core::WorkFilter,
    repository: &str,
    owner: &str,
    actor: &str,
    tenant: &str,
) -> bool {
    if let Some(ref repo) = filter.repo
        && !repository.eq_ignore_ascii_case(repo)
    {
        return false;
    }
    if let Some(ref wanted_owner) = filter.owner
        && !owner.eq_ignore_ascii_case(wanted_owner)
        && !actor.eq_ignore_ascii_case(wanted_owner)
    {
        return false;
    }
    if let Some(ref mine) = filter.mine_principal
        && !owner.eq_ignore_ascii_case(mine)
        && !actor.eq_ignore_ascii_case(mine)
    {
        return false;
    }
    if let Some(ref wanted_tenant) = filter.tenant
        && !tenant.eq_ignore_ascii_case(wanted_tenant)
    {
        return false;
    }
    true
}
