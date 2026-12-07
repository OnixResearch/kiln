//! Row decoding and validation helpers for tokens, approvals, and remediation attempts.

use super::*;

pub(crate) fn decode_api_token_row(row: &rusqlite::Row<'_>) -> Result<ApiTokenRecord, String> {
    let token_id: String = row.get(0).map_err(text)?;
    let label: String = row.get(1).map_err(text)?;
    let owner: String = row.get(2).map_err(text)?;
    let role_raw: String = row.get(3).map_err(text)?;
    let allowed_repos_json: String = row.get(4).map_err(text)?;
    let digest_blake3: String = row.get(5).map_err(text)?;
    let created_ms = i64_to_u64(row.get(6).map_err(text)?)?;
    let expires_ms = i64_to_u64(row.get(7).map_err(text)?)?;
    let revoked_at_ms = row
        .get::<_, Option<i64>>(8)
        .map_err(text)?
        .map(i64_to_u64)
        .transpose()?;
    let role: TokenRole = decode_enum_tag(&role_raw)?;
    let allowed_repos: Vec<String> = serde_json::from_str(&allowed_repos_json).map_err(text)?;
    Ok(ApiTokenRecord {
        token_id,
        label,
        owner,
        role,
        allowed_repos,
        digest_blake3,
        created_ms,
        expires_ms,
        revoked_at_ms,
    })
}

pub(crate) fn decode_pr_approval_row(row: &rusqlite::Row<'_>) -> Result<PrApprovalRecord, String> {
    let approval_id: String = row.get(0).map_err(text)?;
    let repository: String = row.get(1).map_err(text)?;
    let pull_request_number = i64_to_u64(row.get(2).map_err(text)?)?;
    let candidate_id: String = row.get(3).map_err(text)?;
    let revision: String = row.get(4).map_err(text)?;
    let author: String = row.get(5).map_err(text)?;
    let association_raw: String = row.get(6).map_err(text)?;
    let status_raw: String = row.get(7).map_err(text)?;
    let decided_by: Option<String> = row.get(8).map_err(text)?;
    let decided_ms = row
        .get::<_, Option<i64>>(9)
        .map_err(text)?
        .map(i64_to_u64)
        .transpose()?;
    let reason: Option<String> = row.get(10).map_err(text)?;
    let created_ms = i64_to_u64(row.get(11).map_err(text)?)?;
    let association: AuthorAssociation = decode_enum_tag(&association_raw)?;
    let status: PrApprovalStatus = decode_enum_tag(&status_raw)?;
    Ok(PrApprovalRecord {
        approval_id,
        repository,
        pull_request_number,
        candidate_id,
        revision,
        author,
        association,
        status,
        decided_by,
        decided_ms,
        reason,
        created_ms,
    })
}

pub(crate) struct RemediationAttemptRow<'a> {
    pub(crate) record: &'a RemediationAttemptRecord,
    pub(crate) repository: &'a str,
    pub(crate) branch: &'a str,
    pub(crate) revision: &'a str,
    pub(crate) finished_ms: Option<u64>,
    pub(crate) work_identity: Option<&'a str>,
    pub(crate) prompt_summary: &'a str,
}

pub(crate) fn is_bounded_ascii_token(value: &str, max_bytes: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_bytes
        && value.bytes().all(|byte| byte.is_ascii_graphic())
}

pub(crate) fn validate_remediation_prompt_summary(prompt_summary: &str) -> Result<(), String> {
    if prompt_summary.len() > MAX_REMEDIATION_PROMPT_BYTES {
        return Err("remediation prompt_summary exceeds MAX_REMEDIATION_PROMPT_BYTES".to_owned());
    }
    if prompt_summary
        .chars()
        .any(|ch| ch.is_control() && !ch.is_whitespace())
    {
        return Err(
            "remediation prompt_summary contains non-whitespace control characters".to_owned(),
        );
    }
    if prompt_summary.trim().is_empty() {
        return Err("remediation prompt_summary must not be empty or whitespace-only".to_owned());
    }
    Ok(())
}

