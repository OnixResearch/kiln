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

#[test]
fn configured_repo_verification_profile_loads_on_capture_and_rejects_identity_mismatch()
-> Result<(), String> {
    let mut fx = self::harness::build_fixture(false, None)?;
    let (rendered_id, rendered_profile) =
        crate::config::render_default_verification_profile("Onix/Kiln")?;
    assert_eq!(rendered_id, fx.work.verification_profile);
    let encoded = serde_json::to_vec(&rendered_profile).map_err(|error| error.to_string())?;
    assert_eq!(
        blake3::hash(&encoded).to_hex().as_str(),
        rendered_id.as_str(),
        "rendered verification profile JSON bytes must hash to its exact ContentId"
    );

    // Remove the indexed `<id>.json` file and configure the per-repository profile path instead.
    let indexed = fx
        .capture_config
        .verification_profiles
        .join(format!("{}.json", fx.work.verification_profile.as_str()));
    std::fs::remove_file(&indexed).map_err(|error| error.to_string())?;
    let repo_profile_path = fx._dir.path().join("nix-store-profile.json");
    std::fs::write(&repo_profile_path, &encoded).map_err(|error| error.to_string())?;
    let repo_entry = fx
        .capture_config
        .repositories
        .get_mut("onix/kiln")
        .ok_or_else(|| "missing onix/kiln capture entry".to_owned())?;
    repo_entry.verification_profile = Some(repo_profile_path.clone());

    let (prepared, _candidate, _outcome) = run_capture(&fx)?;
    assert_eq!(prepared.profile_path, repo_profile_path);
    assert_eq!(prepared.profile.identity()?, rendered_id);

    // A work item expecting a different profile identity must fail closed.
    let mut mismatched = fx.work.clone();
    mismatched.verification_profile = self::harness::content('e')?;
    let capturer = super::Capturer::new(fx.capture_config.clone(), Vec::new());
    let source = super::HandoffSource {
        location: fx.agent_repo.display().to_string(),
        branch: "kiln/attempt".to_owned(),
        commit: fx.agent_commit.clone(),
        session: self::harness::content('9')?,
    };
    let Err(err) = capturer.prepare(&mismatched, &fx.attempt, &fx.plan, &source) else {
        return Err(
            "expected capture to refuse mismatched verification profile identity".to_owned(),
        );
    };
    assert!(
        err.contains("has identity") && err.contains("but work requires"),
        "unexpected mismatch error: {err}"
    );
    Ok(())
}
