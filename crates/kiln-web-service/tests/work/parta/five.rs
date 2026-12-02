use std::os::unix::fs::PermissionsExt as _;

use radicle_crypto::signature::Keypair as _;

fn check_foreign_head_conflict() -> super::super::helpers::TestResult {
    let fixture = super::super::helpers::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let alice = super::super::helpers::ALICE;
    let record = super::super::helpers::accepted(super::super::helpers::post(
        &workspace,
        &super::super::helpers::create(
            "foreign-root",
            "issue",
            serde_json::json!({"title": "Foreign conflict"}),
        ),
        alice,
        100,
    )?)?;
    let repository = fixture.repository()?;
    let foreign = radicle_crypto::SigningKey::from_seed(radicle_crypto::Seed::new([8; 32]));
    let namespace = *foreign.verifying_key().public_key();
    repository.reference(
        &format!(
            "refs/namespaces/{namespace}/refs/cobs/xyz.onixresearch.work.issue/{}",
            super::super::helpers::text(&record, "/id")?
        ),
        git2::Oid::from_str(super::super::helpers::text(&record, "/head")?)?,
        false,
        "foreign competing head",
    )?;
    assert_eq!(
        workspace
            .response(
                "GET",
                "/api/work",
                &[],
                kiln_web_service::engine::Role::Viewer,
                alice,
                200
            )
            .status,
        409
    );
    Ok(())
}

fn check_unsigned_history_fails_closed() -> super::super::helpers::TestResult {
    let fixture = super::super::helpers::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let alice = super::super::helpers::ALICE;
    let record = super::super::helpers::accepted(super::super::helpers::post(
        &workspace,
        &super::super::helpers::create(
            "unsigned-root",
            "issue",
            serde_json::json!({"title": "Corrupt signature"}),
        ),
        alice,
        100,
    )?)?;
    let repository = fixture.repository()?;
    let native = repository.find_commit(git2::Oid::from_str(super::super::helpers::text(
        &record, "/head",
    )?)?)?;
    let sig_time = git2::Time::new(super::super::helpers::COMMIT_TIMESTAMP_SECS, 0);
    let signature = git2::Signature::new("Unsigned", "unsigned@example.invalid", &sig_time)?;
    let unsigned = repository.commit(
        None,
        &signature,
        &signature,
        "unsigned forged entry",
        &native.tree()?,
        &[],
    )?;
    let mut references =
        repository.references_glob("refs/namespaces/*/refs/cobs/xyz.onixresearch.work.issue/*")?;
    let mut reference = references.next().ok_or("native ref missing")??;
    reference.set_target(unsigned, "corruption fixture")?;
    assert_eq!(
        workspace
            .response(
                "GET",
                "/api/work",
                &[],
                kiln_web_service::engine::Role::Viewer,
                alice,
                200
            )
            .status,
        503
    );
    Ok(())
}

#[test]
fn foreign_heads_unsigned_history_and_unavailable_store_fail_closed()
-> super::super::helpers::TestResult {
    check_foreign_head_conflict()?;
    check_unsigned_history_fails_closed()?;
    let unavailable = super::super::helpers::Fixture::new()?;
    let workspace = unavailable.workspace()?;
    std::fs::rename(
        &unavailable.profile.git_directory,
        unavailable.temp.path().join("moved.git"),
    )?;
    assert_eq!(
        workspace
            .response(
                "GET",
                "/api/work",
                &[],
                kiln_web_service::engine::Role::Viewer,
                super::super::helpers::ALICE,
                200
            )
            .status,
        503
    );
    Ok(())
}

#[test]
fn explicit_profile_and_owned_private_raw_seed_are_required() -> super::super::helpers::TestResult {
    let fixture = super::super::helpers::Fixture::new()?;
    let alice = super::super::helpers::ALICE;
    let mut profile = fixture.profile.clone();
    profile.schema = "kiln.web-work.v2".into();
    assert!(profile.admit().is_err());
    profile = fixture.profile.clone();
    profile.git_directory = "relative.git".into();
    assert!(profile.admit().is_err());
    profile = fixture.profile.clone();
    profile.write_principals.push(alice.into());
    assert!(profile.admit().is_err());
    let profile_file = fixture.temp.path().join("work.json");
    std::fs::write(&profile_file, serde_json::to_vec(&fixture.profile)?)?;
    assert_eq!(
        kiln_web_service::work::Profile::load(&profile_file)?.git_directory,
        fixture.profile.git_directory
    );
    std::fs::set_permissions(
        &fixture.profile.signer_seed_file,
        std::fs::Permissions::from_mode(0o644),
    )?;
    assert!(fixture.workspace().is_err());
    std::fs::set_permissions(
        &fixture.profile.signer_seed_file,
        std::fs::Permissions::from_mode(0o600),
    )?;
    let linked_seed = fixture.temp.path().join("linked.seed");
    std::os::unix::fs::symlink(&fixture.profile.signer_seed_file, &linked_seed)?;
    profile = fixture.profile.clone();
    profile.signer_seed_file = linked_seed;
    assert!(kiln_web_service::work::Workspace::new(Some(profile)).is_err());
    std::fs::write(&fixture.profile.signer_seed_file, [7_u8; 31])?;
    assert!(fixture.workspace().is_err());
    let absent = kiln_web_service::work::Workspace::new(None)?;
    let response = absent.response(
        "GET",
        "/api/work",
        &[],
        kiln_web_service::engine::Role::Viewer,
        alice,
        100,
    );
    assert_eq!(response.status, 200);
    let parsed = super::super::helpers::body(&response)?;
    assert_eq!(super::super::helpers::field(&parsed, "/configured")?, false);
    assert_eq!(super::super::helpers::field(&parsed, "/can_write")?, false);
    Ok(())
}
