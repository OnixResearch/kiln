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

pub(in crate::gateway) fn parse_work_list_query(
    query: Option<&str>,
    principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
) -> Result<crate::gateway::core::WorkListQuery, crate::gateway::core::ReplyErr> {
    let Some(raw) = query else {
        return Ok(crate::gateway::core::WorkListQuery::default());
    };
    if raw.is_empty() {
        return Ok(crate::gateway::core::WorkListQuery::default());
    }
    let mut filter = crate::gateway::core::WorkFilter::empty();
    let mut has_seen_filter = false;
    let mut has_seen_mine = false;
    let mut limit: Option<usize> = None;
    let mut cursor: Option<usize> = None;
    for pair in raw.split('&').filter(|part| !part.is_empty()) {
        apply_work_query_param(
            &mut filter,
            &mut has_seen_filter,
            &mut has_seen_mine,
            &mut limit,
            &mut cursor,
            pair,
            principal,
        )?;
    }
    Ok(crate::gateway::core::WorkListQuery {
        filter: has_seen_filter.then_some(filter),
        limit,
        cursor,
    })
}

fn apply_work_query_param(
    filter: &mut crate::gateway::core::WorkFilter,
    has_seen_filter: &mut bool,
    has_seen_mine: &mut bool,
    limit: &mut Option<usize>,
    cursor: &mut Option<usize>,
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
        "repo" if filter.repo.is_none() => {
            *has_seen_filter = true;
            filter.repo = Some(crate::gateway::core::diag::decode_query_repo(value)?);
        }
        "owner" if filter.owner.is_none() => {
            if value.is_empty() || value.len() > 128 || value.bytes().any(|b| b.is_ascii_control())
            {
                return Err(crate::gateway::core::err_reply(
                    400,
                    "fleet_query",
                    "owner must be non-empty single-line text within 128 bytes",
                ));
            }
            *has_seen_filter = true;
            filter.owner = Some(value.to_owned());
        }
        "tenant" if filter.tenant.is_none() => {
            let parsed = kiln_fleet_core::wire_types::TenantId::parse(value)
                .map_err(|msg| crate::gateway::core::err_reply(400, "fleet_query", msg))?;
            *has_seen_filter = true;
            filter.tenant = Some(parsed.into_inner());
        }
        "mine" if !*has_seen_mine => {
            *has_seen_mine = true;
            *has_seen_filter = true;
            match value {
                "true" => filter.mine_principal = Some(principal.display_name()),
                "false" => {}
                _ => {
                    return Err(crate::gateway::core::err_reply(
                        400,
                        "fleet_query",
                        "mine must be true or false",
                    ));
                }
            }
        }
        "limit" if limit.is_none() => {
            let parsed = value.parse::<usize>().map_err(|_| {
                crate::gateway::core::err_reply(
                    400,
                    "fleet_query",
                    "limit must be a positive integer",
                )
            })?;
            if parsed == 0 || parsed > crate::gateway::core::MAX_LISTED_WORK {
                return Err(crate::gateway::core::err_reply(
                    400,
                    "fleet_query",
                    format!(
                        "limit must be within 1..={}",
                        crate::gateway::core::MAX_LISTED_WORK
                    ),
                ));
            }
            *limit = Some(parsed);
        }
        "cursor" if cursor.is_none() => {
            if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err(crate::gateway::core::err_reply(
                    400,
                    "fleet_query",
                    "cursor must be an unsigned integer offset",
                ));
            }
            let parsed = value.parse::<usize>().map_err(|_| {
                crate::gateway::core::err_reply(
                    400,
                    "fleet_query",
                    "cursor must be an unsigned integer offset",
                )
            })?;
            *cursor = Some(parsed);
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
