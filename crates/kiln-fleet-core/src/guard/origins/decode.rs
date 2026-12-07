use alloc::string::ToString;

/// Parse and validate an untrusted Git AI `authorship/3.0.0` note bound to
/// `expected_commit`.
///
/// # Errors
/// Refuses oversized, non-UTF-8, NUL-bearing, malformed, wrong-schema, or
/// differently-bound notes.
pub fn parse_git_ai_note(
    bytes: &[u8],
    expected_commit: &str,
) -> Result<super::GitAiAuthorshipLog, super::GitAiNoteError> {
    if !super::is_commit_sha(expected_commit) {
        return Err(super::GitAiNoteError::new(
            "expected commit is not a lowercase hexadecimal commit SHA",
        ));
    }
    if bytes.is_empty() {
        return Err(super::GitAiNoteError::new("git ai note is empty"));
    }
    if bytes.len() > super::MAX_GIT_AI_NOTE_BYTES {
        return Err(super::GitAiNoteError::new(alloc::format!(
            "git ai note exceeds maximum size of {} bytes",
            super::MAX_GIT_AI_NOTE_BYTES
        )));
    }
    if bytes.contains(&0) {
        return Err(super::GitAiNoteError::new("git ai note contains NUL bytes"));
    }
    let text = core::str::from_utf8(bytes)
        .map_err(|_| super::GitAiNoteError::new("git ai note is not valid UTF-8"))?;

    let (attestation_text, metadata_text) = split_sections(text)?;
    let attestations = parse_attestations(attestation_text)?;
    let (schema_version, base_commit_sha, metadata) =
        parse_metadata(metadata_text, expected_commit)?;

    Ok(super::GitAiAuthorshipLog {
        attestations,
        schema_version,
        base_commit_sha,
        metadata,
    })
}

fn parse_metadata(
    metadata_text: &str,
    expected_commit: &str,
) -> Result<
    (
        alloc::string::String,
        alloc::string::String,
        serde_json::Map<alloc::string::String, serde_json::Value>,
    ),
    super::GitAiNoteError,
> {
    let metadata_value: serde_json::Value = serde_json::from_str(metadata_text)
        .map_err(|_| super::GitAiNoteError::new("git ai note metadata is not valid JSON"))?;
    let metadata = match metadata_value {
        serde_json::Value::Object(map) => map,
        serde_json::Value::Null
        | serde_json::Value::Bool(_)
        | serde_json::Value::Number(_)
        | serde_json::Value::String(_)
        | serde_json::Value::Array(_) => {
            return Err(super::GitAiNoteError::new(
                "git ai note metadata must be a JSON object",
            ));
        }
    };
    let schema_version = metadata
        .get("schema_version")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| super::GitAiNoteError::new("git ai note metadata lacks schema_version"))?;
    if schema_version != super::GIT_AI_SCHEMA_VERSION {
        return Err(super::GitAiNoteError::new(alloc::format!(
            "unsupported git ai note schema_version {schema_version:?}; expected {:?}",
            super::GIT_AI_SCHEMA_VERSION
        )));
    }
    let base_commit_sha = metadata
        .get("base_commit_sha")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| super::GitAiNoteError::new("git ai note metadata lacks base_commit_sha"))?;
    if !super::is_commit_sha(base_commit_sha) {
        return Err(super::GitAiNoteError::new(
            "git ai note base_commit_sha is not a valid commit SHA",
        ));
    }
    if base_commit_sha != expected_commit {
        return Err(super::GitAiNoteError::new(alloc::format!(
            "git ai note base_commit_sha {base_commit_sha} does not match agent commit {expected_commit}"
        )));
    }
    validate_optional_metadata_fields(&metadata, expected_commit)?;
    Ok((
        schema_version.to_string(),
        base_commit_sha.to_string(),
        metadata,
    ))
}

fn validate_optional_metadata_fields(
    metadata: &serde_json::Map<alloc::string::String, serde_json::Value>,
    expected_commit: &str,
) -> Result<(), super::GitAiNoteError> {
    if let Some(commit_sha) = metadata.get("commit_sha") {
        let Some(commit_sha) = commit_sha.as_str() else {
            return Err(super::GitAiNoteError::new(
                "git ai note commit_sha must be a string",
            ));
        };
        if commit_sha != expected_commit {
            return Err(super::GitAiNoteError::new(alloc::format!(
                "git ai note commit_sha {commit_sha} does not match agent commit {expected_commit}"
            )));
        }
    }
    if let Some(prompts) = metadata.get("prompts")
        && !prompts.is_object()
    {
        return Err(super::GitAiNoteError::new(
            "git ai note prompts field must be a JSON object",
        ));
    }
    Ok(())
}