pub(crate) fn validate_remediation_attempt_row(
    row: &RemediationAttemptRow<'_>,
) -> Result<(), String> {
    if !is_bounded_ascii_token(&row.record.fingerprint, MAX_REMEDIATION_FINGERPRINT_BYTES) {
        return Err("remediation fingerprint must be a bounded non-empty ASCII token".to_owned());
    }
    if !is_bounded_ascii_token(&row.record.candidate_id, MAX_CANDIDATE_ID_BYTES) {
        return Err("remediation candidate_id must be a bounded non-empty ASCII token".to_owned());
    }
    if row.record.attempt_number == 0 {
        return Err("remediation attempt_number must be at least 1".to_owned());
    }
    if !is_bounded_ascii_token(row.repository, MAX_REPOSITORY_BYTES) {
        return Err("remediation repository must be a bounded non-empty ASCII token".to_owned());
    }
    if !is_bounded_ascii_token(row.branch, MAX_BRANCH_BYTES) {
        return Err("remediation branch must be a bounded non-empty ASCII token".to_owned());
    }
    if !is_bounded_ascii_token(row.revision, MAX_REVISION_BYTES) {
        return Err("remediation revision must be a bounded non-empty ASCII token".to_owned());
    }
    if let Some(work_identity) = row.work_identity
        && !is_bounded_ascii_token(work_identity, MAX_REMEDIATION_WORK_IDENTITY_BYTES)
    {
        return Err("remediation work_identity must be a bounded non-empty ASCII token".to_owned());
    }
    validate_remediation_prompt_summary(row.prompt_summary)?;
    Ok(())
}

pub(crate) fn validate_work_priority(priority: u16) -> Result<u8, String> {
    u8::try_from(priority)
        .ok()
        .filter(|value| *value >= 1)
        .ok_or_else(|| {
            format!("work_priority_invalid: priority must be between 1 and {MAX_WORK_PRIORITY}")
        })
}

pub(crate) fn operator_work_native_id(
    repository: &str,
    title: &str,
    requested_outcome: &str,
) -> String {
    let mut hasher = blake3::Hasher::new();
    for field in [
        OPERATOR_WORK_IDENTITY_DOMAIN,
        repository,
        title,
        requested_outcome,
    ] {
        let len = u32::try_from(field.len()).unwrap_or(u32::MAX);
        hasher.update(&len.to_be_bytes());
        hasher.update(field.as_bytes());
    }
    hasher.finalize().to_hex().to_string()
}

pub(crate) fn default_operator_verification_profile() -> ContentId {
    let hex = blake3::hash(b"kiln.operator.verification-profile.v1")
        .to_hex()
        .to_string();
    ContentId::from_blake3_hex(hex).unwrap_or_else(|_| unreachable!())
}

pub(crate) fn truncate_utf8_bytes(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_owned();
    }
    let mut end = max_bytes;
    while !value.is_char_boundary(end) && end > 0 {
        end -= 1;
    }
    value.get(..end).unwrap_or_default().to_owned()
}

pub(crate) fn remediation_attempt_key(fingerprint: &str, attempt_number: u32) -> String {
    format!("{fingerprint}:{attempt_number}")
}

pub(crate) fn remediation_work_identity(
    attempt_key: &str,
    candidate_id: &str,
) -> Result<String, String> {
    let mut hasher = blake3::Hasher::new();
    for field in [REMEDIATION_WORK_IDENTITY_DOMAIN, attempt_key, candidate_id] {
        let len = u32::try_from(field.len())
            .map_err(|_| "remediation work_identity input exceeds encoding bound".to_owned())?;
        hasher.update(&len.to_be_bytes());
        hasher.update(field.as_bytes());
    }
    Ok(hasher.finalize().to_hex().to_string())
}

pub(crate) fn decode_remediation_attempt_row(
    row: &rusqlite::Row<'_>,
) -> Result<RemediationAttemptRecord, String> {
    let fingerprint: String = row.get(0).map_err(text)?;
    let candidate_id: String = row.get(1).map_err(text)?;
    let attempt_number_raw: i64 = row.get(2).map_err(text)?;
    let attempt_number = u32::try_from(attempt_number_raw).map_err(text)?;
    let started_ms = i64_to_u64(row.get(3).map_err(text)?)?;
    let active_raw: i64 = row.get(4).map_err(text)?;
    let active = match active_raw {
        0 => false,
        1 => true,
        other => {
            return Err(format!(
                "invalid fleet_remediation_attempts active flag: {other}"
            ));
        }
    };
    Ok(RemediationAttemptRecord {
        fingerprint,
        candidate_id,
        attempt_number,
        started_ms,
        active,
    })
}

