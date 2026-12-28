//! Pure unit tests for topological ordering, command building, and git SHA validation.

fn verify_cycle_rejection() -> Result<(), String> {
    let cyclic = vec![
        super::summary(
            "alpha",
            crate::cairn_lifecycle::CairnStage::Ready,
            false,
            &["beta"],
        ),
        super::summary(
            "beta",
            crate::cairn_lifecycle::CairnStage::Ready,
            false,
            &["gamma"],
        ),
        super::summary(
            "gamma",
            crate::cairn_lifecycle::CairnStage::Ready,
            false,
            &["alpha"],
        ),
    ];
    let err = super::super::plan_cairn_dag_order(&cyclic, None)
        .err()
        .ok_or_else(|| "expected cycle error".to_owned())?;
    assert_eq!(err.status(), 409);
    assert_eq!(err.code(), "cairn_dag_cycle");
    assert!(err.message().contains("alpha"));
    assert!(err.message().contains("beta"));
    assert!(err.message().contains("gamma"));
    Ok(())
}

#[test]
fn plan_cairn_dag_order_handles_diamond_root_filter_archived_and_cycles() -> Result<(), String> {
    let changes = vec![
        super::summary(
            "d",
            crate::cairn_lifecycle::CairnStage::Ready,
            false,
            &["c", "b"],
        ),
        super::summary(
            "c",
            crate::cairn_lifecycle::CairnStage::Ready,
            false,
            &["a"],
        ),
        super::summary(
            "b",
            crate::cairn_lifecycle::CairnStage::Ready,
            false,
            &["a"],
        ),
        super::summary("a", crate::cairn_lifecycle::CairnStage::Ready, false, &[]),
        super::summary("e", crate::cairn_lifecycle::CairnStage::Ready, false, &[]),
        super::summary("x", crate::cairn_lifecycle::CairnStage::Archived, true, &[]),
    ];

    let full =
        super::super::plan_cairn_dag_order(&changes, None).map_err(|err| format!("{err:?}"))?;
    let full_ids: Vec<&str> = full.iter().map(|c| c.change_id.as_str()).collect();
    assert_eq!(full_ids, vec!["a", "b", "c", "d", "e"]);
    assert!(!full_ids.contains(&"x"));

    let sub = super::super::plan_cairn_dag_order(&changes, Some("c"))
        .map_err(|err| format!("{err:?}"))?;
    let sub_ids: Vec<&str> = sub.iter().map(|c| c.change_id.as_str()).collect();
    assert_eq!(sub_ids, vec!["a", "c"]);

    let diamond = super::super::plan_cairn_dag_order(&changes, Some("d"))
        .map_err(|err| format!("{err:?}"))?;
    let diamond_ids: Vec<&str> = diamond.iter().map(|c| c.change_id.as_str()).collect();
    assert_eq!(diamond_ids, vec!["a", "b", "c", "d"]);

    assert_eq!(
        super::super::plan_cairn_dag_order(&changes, Some("missing"))
            .err()
            .map(|e| (e.status(), e.code())),
        Some((404, "cairn_dag_root_not_found"))
    );
    assert_eq!(
        super::super::plan_cairn_dag_order(&changes, Some("x"))
            .err()
            .map(|e| (e.status(), e.code())),
        Some((404, "cairn_dag_root_not_found"))
    );

    verify_cycle_rejection()
}

#[test]
fn build_cairn_agent_command_allowlists_agents_and_is_injection_free() -> Result<(), String> {
    let checkout = std::path::Path::new("/srv/repos/kiln");
    for kind in super::super::ALLOWED_CAIRN_AGENT_KINDS {
        let argv = super::super::build_cairn_agent_command(
            kind,
            "OnixResearch/Kiln",
            "add-feature",
            checkout,
        )
        .map_err(|err| format!("{err:?}"))?;
        assert_eq!(argv.first().map(String::as_str), Some("/bin/sh"));
        assert!(
            argv.iter()
                .all(|a| !a.is_empty() && !a.chars().any(char::is_control))
        );
        assert!(argv.iter().any(|a| a == "onixresearch/kiln"));
        assert!(argv.iter().any(|a| a == "add-feature-slurm"));
        assert!(
            argv.last()
                .is_some_and(|p| p.contains(".cairn/changes/add-feature/proposal.md"))
        );
        let script = argv.get(3).map(String::as_str).unwrap_or("");
        assert!(
            !script.contains("cd \"$1\""),
            "slurm agent script must NEVER fall back to canonical checkout `cd \"$1\"`: {script}"
        );
        assert!(
            script.contains("CARGO_TARGET_DIR=")
                && script.contains("CARGO_INCREMENTAL=0")
                && script.contains("trap "),
            "slurm agent script must isolate CARGO_TARGET_DIR + CARGO_INCREMENTAL=0 + cleanup trap: {script}"
        );
    }

    for bad in ["bash", "rm -rf /", "", "python3", "omp; id"] {
        assert_eq!(
            super::super::build_cairn_agent_command(
                bad,
                "onixresearch/kiln",
                "add-feature",
                checkout,
            )
            .err()
            .map(|e| e.code()),
            Some("cairn_dag_agent_invalid"),
            "expected rejection for agent={bad:?}"
        );
    }
    Ok(())
}

#[test]
fn parse_git_head_commit_and_git_base_ref_validate_strictly() -> Result<(), String> {
    let sha1 = "0123456789ABCDEF0123456789abcdef01234567";
    assert_eq!(
        super::super::parse_git_head_commit(&format!("  {sha1}\n")),
        Some(sha1.to_ascii_lowercase())
    );
    let sha256 = "a".repeat(64);
    assert_eq!(
        super::super::parse_git_head_commit(&sha256),
        Some(sha256.clone())
    );
    let sha1_rev = kiln_fleet_core::GitRevision::parse(sha1).map_err(String::from)?;
    let base = super::super::git_base_ref(&sha1_rev).map_err(|err| format!("{err:?}"))?;
    assert_eq!(base.provider_namespace.as_str(), "git");
    assert_eq!(base.native_kind.as_str(), "commit");
    assert_eq!(base.native_id.as_str(), sha1.to_ascii_lowercase());

    for bad in [
        "",
        "   ",
        "deadbeef",
        &"a".repeat(39),
        &"a".repeat(65),
        &format!("{}g", "a".repeat(39)),
        &format!("{}\n{}", "a".repeat(40), "b".repeat(40)),
    ] {
        assert_eq!(
            super::super::parse_git_head_commit(bad),
            None,
            "expected rejection for {bad:?}"
        );
        if let Ok(rev) = kiln_fleet_core::GitRevision::parse(bad) {
            assert_eq!(
                super::super::git_base_ref(&rev).err().map(|e| e.code()),
                Some("cairn_git_base_invalid")
            );
        }
    }
    Ok(())
}
