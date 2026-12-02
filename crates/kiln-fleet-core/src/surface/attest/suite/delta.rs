use alloc::string::ToString;

#[test]
fn merge_train_flush_witnesses() {
    let admin = super::token_caller(crate::tokens::TokenRole::Admin, &[]);
    let writer = super::token_caller(crate::tokens::TokenRole::RepoWriter, &[]);
    let flush = crate::surface::attest::MergeTrainFlushInput {
        paused: false,
        has_active_batch: false,
        has_bisect: false,
        queued_len: 1,
        has_target_base_sha: true,
    };

    assert!(matches!(
        crate::surface::attest::prove_merge_train_flush(&writer, &flush),
        Err(crate::surface::attest::ActionBlock::InsufficientRole { .. })
    ));
    let paused = crate::surface::attest::MergeTrainFlushInput {
        paused: true,
        ..flush
    };
    let in_flight = crate::surface::attest::MergeTrainFlushInput {
        has_active_batch: true,
        ..flush
    };
    let no_sha = crate::surface::attest::MergeTrainFlushInput {
        has_target_base_sha: false,
        ..flush
    };
    let empty = crate::surface::attest::MergeTrainFlushInput {
        queued_len: 0,
        ..flush
    };
    let bisect = crate::surface::attest::MergeTrainFlushInput {
        has_bisect: true,
        queued_len: 0,
        has_target_base_sha: false,
        ..flush
    };
    let ready = crate::surface::attest::MergeTrainFlushInput {
        queued_len: 2,
        ..flush
    };

    assert_eq!(
        crate::surface::attest::prove_merge_train_flush(&admin, &paused),
        Err(crate::surface::attest::ActionBlock::MergeTrainPaused)
    );
    assert_eq!(
        crate::surface::attest::prove_merge_train_flush(&admin, &in_flight),
        Err(crate::surface::attest::ActionBlock::MergeTrainBatchInFlight)
    );
    assert_eq!(
        crate::surface::attest::prove_merge_train_flush(&admin, &no_sha),
        Err(crate::surface::attest::ActionBlock::MergeTrainMissingBaseSha)
    );
    assert_eq!(
        crate::surface::attest::prove_merge_train_flush(&admin, &empty),
        Err(crate::surface::attest::ActionBlock::MergeTrainEmpty)
    );
    assert!(crate::surface::attest::prove_merge_train_flush(&admin, &bisect).is_ok());
    assert!(crate::surface::attest::prove_merge_train_flush(&admin, &ready).is_ok());
}

#[test]
fn merge_train_enqueue_and_reorder_witnesses() {
    let admin = super::token_caller(crate::tokens::TokenRole::Admin, &[]);
    let existing = [42u64];
    let enq = crate::surface::attest::MergeTrainEnqueueInput {
        pr_number: 43,
        repository: "onixresearch/kiln",
        target_branch: "main",
        head_sha: "abc1234",
        reviewed: true,
        train_repository: Some("onixresearch/kiln"),
        train_target_branch: Some("main"),
        existing_pr_numbers: &existing,
        active_entry_count: 1,
        max_train_entries: 10,
    };
    let unreviewed = crate::surface::attest::MergeTrainEnqueueInput {
        reviewed: false,
        ..enq
    };
    let duplicate = crate::surface::attest::MergeTrainEnqueueInput {
        pr_number: 42,
        ..enq
    };
    assert_eq!(
        crate::surface::attest::prove_merge_train_enqueue(&admin, "anonymous", &enq),
        Err(crate::surface::attest::ActionBlock::MergeTrainActorRequired)
    );
    assert_eq!(
        crate::surface::attest::prove_merge_train_enqueue(&admin, "britton", &unreviewed),
        Err(crate::surface::attest::ActionBlock::MergeTrainPrNotReviewed)
    );
    assert_eq!(
        crate::surface::attest::prove_merge_train_enqueue(&admin, "britton", &duplicate),
        Err(crate::surface::attest::ActionBlock::MergeTrainDuplicatePr)
    );
    assert!(crate::surface::attest::prove_merge_train_enqueue(&admin, "britton", &enq).is_ok());

    let reorder = crate::surface::attest::MergeTrainReorderInput {
        actor: "britton",
        pr_number: 42,
        current_position: Some(1),
        new_position: 1,
        queue_len: 2,
    };
    let empty_q = crate::surface::attest::MergeTrainReorderInput {
        new_position: 2,
        queue_len: 0,
        ..reorder
    };
    let promote_top = crate::surface::attest::MergeTrainReorderInput {
        current_position: Some(2),
        new_position: 1,
        ..reorder
    };
    assert_eq!(
        crate::surface::attest::prove_merge_train_reorder(&admin, &reorder),
        Err(crate::surface::attest::ActionBlock::MergeTrainAlreadyAtTop)
    );
    assert_eq!(
        crate::surface::attest::prove_merge_train_reorder(&admin, &empty_q),
        Err(crate::surface::attest::ActionBlock::MergeTrainEmpty)
    );
    assert!(crate::surface::attest::prove_merge_train_reorder(&admin, &promote_top).is_ok());
    assert!(crate::surface::attest::prove_merge_train_dequeue(&admin, "britton", 42).is_ok());
}

#[test]
fn pane_control_and_input_witnesses() {
    let admin = super::token_caller(crate::tokens::TokenRole::Admin, &[]);
    let writer = super::token_caller(crate::tokens::TokenRole::RepoWriter, &[]);
    let other_holder = crate::surface::attest::PaneControlHolder {
        holder: "bob@host",
        expires_ms: 5_000,
    };
    let acquire = crate::surface::attest::PaneControlAcquireInput {
        machine: "aspen1",
        pane_id: "w1:p1",
        current_holder: Some(&other_holder),
        now_ms: 1_000,
        force: false,
    };
    let force_acquire = crate::surface::attest::PaneControlAcquireInput {
        force: true,
        ..acquire
    };
    assert_eq!(
        crate::surface::attest::prove_pane_control_acquire(&writer, &acquire),
        Err(
            crate::surface::attest::ActionBlock::PaneControlHeldByOther {
                holder: "bob@host".to_string()
            }
        )
    );
    assert!(crate::surface::attest::prove_pane_control_acquire(&admin, &force_acquire).is_ok());

    let pane_input = crate::surface::attest::PaneWindowInputSpec {
        machine: "aspen1",
        pane_id: "w1:p1",
        current_holder: Some(&other_holder),
        now_ms: 1_000,
        kind: crate::surface::attest::PaneInputKind::Interrupt,
        text: None,
    };
    let expired_input = crate::surface::attest::PaneWindowInputSpec {
        now_ms: 6_000,
        ..pane_input
    };
    assert_eq!(
        crate::surface::attest::prove_pane_window_input(&writer, &pane_input),
        Err(
            crate::surface::attest::ActionBlock::PaneControlHeldByOther {
                holder: "bob@host".to_string()
            }
        )
    );
    assert!(crate::surface::attest::prove_pane_window_input(&writer, &expired_input).is_ok());
}
