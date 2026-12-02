use alloc::string::ToString;

/// Rewrite a validated Git AI authorship log onto `candidate_commit`, preserving
/// exact file line ranges while updating commit metadata (`base_commit_sha`,
/// and `commit_sha` if present).
///
/// # Errors
/// Refuses a malformed `candidate_commit` or an oversized rewritten note.
pub fn rewrite_git_ai_note(
    log: &super::GitAiAuthorshipLog,
    candidate_commit: &str,
) -> Result<alloc::string::String, super::GitAiNoteError> {
    if !super::is_commit_sha(candidate_commit) {
        return Err(super::GitAiNoteError::new(
            "candidate commit is not a lowercase hexadecimal commit SHA",
        ));
    }
    let mut metadata = log.metadata.clone();
    metadata.insert(
        "schema_version".to_string(),
        serde_json::Value::String(super::GIT_AI_SCHEMA_VERSION.to_string()),
    );
    metadata.insert(
        "base_commit_sha".to_string(),
        serde_json::Value::String(candidate_commit.to_string()),
    );
    if metadata.contains_key("commit_sha") {
        metadata.insert(
            "commit_sha".to_string(),
            serde_json::Value::String(candidate_commit.to_string()),
        );
    }
    let metadata_json = serde_json::to_string_pretty(&serde_json::Value::Object(metadata))
        .map_err(|_| super::GitAiNoteError::new("failed to serialize rewritten git ai metadata"))?;

    let mut out = alloc::string::String::new();
    for file in &log.attestations {
        out.push_str(&file.path);
        out.push('\n');
        for entry in &file.entries {
            out.push_str("  ");
            out.push_str(&entry.hash);
            out.push(' ');
            for (index, range) in entry.ranges.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&range.render());
            }
            out.push('\n');
        }
    }
    out.push_str("---\n");
    out.push_str(&metadata_json);
    out.push('\n');
    if out.len() > super::MAX_GIT_AI_NOTE_BYTES {
        return Err(super::GitAiNoteError::new(alloc::format!(
            "rewritten git ai note exceeds maximum size of {} bytes",
            super::MAX_GIT_AI_NOTE_BYTES
        )));
    }
    Ok(out)
}
