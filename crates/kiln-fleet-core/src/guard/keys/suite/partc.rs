#[test]
fn admin_and_writer_role_permissions_enforced() {
    assert!(super::super::role_permits(
        super::super::TokenRole::Admin,
        super::super::ApiTokenAction::AdminControl
    ));
    assert!(super::super::role_permits(
        super::super::TokenRole::Admin,
        super::super::ApiTokenAction::ManageTokens
    ));
    assert!(super::super::role_permits(
        super::super::TokenRole::Admin,
        super::super::ApiTokenAction::ProjectManage
    ));
    assert!(super::super::role_permits(
        super::super::TokenRole::RepoWriter,
        super::super::ApiTokenAction::ApprovePr
    ));
    assert!(super::super::role_permits(
        super::super::TokenRole::RepoWriter,
        super::super::ApiTokenAction::ManageEffects
    ));
    assert!(super::super::role_permits(
        super::super::TokenRole::RepoWriter,
        super::super::ApiTokenAction::WorkMutate
    ));
    assert!(super::super::role_permits(
        super::super::TokenRole::RepoWriter,
        super::super::ApiTokenAction::CairnWrite
    ));
    assert!(super::super::role_permits(
        super::super::TokenRole::RepoWriter,
        super::super::ApiTokenAction::PaneObserve
    ));
    assert!(super::super::role_permits(
        super::super::TokenRole::RepoWriter,
        super::super::ApiTokenAction::PaneControl
    ));
    assert!(!super::super::role_permits(
        super::super::TokenRole::RepoWriter,
        super::super::ApiTokenAction::ProjectManage
    ));
    assert!(!super::super::role_permits(
        super::super::TokenRole::RepoWriter,
        super::super::ApiTokenAction::ManageTokens
    ));
    assert!(!super::super::role_permits(
        super::super::TokenRole::RepoWriter,
        super::super::ApiTokenAction::AdminControl
    ));
}

#[test]
fn pr_author_and_readonly_role_permissions_enforced() {
    assert!(super::super::role_permits(
        super::super::TokenRole::PrAuthor,
        super::super::ApiTokenAction::TriggerBuild
    ));
    assert!(super::super::role_permits(
        super::super::TokenRole::PrAuthor,
        super::super::ApiTokenAction::ManageClaims
    ));
    assert!(super::super::role_permits(
        super::super::TokenRole::PrAuthor,
        super::super::ApiTokenAction::PaneObserve
    ));
    assert!(super::super::role_permits(
        super::super::TokenRole::PrAuthor,
        super::super::ApiTokenAction::CairnWrite
    ));
    assert!(!super::super::role_permits(
        super::super::TokenRole::PrAuthor,
        super::super::ApiTokenAction::ApprovePr
    ));
    assert!(!super::super::role_permits(
        super::super::TokenRole::PrAuthor,
        super::super::ApiTokenAction::WorkMutate
    ));
    assert!(!super::super::role_permits(
        super::super::TokenRole::PrAuthor,
        super::super::ApiTokenAction::PaneControl
    ));
    assert!(!super::super::role_permits(
        super::super::TokenRole::PrAuthor,
        super::super::ApiTokenAction::ProjectManage
    ));
    assert!(super::super::role_permits(
        super::super::TokenRole::ReadOnly,
        super::super::ApiTokenAction::ReadFleet
    ));
    assert!(super::super::role_permits(
        super::super::TokenRole::ReadOnly,
        super::super::ApiTokenAction::PaneObserve
    ));
    assert!(!super::super::role_permits(
        super::super::TokenRole::ReadOnly,
        super::super::ApiTokenAction::TriggerBuild
    ));
    assert!(!super::super::role_permits(
        super::super::TokenRole::ReadOnly,
        super::super::ApiTokenAction::PaneControl
    ));
    assert!(!super::super::role_permits(
        super::super::TokenRole::ReadOnly,
        super::super::ApiTokenAction::CairnWrite
    ));
}

#[test]
fn repo_scope_wildcards_match_and_reject() {
    assert!(super::super::repo_matches_scope("OnixResearch/kiln", "*"));
    assert!(super::super::repo_matches_scope(
        "OnixResearch/kiln",
        "onixresearch/*"
    ));
    assert!(super::super::repo_matches_scope(
        "OnixResearch/kiln",
        "ONIXRESEARCH/kiln"
    ));
    assert!(!super::super::repo_matches_scope(
        "OtherOrg/kiln",
        "onixresearch/*"
    ));
    assert!(!super::super::repo_matches_scope(
        "OnixResearch/kiln",
        "onixresearch/noble"
    ));
    assert!(!super::super::repo_matches_scope(
        "OnixResearch/kiln/sub",
        "onixresearch/*"
    ));
    assert!(!super::super::repo_matches_scope("", "*"));
    assert!(!super::super::repo_matches_scope(
        "OnixResearch/kiln",
        "*/*"
    ));
}

#[test]
fn verify_enforces_role_and_repo_scope() -> crate::types::CoreResult<()> {
    let pr_author_record = super::super::mint_api_token_record(
        &super::mint_spec(
            super::super::TokenRole::PrAuthor,
            alloc::vec![alloc::string::String::from("OnixResearch/*")],
            Some(3_600),
        ),
        super::VALID_TOKEN_A,
        super::NOW_MS,
    )?;

    assert!(matches!(
        super::super::verify_api_token(&super::super::VerifyApiTokenInput {
            plaintext: super::VALID_TOKEN_A,
            records: core::slice::from_ref(&pr_author_record),
            action: super::super::ApiTokenAction::ApprovePr,
            repository: Some("OnixResearch/kiln"),
            now_ms: super::NOW_MS + 1_000,
            revocation_snapshot: None,
        }),
        Err(ref err) if err.code == "fleet_token_forbidden"
    ));

    assert!(
        super::super::verify_api_token(&super::super::VerifyApiTokenInput {
            plaintext: super::VALID_TOKEN_A,
            records: core::slice::from_ref(&pr_author_record),
            action: super::super::ApiTokenAction::TriggerBuild,
            repository: Some("onixresearch/noble-lang"),
            now_ms: super::NOW_MS + 1_000,
            revocation_snapshot: None,
        })
        .is_ok()
    );

    assert!(matches!(
        super::super::verify_api_token(&super::super::VerifyApiTokenInput {
            plaintext: super::VALID_TOKEN_A,
            records: &[pr_author_record],
            action: super::super::ApiTokenAction::TriggerBuild,
            repository: Some("brittonr/nix-redox"),
            now_ms: super::NOW_MS + 1_000,
            revocation_snapshot: None,
        }),
        Err(ref err) if err.code == "fleet_token_repo_denied"
    ));
    Ok(())
}