fn split_sections(text: &str) -> Result<(&str, &str), super::GitAiNoteError> {
    let mut offset: usize = 0;
    let mut divider_start: Option<usize> = None;
    let mut divider_end: Option<usize> = None;
    for line in text.split_inclusive('\n') {
        let stripped = line.trim_end_matches(['\r', '\n']);
        if stripped == "---" {
            divider_start = Some(offset);
            divider_end = Some(offset.saturating_add(line.len()));
            break;
        }
        offset = offset.saturating_add(line.len());
    }
    let (Some(start), Some(end)) = (divider_start, divider_end) else {
        return Err(super::GitAiNoteError::new(
            "git ai note is missing the --- section divider",
        ));
    };
    let head = text.get(..start).unwrap_or("");
    let tail = text.get(end..).unwrap_or("").trim();
    if tail.is_empty() {
        return Err(super::GitAiNoteError::new(
            "git ai note metadata section is empty",
        ));
    }
    Ok((head, tail))
}

fn parse_attestations(
    section: &str,
) -> Result<alloc::vec::Vec<super::GitAiFileAttestation>, super::GitAiNoteError> {
    let mut files: alloc::vec::Vec<super::GitAiFileAttestation> = alloc::vec::Vec::new();
    let mut seen_paths = alloc::collections::BTreeSet::new();
    for raw_line in section.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("  ") {
            let Some(current) = files.last_mut() else {
                return Err(super::GitAiNoteError::new(
                    "git ai attestation entry precedes any file path",
                ));
            };
            if current.entries.len() >= super::MAX_GIT_AI_ENTRIES_PER_FILE {
                return Err(super::GitAiNoteError::new(
                    "git ai file exceeds maximum attestation entries",
                ));
            }
            let entry = parse_entry(rest)?;
            current.entries.push(entry);
        } else {
            if files.len() >= super::MAX_GIT_AI_FILES {
                return Err(super::GitAiNoteError::new(
                    "git ai note exceeds maximum files",
                ));
            }
            files.push(parse_attestation_file(line, &mut seen_paths)?);
        }
    }
    if files.iter().any(|file| file.entries.is_empty()) {
        return Err(super::GitAiNoteError::new(
            "git ai file attestation has no line entries",
        ));
    }
    Ok(files)
}

fn parse_attestation_file(
    line: &str,
    seen_paths: &mut alloc::collections::BTreeSet<alloc::string::String>,
) -> Result<super::GitAiFileAttestation, super::GitAiNoteError> {
    if line.starts_with(char::is_whitespace) {
        return Err(super::GitAiNoteError::new(
            "git ai attestation line has invalid indentation",
        ));
    }
    if !valid_relative_path(line) {
        return Err(super::GitAiNoteError::new(alloc::format!(
            "git ai note has invalid file path {line:?}"
        )));
    }
    if !seen_paths.insert(line.to_string()) {
        return Err(super::GitAiNoteError::new(alloc::format!(
            "git ai note repeats file path {line:?}"
        )));
    }
    Ok(super::GitAiFileAttestation {
        path: line.to_string(),
        entries: alloc::vec::Vec::new(),
    })
}

fn parse_entry(text: &str) -> Result<super::GitAiEntry, super::GitAiNoteError> {
    let Some((hash, ranges_text)) = text.split_once(' ') else {
        return Err(super::GitAiNoteError::new(
            "git ai attestation entry must be '<hash> <ranges>'",
        ));
    };
    if hash.is_empty()
        || hash.len() > super::MAX_GIT_AI_HASH_BYTES
        || !hash.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err(super::GitAiNoteError::new(
            "git ai attestation hash is malformed",
        ));
    }
    let ranges_text = ranges_text.trim();
    if ranges_text.is_empty() {
        return Err(super::GitAiNoteError::new(
            "git ai attestation entry has no line ranges",
        ));
    }
    let mut ranges = alloc::vec::Vec::new();
    for token in ranges_text.split(',') {
        if ranges.len() >= super::MAX_GIT_AI_RANGES_PER_ENTRY {
            return Err(super::GitAiNoteError::new(
                "git ai attestation entry exceeds maximum line ranges",
            ));
        }
        let range = if let Some((start, end)) = token.split_once('-') {
            let start = parse_positive_line(start)?;
            let end = parse_positive_line(end)?;
            if start > end {
                return Err(super::GitAiNoteError::new(
                    "git ai line range start exceeds end",
                ));
            }
            super::GitAiLineRange::Span { start, end }
        } else {
            super::GitAiLineRange::Single(parse_positive_line(token)?)
        };
        ranges.push(range);
    }
    Ok(super::GitAiEntry {
        hash: hash.to_string(),
        ranges,
    })
}

fn parse_positive_line(token: &str) -> Result<u32, super::GitAiNoteError> {
    if token.is_empty() || !token.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(super::GitAiNoteError::new(
            "git ai line number is malformed",
        ));
    }
    let value = token
        .parse::<u32>()
        .map_err(|_| super::GitAiNoteError::new("git ai line number overflowed"))?;
    if value == 0 {
        return Err(super::GitAiNoteError::new(
            "git ai line numbers must be 1-based",
        ));
    }
    Ok(value)
}

fn valid_relative_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= super::MAX_GIT_AI_PATH_BYTES
        && !path.starts_with('/')
        && !path.ends_with('/')
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}
