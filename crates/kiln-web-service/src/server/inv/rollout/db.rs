//! Read-only SQLite access and HTTP handler for campaign index and projections.

const MAX_CONTINUATION_ROW_BYTES: i64 = 64 * 1024;

fn campaign_scan_limit() -> Result<i64, &'static str> {
    i64::try_from(super::query::MAX_CAMPAIGN_INDEX_SCAN + 1)
        .map_err(|_| "campaign_projection_unavailable")
}

fn open_readonly_connection(
    database: &std::path::Path,
) -> Result<rusqlite::Connection, &'static str> {
    let connection = rusqlite::Connection::open_with_flags(
        database,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|_| "campaign_projection_unavailable")?;
    connection
        .busy_timeout(std::time::Duration::from_millis(
            super::super::CAMPAIGN_BUSY_TIMEOUT_MS,
        ))
        .map_err(|_| "campaign_projection_unavailable")?;
    connection
        .pragma_update(None, "query_only", true)
        .map_err(|_| "campaign_projection_unavailable")?;
    Ok(connection)
}

fn read_continuation_times(
    connection: &rusqlite::Connection,
) -> Result<std::collections::BTreeMap<String, Option<u64>>, &'static str> {
    if !super::super::table_exists(connection, "implementation_campaign_continuation")? {
        return Ok(std::collections::BTreeMap::new());
    }
    let scan_limit = campaign_scan_limit()?;
    let mut statement = connection
        .prepare(
            "SELECT campaign_id, CASE WHEN length(bytes) <= ?1 THEN bytes ELSE NULL END \
             FROM implementation_campaign_continuation ORDER BY campaign_id LIMIT ?2",
        )
        .map_err(|_| "campaign_projection_unavailable")?;
    let rows = statement
        .query_map(
            rusqlite::params![MAX_CONTINUATION_ROW_BYTES, scan_limit],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<Vec<u8>>>(1)?)),
        )
        .map_err(|_| "campaign_projection_unavailable")?;
    let mut times = std::collections::BTreeMap::new();
    for row in rows {
        if times.len() > super::query::MAX_CAMPAIGN_INDEX_SCAN {
            break;
        }
        let (campaign_id, bytes) = row.map_err(|_| "campaign_projection_unavailable")?;
        let Some(bytes) = bytes else {
            return Err("campaign_projection_record_invalid");
        };
        let record: kiln_core::implementation::continuation::ContinuationRecord =
            serde_json::from_slice(&bytes).map_err(|_| "campaign_projection_record_invalid")?;
        if record.campaign_id != campaign_id {
            return Err("campaign_projection_record_invalid");
        }
        times.insert(campaign_id, record.last_batch_ms);
    }
    Ok(times)
}

fn decode_campaign_row(
    row: (String, i64, i64, Option<Vec<u8>>),
    continuation_times: &std::collections::BTreeMap<String, Option<u64>>,
) -> Result<super::query::CampaignSummary, &'static str> {
    let (campaign_id, version, length, bytes) = row;
    if !(0..=super::super::MAX_CAMPAIGN_ROW_BYTES).contains(&length) {
        return Err("campaign_projection_record_invalid");
    }
    let Some(bytes) = bytes else {
        return Err("campaign_projection_record_invalid");
    };
    let store_version = u64::try_from(version).map_err(|_| "campaign_projection_record_invalid")?;
    let state: kiln_core::implementation::campaign::CampaignState =
        serde_json::from_slice(&bytes).map_err(|_| "campaign_projection_record_invalid")?;
    if state.contract.campaign_id != campaign_id {
        return Err("campaign_projection_record_invalid");
    }
    let last_batch_ms = continuation_times.get(&campaign_id).copied().flatten();
    Ok(super::query::summarize_campaign(
        &state,
        store_version,
        last_batch_ms,
    ))
}

pub(crate) fn read_campaign_index(
    database: &std::path::Path,
) -> Result<super::query::CampaignIndex, &'static str> {
    let connection = open_readonly_connection(database)?;
    if !super::super::table_exists(&connection, "implementation_campaign")? {
        return Ok(super::query::CampaignIndex {
            schema: super::query::CAMPAIGN_INDEX_SCHEMA,
            campaigns: Vec::new(),
            is_bounded: true,
            is_truncated: false,
        });
    }
    let continuation_times = read_continuation_times(&connection)?;
    let scan_limit = campaign_scan_limit()?;
    let mut statement = connection
        .prepare(
            "SELECT campaign_id, version, length(bytes), \
             CASE WHEN length(bytes) <= ?1 THEN bytes ELSE NULL END \
             FROM implementation_campaign ORDER BY campaign_id LIMIT ?2",
        )
        .map_err(|_| "campaign_projection_unavailable")?;
    let rows = statement
        .query_map(
            rusqlite::params![super::super::MAX_CAMPAIGN_ROW_BYTES, scan_limit],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, Option<Vec<u8>>>(3)?,
                ))
            },
        )
        .map_err(|_| "campaign_projection_unavailable")?;
    let mut summaries = Vec::with_capacity(super::query::MAX_CAMPAIGN_INDEX_ENTRIES);
    let mut has_overflow = false;
    for row in rows {
        if summaries.len() >= super::query::MAX_CAMPAIGN_INDEX_SCAN {
            has_overflow = true;
            break;
        }
        let raw = row.map_err(|_| "campaign_projection_unavailable")?;
        summaries.push(decode_campaign_row(raw, &continuation_times)?);
    }
    Ok(super::query::build_campaign_index(summaries, has_overflow))
}

fn serialize_campaign_body<T: serde::Serialize>(value: &T) -> crate::engine::ApiResponse {
    match serde_json::to_vec(value) {
        Ok(body) if body.len() <= super::super::MAXIMUM_RESPONSE_BYTES => {
            crate::engine::ApiResponse {
                status: 200,
                content_type: "application/json",
                body,
                download_name: None,
                headers: Vec::new(),
            }
        }
        _ => crate::server::error_response(503, "campaign_projection_byte_bound"),
    }
}

// r[impl kiln.dashboard.campaign.projection]
// r[impl kiln.implementation.campaign.index_route]
pub(crate) fn campaign_response(
    request: &crate::server::Request,
    context: &crate::server::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    let identity = match super::query::admit_campaign_request(
        &request.method,
        principal.role,
        &request.target,
    ) {
        Ok(identity) => identity,
        Err((status, code)) => return crate::server::error_response(status, code),
    };
    let Some(database) = context.implementation_work else {
        return crate::server::error_response(503, "campaign_projection_input_not_configured");
    };
    let Some(identity) = identity else {
        return match read_campaign_index(database) {
            Ok(index) => serialize_campaign_body(&index),
            Err(code) => crate::server::error_response(503, code),
        };
    };
    let projection = match crate::inventory::read_campaign_projection(database, &identity) {
        Ok(Some(projection)) => projection,
        Ok(None) => return crate::server::error_response(404, "campaign_projection_not_found"),
        Err(code) => return crate::server::error_response(503, &code),
    };
    // Resource observations have an independent authority/failure boundary.
    let inventory = context.inventory.and_then(|path| {
        crate::engine::host_time_ms()
            .ok()
            .and_then(|now| crate::inventory::read_inventory(path, &principal.id, now).ok())
    });
    match crate::inventory::campaign_projection::compose_resource_inventory(
        projection,
        inventory.as_ref(),
    ) {
        Ok(composed) => serialize_campaign_body(&composed),
        Err(code) => crate::server::error_response(503, &code),
    }
}
