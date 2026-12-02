use alloc::string::ToString;

#[test]
fn principal_identity_display_name_precedence_and_whoami() {
    let with_login = super::PrincipalIdentity {
        machine: "dev-laptop".to_string(),
        user_login: Some("alice@onix.dev".to_string()),
        token_id: Some("tok-123".to_string()),
        role: crate::tokens::TokenRole::RepoWriter,
        allowed_repos: alloc::vec!["onixresearch/kiln".to_string()],
    };
    assert_eq!(with_login.display_name(), "alice@onix.dev");
    assert!(!with_login.is_admin());

    let whoami = with_login.to_whoami_dto();
    assert_eq!(whoami.principal, "alice@onix.dev");
    assert!(whoami.can_mutate_work);
    assert!(whoami.can_write_cairn);
    assert!(!whoami.can_manage_projects);
    assert!(whoami.can_control_panes);
    assert!(!whoami.is_admin);

    let with_token = super::PrincipalIdentity {
        machine: "ci-runner".to_string(),
        user_login: Some("   ".to_string()),
        token_id: Some("tok-abc".to_string()),
        role: crate::tokens::TokenRole::PrAuthor,
        allowed_repos: alloc::vec::Vec::new(),
    };
    assert_eq!(with_token.display_name(), "token:tok-abc");

    let machine_only = super::PrincipalIdentity {
        machine: "britton-desktop".to_string(),
        user_login: None,
        token_id: None,
        role: crate::tokens::TokenRole::Admin,
        allowed_repos: alloc::vec::Vec::new(),
    };
    assert_eq!(machine_only.display_name(), "britton-desktop");
    assert!(machine_only.is_admin());
}

#[test]
fn principal_authorize_admin_and_writer_roles() {
    let admin = super::PrincipalIdentity {
        machine: "britton-desktop".to_string(),
        user_login: Some("britton@onix.dev".to_string()),
        token_id: None,
        role: crate::tokens::TokenRole::Admin,
        allowed_repos: alloc::vec!["only/one".to_string()],
    };
    assert!(
        admin
            .authorize(
                crate::tokens::ApiTokenAction::ProjectManage,
                Some("other/repo")
            )
            .is_ok()
    );
    assert!(
        admin
            .authorize(crate::tokens::ApiTokenAction::AdminControl, None)
            .is_ok()
    );

    let writer = super::PrincipalIdentity {
        machine: "alice-box".to_string(),
        user_login: Some("alice@onix.dev".to_string()),
        token_id: None,
        role: crate::tokens::TokenRole::RepoWriter,
        allowed_repos: alloc::vec!["OnixResearch/kiln".to_string()],
    };
    assert!(
        writer
            .authorize(
                crate::tokens::ApiTokenAction::WorkMutate,
                Some("onixresearch/KILN")
            )
            .is_ok()
    );
    assert!(
        writer
            .authorize(
                crate::tokens::ApiTokenAction::PaneControl,
                Some("onixresearch/kiln")
            )
            .is_ok()
    );
    assert!(
        writer
            .authorize(
                crate::tokens::ApiTokenAction::WorkMutate,
                Some("onixresearch/other")
            )
            .is_err()
    );
    assert!(
        writer
            .authorize(
                crate::tokens::ApiTokenAction::ProjectManage,
                Some("onixresearch/kiln")
            )
            .is_err()
    );
}

#[test]
fn principal_authorize_pr_author_and_readonly_roles() {
    let wildcard_pr = super::PrincipalIdentity {
        machine: "bob-box".to_string(),
        user_login: Some("bob@onix.dev".to_string()),
        token_id: None,
        role: crate::tokens::TokenRole::PrAuthor,
        allowed_repos: alloc::vec!["*".to_string()],
    };
    assert!(
        wildcard_pr
            .authorize(crate::tokens::ApiTokenAction::CairnWrite, Some("any/repo"))
            .is_ok()
    );
    assert!(
        wildcard_pr
            .authorize(
                crate::tokens::ApiTokenAction::ManageClaims,
                Some("any/repo")
            )
            .is_ok()
    );
    assert!(
        wildcard_pr
            .authorize(crate::tokens::ApiTokenAction::PaneObserve, Some("any/repo"))
            .is_ok()
    );
    assert!(
        wildcard_pr
            .authorize(crate::tokens::ApiTokenAction::PaneControl, Some("any/repo"))
            .is_err()
    );

    let reader = super::PrincipalIdentity {
        machine: "viewer-box".to_string(),
        user_login: Some("viewer@onix.dev".to_string()),
        token_id: None,
        role: crate::tokens::TokenRole::ReadOnly,
        allowed_repos: alloc::vec::Vec::new(),
    };
    assert!(
        reader
            .authorize(
                crate::tokens::ApiTokenAction::PaneObserve,
                Some("onixresearch/kiln")
            )
            .is_ok()
    );
    assert!(
        reader
            .authorize(
                crate::tokens::ApiTokenAction::CairnWrite,
                Some("onixresearch/kiln")
            )
            .is_err()
    );
}
