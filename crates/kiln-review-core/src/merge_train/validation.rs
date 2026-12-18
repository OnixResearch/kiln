use alloc::format;
use alloc::string::ToString;

use super::error::MergeTrainError;
use super::{FORBIDDEN_MAIN_BRANCHES, MAX_IDENT_BYTES, MAX_PATH_BYTES, MAX_REASON_BYTES};

pub(super) fn is_forbidden_main_branch(branch: &str) -> bool {
    const REFS_HEADS_PREFIX: &[u8] = b"refs/heads/";
    let normalized = match branch.as_bytes().get(..REFS_HEADS_PREFIX.len()) {
        Some(prefix) if prefix.eq_ignore_ascii_case(REFS_HEADS_PREFIX) => {
            branch.get(REFS_HEADS_PREFIX.len()..).unwrap_or(branch)
        }
        _ => branch,
    };
    FORBIDDEN_MAIN_BRANCHES
        .iter()
        .any(|forbidden| normalized.eq_ignore_ascii_case(forbidden))
}

pub(super) fn validate_actor(actor: &str) -> Result<(), MergeTrainError> {
    if actor.trim().is_empty() {
        return Err(MergeTrainError::EmptyActor);
    }
    if actor.len() > MAX_IDENT_BYTES || actor.chars().any(char::is_control) {
        return Err(MergeTrainError::InvalidInput {
            field: "actor".to_string(),
            reason: format!("actor must be <= {MAX_IDENT_BYTES} bytes without control chars"),
        });
    }
    Ok(())
}

pub(super) fn validate_reason(reason: &str) -> Result<(), MergeTrainError> {
    if reason.len() > MAX_REASON_BYTES {
        return Err(MergeTrainError::ReasonTooLong {
            len: reason.len(),
            max: MAX_REASON_BYTES,
        });
    }
    if reason.chars().any(|ch| ch.is_control() && ch != '\n') {
        return Err(MergeTrainError::InvalidInput {
            field: "reason".to_string(),
            reason: "reason contains forbidden control characters".to_string(),
        });
    }
    Ok(())
}

pub(super) fn validate_ident(field: &str, value: &str) -> Result<(), MergeTrainError> {
    if value.trim().is_empty() || value.len() > MAX_IDENT_BYTES {
        return Err(MergeTrainError::InvalidInput {
            field: field.to_string(),
            reason: format!("must be non-empty and <= {MAX_IDENT_BYTES} bytes"),
        });
    }
    if value
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(MergeTrainError::InvalidInput {
            field: field.to_string(),
            reason: "must not contain whitespace or control characters".to_string(),
        });
    }
    Ok(())
}

pub(super) fn validate_regenerator_id(id: &str) -> Result<(), MergeTrainError> {
    if id.is_empty() || id.len() > MAX_IDENT_BYTES {
        return Err(MergeTrainError::InvalidPolicy {
            field: "regenerator_id".to_string(),
            reason: format!("must be non-empty and <= {MAX_IDENT_BYTES} bytes"),
        });
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(MergeTrainError::InvalidPolicy {
            field: "regenerator_id".to_string(),
            reason: "must contain only ASCII [A-Za-z0-9._-] (never shell commands)".to_string(),
        });
    }
    Ok(())
}

pub(super) fn validate_repo_path(field: &str, path: &str) -> Result<(), MergeTrainError> {
    if path.is_empty() || path.len() > MAX_PATH_BYTES {
        return Err(MergeTrainError::InvalidPolicy {
            field: field.to_string(),
            reason: format!("path must be non-empty and <= {MAX_PATH_BYTES} bytes"),
        });
    }
    if path.starts_with('/')
        || path.contains('\0')
        || path.contains('\\')
        || path.chars().any(char::is_control)
    {
        return Err(MergeTrainError::InvalidPolicy {
            field: field.to_string(),
            reason: "path must be a normalized repository-relative POSIX path".to_string(),
        });
    }
    for segment in path.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(MergeTrainError::InvalidPolicy {
                field: field.to_string(),
                reason: "path must not contain empty, '.' or '..' segments".to_string(),
            });
        }
    }
    Ok(())
}

pub(super) fn validate_blake3_digest(field: &str, value: &str) -> Result<(), MergeTrainError> {
    const BLAKE3_PREFIX: &str = "blake3:";
    const BLAKE3_HEX_LEN: usize = 64;

    let Some(hex) = value.strip_prefix(BLAKE3_PREFIX) else {
        return Err(MergeTrainError::InvalidInput {
            field: field.to_string(),
            reason: "must start with 'blake3:' followed by 64 lowercase hex characters".to_string(),
        });
    };
    if hex.len() != BLAKE3_HEX_LEN
        || !hex
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(MergeTrainError::InvalidInput {
            field: field.to_string(),
            reason: "must start with 'blake3:' followed by 64 lowercase hex characters".to_string(),
        });
    }
    Ok(())
}
