mod builders;
mod harness;

const VALID_NOTE: &str = "src/value.txt\n  abc12345 1\n---\n{\n  \"schema_version\": \"authorship/3.0.0\",\n  \"base_commit_sha\": \"{COMMIT}\",\n  \"prompts\": {\n    \"abc12345\": { \"agent_id\": { \"tool\": \"claude\", \"id\": \"s1\", \"model\": \"claude-opus\" } }\n  }\n}\n";

fn run_capture(
    fx: &self::harness::Fixture,
) -> Result<(super::Prepared, String, kiln_fleet_core::GitAiNoteOutcome), String> {
    let capturer = super::Capturer::new(fx.capture_config.clone(), Vec::new());
    let source = super::HandoffSource {
        location: fx.agent_repo.to_str().unwrap_or_default().to_owned(),
        branch: "kiln/attempt".to_owned(),
        commit: fx.agent_commit.clone(),
        session: self::harness::content('e')?,
    };
    let prepared = capturer.prepare(&fx.work, &fx.attempt, &fx.plan, &source)?;
    let tree_id = self::harness::git(
        &fx.authority_repo,
        &["rev-parse", &format!("{}^{{tree}}", fx.agent_commit)],
    )?;
    let candidate_commit = self::harness::git(
        &fx.authority_repo,
        &[
            "commit-tree",
            &tree_id,
            "-p",
            &fx.base_commit,
            "-m",
            "kiln verifier rematerialized candidate",
        ],
    )?;
    assert_ne!(candidate_commit, fx.agent_commit);
    let outcome = super::Capturer::apply_git_ai_note(&prepared, &candidate_commit);
    Ok((prepared, candidate_commit, outcome))
}

#[test]
fn feature_off_does_not_fetch_or_attach_git_ai_notes_and_keeps_handoff_identical()
-> Result<(), String> {
    let fx_off = self::harness::build_fixture(false, Some(VALID_NOTE))?;
    let (prepared_off, candidate_off, outcome_off) = run_capture(&fx_off)?;
    assert_eq!(outcome_off, kiln_fleet_core::GitAiNoteOutcome::Disabled);
    assert_eq!(
        kiln_implementer::verification::read_git_ai_note_bounded(
            &fx_off.authority_repo,
            kiln_fleet_core::GIT_AI_NOTES_REF,
            &candidate_off,
        )?,
        None
    );

    let fx_on = self::harness::build_fixture(true, Some(VALID_NOTE))?;
    let (prepared_on, candidate_on, outcome_on) = run_capture(&fx_on)?;
    assert_eq!(prepared_on.receipt.candidate_commit, fx_on.agent_commit);
    assert_eq!(
        outcome_on,
        kiln_fleet_core::GitAiNoteOutcome::Preserved {
            source_commit: fx_on.agent_commit.clone(),
            candidate_commit: candidate_on.clone(),
            files: 1,
            entries: 1,
        }
    );
    let attached = kiln_implementer::verification::read_git_ai_note_bounded(
        &fx_on.authority_repo,
        kiln_fleet_core::GIT_AI_NOTES_REF,
        &candidate_on,
    )?
    .ok_or_else(|| "expected preserved note on candidate commit".to_owned())?;
    let reparsed = kiln_fleet_core::parse_git_ai_note(&attached, &candidate_on)
        .map_err(|error| format!("{error:?}"))?;
    assert_eq!(reparsed.attestations.len(), 1);
    assert_eq!(
        reparsed.attestations.first().map(|file| file.path.as_str()),
        Some("src/value.txt")
    );
    assert_eq!(reparsed.base_commit_sha, candidate_on);
    assert_eq!(
        prepared_off.receipt.disposition,
        prepared_on.receipt.disposition
    );
    Ok(())
}

#[test]
fn absent_or_incompatible_notes_never_attach_and_never_block_rematerialization()
-> Result<(), String> {
    let fx_absent = self::harness::build_fixture(true, None)?;
    let (_, candidate_absent, outcome_absent) = run_capture(&fx_absent)?;
    assert_eq!(outcome_absent, kiln_fleet_core::GitAiNoteOutcome::Absent);
    assert_eq!(
        kiln_implementer::verification::read_git_ai_note_bounded(
            &fx_absent.authority_repo,
            kiln_fleet_core::GIT_AI_NOTES_REF,
            &candidate_absent,
        )?,
        None
    );

    let wrong_schema = VALID_NOTE.replace("authorship/3.0.0", "authorship/2.0.0");
    let wrong_commit = VALID_NOTE.replace("{COMMIT}", &"9".repeat(40));
    let oversized = "a".repeat(kiln_fleet_core::MAX_GIT_AI_NOTE_BYTES.saturating_add(16));
    for (label, note) in [
        ("wrong schema", wrong_schema.as_str()),
        ("wrong commit", wrong_commit.as_str()),
        ("unparseable", "not a git ai note"),
        ("oversized", oversized.as_str()),
    ] {
        let fx = self::harness::build_fixture(true, Some(note))?;
        let (_, candidate, outcome) = run_capture(&fx)?;
        assert!(
            matches!(
                outcome,
                kiln_fleet_core::GitAiNoteOutcome::Incompatible { .. }
            ),
            "{label}: expected Incompatible, got {outcome:?}"
        );
        assert_eq!(
            kiln_implementer::verification::read_git_ai_note_bounded(
                &fx.authority_repo,
                kiln_fleet_core::GIT_AI_NOTES_REF,
                &candidate,
            )?,
            None,
            "{label}: incompatible note must not attach"
        );
    }

    let fx = self::harness::build_fixture(true, Some(VALID_NOTE))?;
    let (prepared, _, _) = run_capture(&fx)?;
    let super::PreparedGitAiNote::Valid { log, .. } = prepared.git_ai_note else {
        return Err("expected valid prepared note".to_owned());
    };
    let mismatched = kiln_implementer::verification::attach_git_ai_note_if_tree_matches(
        &fx.authority_repo,
        &fx.agent_commit,
        &fx.base_commit,
        &log,
    )?;
    assert!(matches!(
        mismatched,
        kiln_fleet_core::GitAiNoteOutcome::Incompatible { .. }
    ));
    assert_eq!(
        kiln_implementer::verification::read_git_ai_note_bounded(
            &fx.authority_repo,
            kiln_fleet_core::GIT_AI_NOTES_REF,
            &fx.base_commit,
        )?,
        None
    );
    Ok(())
}
