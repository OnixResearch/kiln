use alloc::string::ToString;

#[test]
fn policy_and_remediation_witnesses() {
    let writer = super::token_caller(crate::tokens::TokenRole::RepoWriter, &[]);
    let author = super::token_caller(crate::tokens::TokenRole::PrAuthor, &[]);
    let admin_tok = super::token_caller(crate::tokens::TokenRole::Admin, &[]);

    assert!(matches!(
        crate::surface::attest::prove_live_policy_reload(
            &writer,
            crate::surface::attest::LivePolicyReloadMode::Reconcile
        ),
        Err(crate::surface::attest::ActionBlock::InsufficientRole { .. })
    ));
    assert!(
        crate::surface::attest::prove_live_policy_reload(
            &admin_tok,
            crate::surface::attest::LivePolicyReloadMode::ReloadDisk
        )
        .is_ok()
    );
    assert!(matches!(
        crate::surface::attest::prove_remediation_apply(&author, "plan-1"),
        Err(crate::surface::attest::ActionBlock::InsufficientRole { .. })
    ));
    assert!(crate::surface::attest::prove_remediation_apply(&writer, "plan-1").is_ok());
}

#[test]
fn compute_scale_apply_witnesses() {
    let admin_tok = super::token_caller(crate::tokens::TokenRole::Admin, &[]);
    assert_eq!(
        crate::surface::attest::prove_compute_scale_apply(
            &admin_tok,
            "pool-1",
            crate::autoscaler::ComputeProviderKind::CloudApi,
            true
        ),
        Err(
            crate::surface::attest::ActionBlock::ComputeProviderFailClosed {
                provider: crate::autoscaler::ComputeProviderKind::CloudApi
            }
        )
    );
    assert_eq!(
        crate::surface::attest::prove_compute_scale_apply(
            &admin_tok,
            "pool-1",
            crate::autoscaler::ComputeProviderKind::Slurm,
            false
        ),
        Err(
            crate::surface::attest::ActionBlock::ComputeProviderFailClosed {
                provider: crate::autoscaler::ComputeProviderKind::Slurm
            }
        )
    );
    assert!(
        crate::surface::attest::prove_compute_scale_apply(
            &admin_tok,
            "pool-1",
            crate::autoscaler::ComputeProviderKind::Slurm,
            true
        )
        .is_ok()
    );
    assert!(
        crate::surface::attest::prove_compute_scale_apply(
            &admin_tok,
            "pool-1",
            crate::autoscaler::ComputeProviderKind::MicroVmPool,
            false
        )
        .is_ok()
    );
}

#[test]
fn finalizer_force_clear_witnesses() {
    let admin_tok = super::token_caller(crate::tokens::TokenRole::Admin, &[]);
    let peer = super::peer_admin();
    let pending = ["kiln.worktree/pruned"];
    let base = crate::surface::attest::FinalizerForceClearInput {
        attempt_id: "att-1",
        phase: "terminating",
        pending: &pending,
        key: "kiln.worktree/pruned",
        reason: "manual cleanup",
    };

    assert_eq!(
        crate::surface::attest::prove_finalizer_force_clear(&admin_tok, &base),
        Err(crate::surface::attest::ActionBlock::PeerOperatorRequired)
    );
    let running = crate::surface::attest::FinalizerForceClearInput {
        phase: "running",
        ..base
    };
    let terminal = crate::surface::attest::FinalizerForceClearInput {
        phase: "terminal",
        ..base
    };
    let other_key = crate::surface::attest::FinalizerForceClearInput {
        key: "kiln.claim/released",
        ..base
    };
    let blank_reason = crate::surface::attest::FinalizerForceClearInput {
        phase: "finalizer_stuck",
        reason: "   ",
        ..base
    };
    let valid_stuck = crate::surface::attest::FinalizerForceClearInput {
        phase: "finalizer_stuck",
        reason: "worktree pruned manually",
        ..base
    };
    assert_eq!(
        crate::surface::attest::prove_finalizer_force_clear(&peer, &running),
        Err(crate::surface::attest::ActionBlock::FinalizerInvalidPhase)
    );
    assert_eq!(
        crate::surface::attest::prove_finalizer_force_clear(&peer, &terminal),
        Err(crate::surface::attest::ActionBlock::FinalizerInvalidPhase)
    );
    assert_eq!(
        crate::surface::attest::prove_finalizer_force_clear(&peer, &other_key),
        Err(crate::surface::attest::ActionBlock::FinalizerKeyNotPending)
    );
    assert_eq!(
        crate::surface::attest::prove_finalizer_force_clear(&peer, &blank_reason),
        Err(crate::surface::attest::ActionBlock::FinalizerReasonInvalid)
    );
    assert!(crate::surface::attest::prove_finalizer_force_clear(&peer, &valid_stuck).is_ok());
}

#[test]
fn slurm_submit_and_cancel_witnesses() {
    let ready = super::slurm_ready();
    let full = crate::surface::attest::SlurmReadiness {
        active_jobs: 8,
        ..ready.clone()
    };
    let cmd = alloc::vec!["echo".to_string(), "ok".to_string()];
    let input = crate::surface::attest::SlurmSubmitInput {
        partition: Some("cpu"),
        cpus: 4,
        gpus: 0,
        memory_mb: 4096,
        time_limit_minutes: 60,
        command: &cmd,
        job_label: Some("job-1"),
    };
    let author = super::token_caller(crate::tokens::TokenRole::PrAuthor, &[]);
    let writer = super::token_caller(crate::tokens::TokenRole::RepoWriter, &[]);
    let ro = super::token_caller(crate::tokens::TokenRole::ReadOnly, &[]);
    let admin = super::token_caller(crate::tokens::TokenRole::Admin, &[]);

    assert!(matches!(
        crate::surface::attest::prove_slurm_submit(&ro, Some(&ready), &input),
        Err(crate::surface::attest::ActionBlock::InsufficientRole { .. })
    ));
    assert_eq!(
        crate::surface::attest::prove_slurm_submit(&author, None, &input),
        Err(crate::surface::attest::ActionBlock::SlurmNotConfigured)
    );
    assert_eq!(
        crate::surface::attest::prove_slurm_submit(&author, Some(&full), &input),
        Err(crate::surface::attest::ActionBlock::SlurmCapacityFull {
            active_jobs: 8,
            max_in_flight: 8
        })
    );
    let denied = crate::surface::attest::SlurmSubmitInput {
        partition: Some("unlisted-gpu"),
        ..input
    };
    assert_eq!(
        crate::surface::attest::prove_slurm_submit(&author, Some(&ready), &denied),
        Err(crate::surface::attest::ActionBlock::SlurmPartitionNotAllowed)
    );
    assert!(crate::surface::attest::prove_slurm_submit(&author, Some(&ready), &input).is_ok());
    assert!(matches!(
        crate::surface::attest::prove_slurm_cancel(&writer, Some(&ready), "1234", "RUNNING"),
        Err(crate::surface::attest::ActionBlock::InsufficientRole { .. })
    ));
    assert_eq!(
        crate::surface::attest::prove_slurm_cancel(&admin, Some(&ready), "1234", "COMPLETED"),
        Err(crate::surface::attest::ActionBlock::SlurmJobAlreadyTerminal)
    );
    assert!(
        crate::surface::attest::prove_slurm_cancel(&admin, Some(&ready), "1234", "RUNNING").is_ok()
    );
}
