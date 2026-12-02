//! Paginated COB inventory listing, search filtering, and snapshot cursor validation.

struct CollectedInventory {
    objects: Vec<super::store::Object>,
    repositories: Vec<serde_json::Value>,
    is_complete: bool,
}

fn collect_inventory(
    profile: &super::Profile,
    repository: &str,
) -> Result<CollectedInventory, Result<crate::engine::ApiResponse, String>> {
    let mut objects = Vec::new();
    let mut repositories = Vec::with_capacity(profile.repositories.len());
    let mut is_complete = true;
    for policy in &profile.repositories {
        if !repository.is_empty() && policy.id != repository {
            continue;
        }
        match super::store::inventory(policy) {
            Ok(mut rows) => {
                if objects.len().saturating_add(rows.len()) > super::MAX_OBJECTS {
                    return Err(crate::engine::api::error(503, "cob_inventory_bound"));
                }
                repositories.push(serde_json::json!({
                    "id": policy.id,
                    "label": policy.label,
                    "repository_id": policy.repository_id,
                    "status": "available",
                    "objects": rows.len(),
                }));
                objects.append(&mut rows);
            }
            Err(()) => {
                is_complete = false;
                repositories.push(serde_json::json!({
                    "id": policy.id,
                    "label": policy.label,
                    "repository_id": policy.repository_id,
                    "status": "unavailable",
                    "objects": null,
                }));
            }
        }
    }
    objects.sort_by(|left, right| {
        (&left.repository, &left.type_name, &left.object_id).cmp(&(
            &right.repository,
            &right.type_name,
            &right.object_id,
        ))
    });
    Ok(CollectedInventory {
        objects,
        repositories,
        is_complete,
    })
}

fn matches_query(row: &super::store::Object, type_name: &str, needle: &str) -> bool {
    if !type_name.is_empty() && row.type_name != type_name {
        return false;
    }
    if needle.is_empty() {
        return true;
    }
    row.root_summary
        .as_ref()
        .is_some_and(|summary| summary.to_lowercase().contains(needle))
        || [
            &row.title,
            &row.object_id,
            &row.repository,
            &row.repository_label,
            &row.repository_id,
            &row.type_name,
            &row.author,
        ]
        .iter()
        .any(|value| value.to_lowercase().contains(needle))
}

fn parse_cursor(
    cursor: Option<&str>,
    snapshot: &str,
    total_len: usize,
    limit: usize,
) -> Result<usize, Result<crate::engine::ApiResponse, String>> {
    let Some(cursor) = cursor else {
        return Ok(0);
    };
    let Some((identity, offset_text)) = cursor.split_once(':') else {
        return Err(crate::engine::api::error(409, "cob_snapshot_changed"));
    };
    if identity != snapshot {
        return Err(crate::engine::api::error(409, "cob_snapshot_changed"));
    }
    match offset_text.parse::<usize>() {
        Ok(offset) if offset > 0 && offset < total_len && offset.checked_rem(limit) == Some(0) => {
            Ok(offset)
        }
        Ok(_) | Err(_) => Err(crate::engine::api::error(400, "cursor_invalid")),
    }
}

fn compute_snapshot(
    parsed: &super::http::ParsedQuery,
    search: &str,
    limit: usize,
    collected: &CollectedInventory,
) -> Result<String, String> {
    let encoded = serde_json::to_vec(&(
        parsed.repository.as_str(),
        parsed.type_name.as_str(),
        search,
        limit,
        &collected.objects,
        &collected.repositories,
    ))
    .map_err(|_| "COB snapshot encoding failed")?;
    Ok(blake3::hash(&encoded).to_hex().to_string())
}

fn available_repositories(profile: &super::Profile) -> Vec<serde_json::Value> {
    profile
        .repositories
        .iter()
        .map(|policy| {
            serde_json::json!({
                "id": policy.id,
                "label": policy.label,
                "repository_id": policy.repository_id,
            })
        })
        .collect()
}

pub(super) fn read_list(
    profile: &super::Profile,
    parsed: &super::http::ParsedQuery,
) -> Result<crate::engine::ApiResponse, String> {
    let limit = match parsed.values.get("limit") {
        None => super::DEFAULT_PAGE_LIMIT,
        Some(value) => match value.parse::<usize>() {
            Ok(limit) if (1..=super::MAX_PAGE_LIMIT).contains(&limit) => limit,
            Ok(_) | Err(_) => return crate::engine::api::error(400, "page_limit_invalid"),
        },
    };
    let search = parsed.values.get("q").map_or("", String::as_str);
    let collected = match collect_inventory(profile, &parsed.repository) {
        Ok(collected) => collected,
        Err(response) => return response,
    };
    let snapshot = compute_snapshot(parsed, search, limit, &collected)?;
    let needle = search.to_lowercase();
    let filtered: Vec<_> = collected
        .objects
        .into_iter()
        .filter(|row| matches_query(row, &parsed.type_name, &needle))
        .collect();
    let offset = match parse_cursor(
        parsed.values.get("cursor").map(String::as_str),
        &snapshot,
        filtered.len(),
        limit,
    ) {
        Ok(offset) => offset,
        Err(response) => return response,
    };
    let next = offset.saturating_add(limit);
    let next_cursor = (next < filtered.len()).then(|| format!("{snapshot}:{next}"));
    let slice = filtered
        .get(offset..next.min(filtered.len()))
        .ok_or("COB page range rejected")?;
    crate::engine::api::json_response(
        200,
        serde_json::json!({
            "configured": true,
            "complete": collected.is_complete,
            "repositories": available_repositories(profile),
            "sources": collected.repositories,
            "types": super::types(),
            "objects": slice,
            "total": filtered.len(),
            "next_cursor": next_cursor,
            "snapshot": snapshot,
            "non_claims": super::NON_CLAIMS,
        }),
    )
}
