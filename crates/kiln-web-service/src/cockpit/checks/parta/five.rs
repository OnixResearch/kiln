#[test]
fn action_parser_validates_merge_train_actions_and_rejects_invalid_inputs() {
    assert_eq!(
        crate::cockpit::parse_action(b"action=merge_train_pause&reason=release+cut"),
        Ok(crate::cockpit::Action::MergeTrainPause {
            reason: Some("release cut".to_owned()),
        })
    );
    assert_eq!(
        crate::cockpit::parse_action(b"action=merge_train_pause"),
        Ok(crate::cockpit::Action::MergeTrainPause { reason: None })
    );
    assert_eq!(
        crate::cockpit::parse_action(b"action=merge_train_resume"),
        Ok(crate::cockpit::Action::MergeTrainResume)
    );
    assert_eq!(
        crate::cockpit::parse_action(b"action=merge_train_flush"),
        Ok(crate::cockpit::Action::MergeTrainFlush)
    );
    assert_eq!(
        crate::cockpit::parse_action(b"action=merge_train_dequeue&pr_number=101&reason=flaky+test"),
        Ok(crate::cockpit::Action::MergeTrainDequeue {
            pr_number: 101,
            reason: Some("flaky test".to_owned()),
        })
    );
    assert_eq!(
        crate::cockpit::parse_action(b"action=merge_train_dequeue&pr_number=42"),
        Ok(crate::cockpit::Action::MergeTrainDequeue {
            pr_number: 42,
            reason: None,
        })
    );
    assert_eq!(
        crate::cockpit::parse_action(b"action=merge_train_move_top&pr_number=102"),
        Ok(crate::cockpit::Action::MergeTrainMoveTop { pr_number: 102 })
    );
    assert_invalid_merge_train_inputs();
}

fn assert_invalid_merge_train_inputs() {
    for bad in [
        "action=merge_train_dequeue&pr_number=0",
        "action=merge_train_dequeue",
        "action=merge_train_dequeue&pr_number=-5",
        "action=merge_train_dequeue&pr_number=abc",
        "action=merge_train_move_top&pr_number=0",
        "action=merge_train_move_top",
        "action=merge_train_move_top&pr_number=12x",
    ] {
        assert_eq!(
            crate::cockpit::parse_action(bad.as_bytes()),
            Err("invalid_pr_number"),
            "expected invalid_pr_number for {bad:?}"
        );
    }
    let oversized_reason =
        "r".repeat(crate::cockpit::core::constants::MAX_MERGE_TRAIN_REASON_BYTES + 1);
    let pause_oversized = format!("action=merge_train_pause&reason={oversized_reason}");
    assert_eq!(
        crate::cockpit::parse_action(pause_oversized.as_bytes()),
        Err("invalid_merge_train_reason")
    );
    let dequeue_oversized =
        format!("action=merge_train_dequeue&pr_number=101&reason={oversized_reason}");
    assert_eq!(
        crate::cockpit::parse_action(dequeue_oversized.as_bytes()),
        Err("invalid_merge_train_reason")
    );
    assert_eq!(
        crate::cockpit::parse_action(b"action=merge_train_pause&reason=bad%0Aline"),
        Err("invalid_merge_train_reason")
    );
}

#[test]
fn action_parser_validates_cairn_sync_and_slurm_dag_launch() {
    assert_eq!(
        crate::cockpit::parse_action(b"action=cairn_sync_all"),
        Ok(crate::cockpit::Action::CairnSyncAll)
    );
    assert_eq!(
        crate::cockpit::parse_action(
            b"action=slurm_launch_cairn_dag&repository=OnixResearch%2FKiln"
        ),
        Ok(crate::cockpit::Action::SlurmLaunchCairnDag {
            repository: "onixresearch/kiln".to_owned(),
            root_change_id: None,
            agent_kind: "omp".to_owned(),
            partition: None,
            dry_run: false,
        })
    );
    for (agent, dry_raw, is_dry_expected, partition_raw, partition_expected) in [
        ("omp", "true", true, "gpu-a100", Some("gpu-a100")),
        ("claude", "on", true, "compute_01", Some("compute_01")),
        ("codex", "1", true, "", None),
        ("agy", "false", false, "batch.1", Some("batch.1")),
    ] {
        let body = format!(
            "action=slurm_launch_cairn_dag&repository=onixresearch%2Fkiln&root_change_id=add-fast-path&agent_kind={agent}&partition={partition_raw}&dry_run={dry_raw}"
        );
        assert_eq!(
            crate::cockpit::parse_action(body.as_bytes()),
            Ok(crate::cockpit::Action::SlurmLaunchCairnDag {
                repository: "onixresearch/kiln".to_owned(),
                root_change_id: Some("add-fast-path".to_owned()),
                agent_kind: agent.to_owned(),
                partition: partition_expected.map(str::to_owned),
                dry_run: is_dry_expected,
            }),
            "expected valid parse for {body:?}"
        );
    }
}

