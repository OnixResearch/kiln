fn valid_claim_identity(value: &str) -> bool {
    kiln_core::fleet::wire_types::HexIdentity::parse(value).is_ok()
}

pub(in crate::cockpit) fn parse_claim_identity(raw: Option<&str>) -> Result<String, &'static str> {
    let value = raw.map(str::trim).unwrap_or("");
    if !valid_claim_identity(value) {
        return Err("invalid_claim_identity");
    }
    Ok(value.to_owned())
}

pub(in crate::cockpit) fn parse_positive_fence(raw: Option<&str>) -> Result<u64, &'static str> {
    let value = raw.map(str::trim).unwrap_or("");
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("invalid_fence");
    }
    match value.parse::<u64>() {
        Ok(fence) if fence > 0 => Ok(fence),
        Ok(_) | Err(_) => Err("invalid_fence"),
    }
}

pub(in crate::cockpit) fn parse_optional_change_id(
    raw: Option<&str>,
) -> Result<Option<String>, &'static str> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    kiln_core::fleet::wire_types::CairnChangeId::parse(trimmed)
        .map(|cid| Some(cid.into_inner()))
        .map_err(|_| "invalid_root_change_id")
}

pub(in crate::cockpit) fn parse_positive_pr_number(raw: Option<&str>) -> Result<u64, &'static str> {
    let value = raw.map(str::trim).unwrap_or("");
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("invalid_pr_number");
    }
    match value.parse::<u64>() {
        Ok(pr) if pr > 0 => Ok(pr),
        Ok(_) | Err(_) => Err("invalid_pr_number"),
    }
}

pub(in crate::cockpit) fn parse_optional_merge_train_reason(
    raw: Option<&str>,
) -> Result<Option<String>, &'static str> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > crate::cockpit::core::constants::MAX_MERGE_TRAIN_REASON_BYTES
        || trimmed.chars().any(char::is_control)
    {
        return Err("invalid_merge_train_reason");
    }
    Ok(Some(trimmed.to_owned()))
}

pub(in crate::cockpit) fn parse_optional_slurm_partition(
    raw: Option<&str>,
) -> Result<Option<String>, &'static str> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > crate::cockpit::core::constants::MAX_SLURM_PARTITION_BYTES
        || trimmed.contains("..")
        || !trimmed
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        || !trimmed
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err("invalid_partition");
    }
    Ok(Some(trimmed.to_owned()))
}
