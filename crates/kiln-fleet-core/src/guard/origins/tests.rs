const AGENT_COMMIT: &str = "1111111111111111111111111111111111111111";
const CANDIDATE_COMMIT: &str = "2222222222222222222222222222222222222222";

fn sample_note(base_commit: &str, schema: &str) -> alloc::string::String {
    alloc::format!(
        "src/lib.rs\n  a1b2c3d4 1-5,9,12-20\n  deadbeef 25\nREADME.md\n  a1b2c3d4 3-4\n---\n{{\n  \"schema_version\": \"{schema}\",\n  \"base_commit_sha\": \"{base_commit}\",\n  \"prompts\": {{\n    \"a1b2c3d4\": {{ \"agent_id\": {{ \"tool\": \"claude\", \"id\": \"s1\", \"model\": \"claude-opus\" }} }}\n  }}\n}}\n"
    )
}

#[test]
fn valid_authorship_v3_note_parses_and_rewrites_commit_metadata()
-> Result<(), super::GitAiNoteError> {
    let raw = sample_note(AGENT_COMMIT, super::GIT_AI_SCHEMA_VERSION);
    let parsed = super::parse_git_ai_note(raw.as_bytes(), AGENT_COMMIT)?;
    assert_eq!(parsed.attestations.len(), 2);
    assert_eq!(parsed.entry_count(), 3);
    assert_eq!(parsed.base_commit_sha, AGENT_COMMIT);

    let rewritten = super::rewrite_git_ai_note(&parsed, CANDIDATE_COMMIT)?;
    let reparsed = super::parse_git_ai_note(rewritten.as_bytes(), CANDIDATE_COMMIT)?;
    assert_eq!(reparsed.attestations, parsed.attestations);
    assert_eq!(reparsed.base_commit_sha, CANDIDATE_COMMIT);
    assert_eq!(reparsed.schema_version, super::GIT_AI_SCHEMA_VERSION);
    Ok(())
}

#[test]
fn oversized_wrong_schema_wrong_commit_and_malformed_notes_are_refused() {
    let wrong_schema = sample_note(AGENT_COMMIT, "authorship/2.0.0");
    assert!(super::parse_git_ai_note(wrong_schema.as_bytes(), AGENT_COMMIT).is_err());

    let wrong_commit = sample_note(CANDIDATE_COMMIT, super::GIT_AI_SCHEMA_VERSION);
    assert!(super::parse_git_ai_note(wrong_commit.as_bytes(), AGENT_COMMIT).is_err());

    let oversized = alloc::vec![b'a'; super::MAX_GIT_AI_NOTE_BYTES + 1];
    assert!(super::parse_git_ai_note(&oversized, AGENT_COMMIT).is_err());

    for bad in [
        "",
        "no divider here",
        "src/lib.rs\n---\nnot-json",
        "../escape.rs\n  abc 1\n---\n{\"schema_version\":\"authorship/3.0.0\",\"base_commit_sha\":\"1111111111111111111111111111111111111111\"}",
        "src/lib.rs\n  abc 10-5\n---\n{\"schema_version\":\"authorship/3.0.0\",\"base_commit_sha\":\"1111111111111111111111111111111111111111\"}",
        "src/lib.rs\n  abc 0\n---\n{\"schema_version\":\"authorship/3.0.0\",\"base_commit_sha\":\"1111111111111111111111111111111111111111\"}",
        "  orphan 1\n---\n{\"schema_version\":\"authorship/3.0.0\",\"base_commit_sha\":\"1111111111111111111111111111111111111111\"}",
    ] {
        assert!(
            super::parse_git_ai_note(bad.as_bytes(), AGENT_COMMIT).is_err(),
            "{bad}"
        );
    }
}