pub(crate) fn query_remediation_attempts(
    connection: &Connection,
    fingerprint: Option<&str>,
) -> Result<Vec<RemediationAttemptRecord>, String> {
    if let Some(fp) = fingerprint
        && !is_bounded_ascii_token(fp, MAX_REMEDIATION_FINGERPRINT_BYTES)
    {
        return Err(
            "remediation fingerprint filter must be a bounded non-empty ASCII token".to_owned(),
        );
    }
    let mut records = Vec::new();
    if let Some(fp) = fingerprint {
        let mut statement = connection
            .prepare(
                "SELECT fingerprint, candidate_id, attempt_number, started_ms, active
                 FROM fleet_remediation_attempts
                 WHERE fingerprint = ?1
                 ORDER BY started_ms ASC, attempt_number ASC",
            )
            .map_err(text)?;
        let mut rows = statement.query(params![fp]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            records.push(decode_remediation_attempt_row(row)?);
        }
    } else {
        let mut statement = connection
            .prepare(
                "SELECT fingerprint, candidate_id, attempt_number, started_ms, active
                 FROM fleet_remediation_attempts
                 ORDER BY started_ms ASC, attempt_number ASC",
            )
            .map_err(text)?;
        let mut rows = statement.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            records.push(decode_remediation_attempt_row(row)?);
        }
    }
    Ok(records)
}

pub(crate) fn upsert_remediation_attempt_tx(
    transaction: &Transaction<'_>,
    row: &RemediationAttemptRow<'_>,
    allow_overwrite: bool,
) -> Result<String, String> {
    validate_remediation_attempt_row(row)?;
    let attempt_key = remediation_attempt_key(&row.record.fingerprint, row.record.attempt_number);
    let already_exists = match transaction.query_row(
        "SELECT 1 FROM fleet_remediation_attempts WHERE attempt_key = ?1 LIMIT 1",
        params![attempt_key],
        |existing| existing.get::<_, i64>(0),
    ) {
        Ok(_) => true,
        Err(rusqlite::Error::QueryReturnedNoRows) => false,
        Err(error) => return Err(text(error)),
    };
    if already_exists && !allow_overwrite {
        return Err(format!(
            "remediation attempt key already exists: {attempt_key}"
        ));
    }
    if !already_exists {
        let row_count: i64 = transaction
            .query_row("SELECT COUNT(*) FROM fleet_remediation_attempts", [], |r| {
                r.get(0)
            })
            .map_err(text)?;
        let row_count = usize::try_from(row_count).map_err(text)?;
        if row_count >= MAX_REMEDIATION_ATTEMPT_ROWS {
            return Err(format!(
                "fleet_remediation_attempts row limit reached ({MAX_REMEDIATION_ATTEMPT_ROWS})"
            ));
        }
    }
    let attempt_number = i64::from(row.record.attempt_number);
    let started_ms = u64_to_i64(row.record.started_ms)?;
    let finished_ms = row.finished_ms.map(u64_to_i64).transpose()?;
    let active: i64 = i64::from(row.record.active);
    transaction
        .execute(
            "INSERT INTO fleet_remediation_attempts (
                attempt_key, fingerprint, candidate_id, repository, branch, revision,
                attempt_number, started_ms, finished_ms, active, work_identity, prompt_summary
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(attempt_key) DO UPDATE SET
                fingerprint = excluded.fingerprint,
                candidate_id = excluded.candidate_id,
                repository = excluded.repository,
                branch = excluded.branch,
                revision = excluded.revision,
                attempt_number = excluded.attempt_number,
                started_ms = excluded.started_ms,
                finished_ms = CASE
                    WHEN excluded.active = 1 THEN NULL
                    ELSE COALESCE(fleet_remediation_attempts.finished_ms, excluded.finished_ms)
                END,
                active = excluded.active,
                work_identity = COALESCE(
                    excluded.work_identity,
                    fleet_remediation_attempts.work_identity
                ),
                prompt_summary = excluded.prompt_summary",
            params![
                attempt_key,
                row.record.fingerprint,
                row.record.candidate_id,
                row.repository,
                row.branch,
                row.revision,
                attempt_number,
                started_ms,
                finished_ms,
                active,
                row.work_identity,
                row.prompt_summary,
            ],
        )
        .map_err(text)?;
    Ok(attempt_key)
}