#[test]
fn action_parser_rejects_invalid_slurm_dag_inputs() {
    for bad_cid in ["../evil", "a/b", ".hidden", "foo..bar", "bad%0Aid"] {
        let body = format!(
            "action=slurm_launch_cairn_dag&repository=onixresearch%2Fkiln&root_change_id={bad_cid}"
        );
        assert_eq!(
            crate::cockpit::parse_action(body.as_bytes()),
            Err("invalid_root_change_id"),
            "expected invalid_root_change_id for {bad_cid:?}"
        );
    }
    let oversized_repo = format!("onixresearch/{}", "r".repeat(130));
    let oversized_repo_body =
        format!("action=slurm_launch_cairn_dag&repository={oversized_repo}&agent_kind=omp");
    for bad in [
        "action=slurm_launch_cairn_dag&agent_kind=omp",
        "action=slurm_launch_cairn_dag&repository=&agent_kind=omp",
        "action=slurm_launch_cairn_dag&repository=only-one-segment&agent_kind=omp",
        "action=slurm_launch_cairn_dag&repository=a/b/c&agent_kind=omp",
        "action=slurm_launch_cairn_dag&repository=..%2Fkiln&agent_kind=omp",
        "action=slurm_launch_cairn_dag&repository=onix%2F..&agent_kind=omp",
        "action=slurm_launch_cairn_dag&repository=onix%2Fkiln..bad&agent_kind=omp",
        "action=slurm_launch_cairn_dag&repository=onix%5Ckiln&agent_kind=omp",
        "action=slurm_launch_cairn_dag&repository=onix%2Fkiln%20space&agent_kind=omp",
        "action=slurm_launch_cairn_dag&repository=onix%2Fkiln%0Anewline&agent_kind=omp",
        oversized_repo_body.as_str(),
    ] {
        assert_eq!(
            crate::cockpit::parse_action(bad.as_bytes()),
            Err("invalid_repository"),
            "expected invalid_repository for {bad:?}"
        );
    }
    assert_invalid_slurm_dag_agent_partition_and_dry_run();
}

fn assert_invalid_slurm_dag_agent_partition_and_dry_run() {
    for bad_agent in ["", "bash", "OMP", "sh", "../omp", "gpt", "claude\n"] {
        let body = format!(
            "action=slurm_launch_cairn_dag&repository=onixresearch%2Fkiln&agent_kind={bad_agent}"
        );
        assert_eq!(
            crate::cockpit::parse_action(body.as_bytes()),
            Err("invalid_agent_kind"),
            "expected invalid_agent_kind for {bad_agent:?}"
        );
    }
    let oversized_part = "p".repeat(crate::cockpit::core::constants::MAX_SLURM_PARTITION_BYTES + 1);
    for bad_part in [
        "../gpu",
        "gpu..1",
        "-gpu",
        ".gpu",
        "gpu/a100",
        "gpu a100",
        "gpu%0Aa100",
        oversized_part.as_str(),
    ] {
        let body = format!(
            "action=slurm_launch_cairn_dag&repository=onixresearch%2Fkiln&agent_kind=omp&partition={bad_part}"
        );
        assert_eq!(
            crate::cockpit::parse_action(body.as_bytes()),
            Err("invalid_partition"),
            "expected invalid_partition for {bad_part:?}"
        );
    }
    assert_eq!(
        crate::cockpit::parse_action(
            b"action=slurm_launch_cairn_dag&repository=onixresearch%2Fkiln&agent_kind=omp&dry_run=maybe"
        ),
        Err("invalid_dry_run_flag")
    );
}
