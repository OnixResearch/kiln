use alloc::string::ToString;

#[test]
fn caller_auth_context_mirrors_whoami_and_repo_scope() {
    let dto = crate::wire_types::CallerWhoamiDto {
        principal: "alice@host".to_string(),
        machine: "host-a".to_string(),
        user_login: Some("alice".to_string()),
        token_id: Some("tok-1".to_string()),
        role: crate::tokens::TokenRole::RepoWriter,
        allowed_repos: alloc::vec!["onixresearch/*".to_string()],
        can_mutate_work: true,
        can_write_cairn: true,
        can_manage_projects: false,
        can_control_panes: true,
        is_admin: false,
    };
    let ctx = crate::surface::attest::CallerAuthContext::from_whoami(Some(&dto), true);
    assert!(ctx.is_connected());
    assert!(!ctx.is_peer_operator());
    assert!(ctx.repo_in_scope("onixresearch/kiln"));
    assert!(!ctx.repo_in_scope("otherorg/repo"));
    assert!(ctx.permits_action(crate::tokens::ApiTokenAction::WorkMutate));
    assert!(!ctx.permits_action(crate::tokens::ApiTokenAction::ProjectManage));

    let admin_with_token = crate::wire_types::CallerWhoamiDto {
        role: crate::tokens::TokenRole::Admin,
        is_admin: true,
        token_id: Some("tok-admin".to_string()),
        ..dto.clone()
    };
    let tok_admin =
        crate::surface::attest::CallerAuthContext::from_whoami(Some(&admin_with_token), true);
    assert!(tok_admin.is_admin());
    assert!(!tok_admin.is_peer_operator());

    let admin_peer = crate::wire_types::CallerWhoamiDto {
        role: crate::tokens::TokenRole::Admin,
        is_admin: true,
        token_id: None,
        ..dto
    };
    assert!(
        crate::surface::attest::CallerAuthContext::from_whoami(Some(&admin_peer), true)
            .is_peer_operator()
    );
    assert!(!crate::surface::attest::CallerAuthContext::from_whoami(None, true).is_connected());
}

#[test]
fn operator_capability_and_dispatch_toggle_gates() {
    assert_eq!(
        crate::surface::attest::prove_operator_capability(false, true),
        Err(crate::surface::attest::ActionBlock::OperatorRoleRequired)
    );
    assert_eq!(
        crate::surface::attest::prove_operator_capability(true, false),
        Err(crate::surface::attest::ActionBlock::NotConnected)
    );
    assert!(crate::surface::attest::prove_operator_capability(true, true).is_ok());

    let admin_tok = super::token_caller(crate::tokens::TokenRole::Admin, &[]);
    assert_eq!(
        crate::surface::attest::prove_dispatch_toggle(&admin_tok, "running", true),
        Err(crate::surface::attest::ActionBlock::PeerOperatorRequired)
    );
    assert_eq!(
        crate::surface::attest::prove_dispatch_toggle(&super::peer_admin(), "unknown", true),
        Err(crate::surface::attest::ActionBlock::DispatchStateUnknown)
    );
    assert_eq!(
        crate::surface::attest::prove_dispatch_toggle(&super::peer_admin(), "connecting", false),
        Err(crate::surface::attest::ActionBlock::DispatchStateUnknown)
    );
    let ok = crate::surface::attest::prove_dispatch_toggle(&super::peer_admin(), "running", true);
    assert!(ok.is_ok());
    assert_eq!(ok.map(|w| w.into_inner().pause), Ok(true));
}

#[test]
fn machine_pause_resume_drain_enforce_label_degraded_and_budget() {
    let auth = super::peer_admin();
    let budgets = alloc::vec![crate::scheduling::FleetDisruptionBudget {
        name: "gpu-pool".to_string(),
        hosts: alloc::vec!["aspen1".to_string(), "aspen2".to_string()],
        max_unavailable: 1,
    }];
    let mut unavailable = alloc::collections::BTreeSet::new();
    unavailable.insert("aspen1".to_string());

    assert_eq!(
        crate::surface::attest::prove_machine_pause(&auth, "aspen2", &budgets, &unavailable),
        Err(
            crate::surface::attest::ActionBlock::DisruptionBudgetExceeded {
                budget: "gpu-pool".to_string(),
                max_unavailable: 1,
            }
        )
    );
    assert!(
        crate::surface::attest::prove_machine_pause(&auth, "aspen1", &budgets, &unavailable)
            .is_ok()
    );
    assert!(
        crate::surface::attest::prove_machine_pause(&auth, "desktop", &budgets, &unavailable)
            .is_ok()
    );
    assert_eq!(
        crate::surface::attest::prove_machine_pause(&auth, "unknown", &budgets, &unavailable),
        Err(crate::surface::attest::ActionBlock::InvalidMachineLabel)
    );
    assert_eq!(
        crate::surface::attest::prove_machine_drain(&auth, "UPPER_BAD", true),
        Err(crate::surface::attest::ActionBlock::InvalidMachineLabel)
    );
    assert_eq!(
        crate::surface::attest::prove_machine_resume(&auth, "aspen1", true),
        Err(crate::surface::attest::ActionBlock::MachineDegradedCannotResume)
    );
    assert!(crate::surface::attest::prove_machine_resume(&auth, "aspen1", false).is_ok());
}

#[test]
fn attempt_and_hc_connection_witnesses() {
    let admin = super::token_caller(crate::tokens::TokenRole::Admin, &[]);
    let writer = super::token_caller(crate::tokens::TokenRole::RepoWriter, &[]);
    let peer = super::peer_admin();

    assert_eq!(
        crate::surface::attest::prove_attempt_prompt(
            &peer,
            "att-1",
            "handoff_received",
            "claude",
            "hi"
        ),
        Err(crate::surface::attest::ActionBlock::AttemptAfterHandoff)
    );
    assert_eq!(
        crate::surface::attest::prove_attempt_interrupt(&peer, "att-1", "running", ""),
        Err(crate::surface::attest::ActionBlock::AttemptNotStarted)
    );
    assert!(
        crate::surface::attest::prove_attempt_prompt(
            &peer, "att-1", "running", "claude", "continue"
        )
        .is_ok()
    );
    assert_eq!(
        crate::surface::attest::prove_hc_connection_remove(
            &writer,
            "my-conn",
            true,
            "someone-else"
        ),
        Err(crate::surface::attest::ActionBlock::NotResourceOwner)
    );
    assert_eq!(
        crate::surface::attest::prove_hc_connection_remove(&admin, "all", true, "token-user"),
        Err(crate::surface::attest::ActionBlock::HcConnectionStaticOrReserved)
    );
    assert!(
        crate::surface::attest::prove_hc_connection_remove(&writer, "my-conn", true, "token-user")
            .is_ok()
    );
}
