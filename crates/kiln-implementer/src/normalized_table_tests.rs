use std::collections::BTreeSet;
use std::io::Read as _;

use kiln_fleet_core::tokens::{
    ApiTokenMintSpec, AuthorAssociation, CreatePrApprovalInput, DecidePrApprovalInput,
    PrApprovalStatus, TokenRole, create_pr_approval, decide_pr_approval, mint_api_token_record,
};

use super::*;

fn test_enrollment() -> Enrollment {
    Enrollment {
        repositories: BTreeSet::new(),
        actors: BTreeSet::new(),
    }
}

#[test]
fn api_tokens_upsert_list_revoke_and_double_revoke_refusal() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(text)?;
    let db_path = dir.path().join("ledger.sqlite");
    let mut implementer = Implementer::open(&db_path, test_enrollment())?;

    assert!(implementer.list_api_tokens()?.is_empty());

    let record = mint_api_token_record(
        &ApiTokenMintSpec {
            label: "ci-runner".to_owned(),
            owner: "alice".to_owned(),
            role: TokenRole::RepoWriter,
            allowed_repos: vec!["onixresearch/*".to_owned()],
            ttl_secs: Some(3600),
        },
        "kiln_0123456789abcdef0123456789",
        10_000,
    )
    .map_err(diagnostic)?;

    implementer.upsert_api_token(&record)?;
    let listed = implementer.list_api_tokens()?;
    assert_eq!(listed, vec![record.clone()]);

    let mut updated = record.clone();
    updated.label = "ci-runner-v2".to_owned();
    implementer.upsert_api_token(&updated)?;
    assert_eq!(implementer.list_api_tokens()?, vec![updated.clone()]);

    assert_eq!(
        implementer.revoke_api_token_record("missing-token", 15_000)?,
        None
    );

    let revoked = implementer
        .revoke_api_token_record(&record.token_id, 20_000)?
        .ok_or_else(|| "expected minted token to be revoked".to_owned())?;
    assert_eq!(revoked.revoked_at_ms, Some(20_000));
    assert_eq!(implementer.list_api_tokens()?, vec![revoked]);

    let second_revoke = implementer.revoke_api_token_record(&record.token_id, 25_000);
    assert!(second_revoke.is_err());

    Ok(())
}

#[test]
fn pr_approvals_upsert_update_and_list() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(text)?;
    let db_path = dir.path().join("ledger.sqlite");
    let mut implementer = Implementer::open(&db_path, test_enrollment())?;

    assert!(implementer.list_pr_approvals()?.is_empty());

    let pending = create_pr_approval(&CreatePrApprovalInput {
        repository: "OnixResearch/kiln",
        pull_request_number: 42,
        candidate_id: "cand-42",
        revision: "rev-abc",
        author: "contributor-1",
        association: AuthorAssociation::FirstTimeContributor,
        now_ms: 1_000,
    })
    .map_err(diagnostic)?;
    implementer.upsert_pr_approval(&pending)?;
    assert_eq!(implementer.list_pr_approvals()?, vec![pending.clone()]);

    let approved = decide_pr_approval(
        &pending,
        &DecidePrApprovalInput {
            approver: "maintainer",
            approver_role: TokenRole::Admin,
            expected_candidate_id: "cand-42",
            approve: true,
            reason: Some("looks safe"),
            now_ms: 2_000,
        },
    )
    .map_err(diagnostic)?;
    implementer.upsert_pr_approval(&approved)?;

    let listed = implementer.list_pr_approvals()?;
    assert_eq!(listed.len(), 1);
    assert_eq!(
        listed.first().map(|entry| entry.status),
        Some(PrApprovalStatus::Approved)
    );
    assert_eq!(listed, vec![approved]);

    Ok(())
}

#[test]
fn nix_build_reuse_record_update_and_lookup_hit_miss() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(text)?;
    let db_path = dir.path().join("ledger.sqlite");
    let mut implementer = Implementer::open(&db_path, test_enrollment())?;

    assert_eq!(implementer.lookup_nix_build_reuse("missing-drv")?, None);

    let initial = CachedBuildHit {
        drv_hash: "drv-hash-1".to_owned(),
        output_paths: vec!["/nix/store/aaa-out".to_owned()],
        built_at_ms: 5_000,
    };
    implementer.record_nix_build_reuse(&initial)?;
    assert_eq!(
        implementer.lookup_nix_build_reuse("drv-hash-1")?,
        Some(initial)
    );

    let refreshed = CachedBuildHit {
        drv_hash: "drv-hash-1".to_owned(),
        output_paths: vec![
            "/nix/store/aaa-out".to_owned(),
            "/nix/store/bbb-dev".to_owned(),
        ],
        built_at_ms: 9_000,
    };
    implementer.record_nix_build_reuse(&refreshed)?;
    assert_eq!(
        implementer.lookup_nix_build_reuse("drv-hash-1")?,
        Some(refreshed)
    );

    Ok(())
}

#[test]
fn normalized_tables_persist_and_preserve_rollback_journal() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(text)?;
    let db_path = dir.path().join("ledger.sqlite");

    let token = mint_api_token_record(
        &ApiTokenMintSpec {
            label: "reader".to_owned(),
            owner: "bob".to_owned(),
            role: TokenRole::ReadOnly,
            allowed_repos: vec!["*".to_owned()],
            ttl_secs: Some(600),
        },
        "kiln_fedcba9876543210fedcba9876",
        1_000,
    )
    .map_err(diagnostic)?;
    let approval = create_pr_approval(&CreatePrApprovalInput {
        repository: "OnixResearch/kiln",
        pull_request_number: 7,
        candidate_id: "cand-7",
        revision: "rev-7",
        author: "guest",
        association: AuthorAssociation::None,
        now_ms: 2_000,
    })
    .map_err(diagnostic)?;
    let hit = CachedBuildHit {
        drv_hash: "drv-7".to_owned(),
        output_paths: vec!["/nix/store/777-pkg".to_owned()],
        built_at_ms: 3_000,
    };

    {
        let mut implementer = Implementer::open(&db_path, test_enrollment())?;
        implementer.upsert_api_token(&token)?;
        implementer.upsert_pr_approval(&approval)?;
        implementer.record_nix_build_reuse(&hit)?;

        let journal_mode: String = implementer
            .connection
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .map_err(text)?;
        assert_ne!(journal_mode.to_ascii_lowercase(), "wal");
    }

    let mut header = Vec::new();
    std::fs::File::open(&db_path)
        .and_then(|file| file.take(SQLITE_HEADER_BYTES).read_to_end(&mut header))
        .map_err(text)?;
    assert!(!sqlite_header_names_wal(&header));
    assert!(!dir.path().join("ledger.sqlite-wal").exists());
    assert!(!dir.path().join("ledger.sqlite-shm").exists());

    let mut read_only = Implementer::open_read_only(&db_path, test_enrollment())?;
    assert_eq!(read_only.list_api_tokens()?, vec![token.clone()]);
    assert_eq!(read_only.list_pr_approvals()?, vec![approval.clone()]);
    assert_eq!(
        read_only.lookup_nix_build_reuse("drv-7")?,
        Some(hit.clone())
    );

    assert!(read_only.upsert_api_token(&token).is_err());
    assert!(read_only.upsert_pr_approval(&approval).is_err());
    assert!(read_only.record_nix_build_reuse(&hit).is_err());

    Ok(())
}

#[test]
fn open_wal_and_snapshot_configure_exact_pragmas() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(text)?;
    let db_path = dir.path().join("wal-pragmas.sqlite");

    {
        let implementer = Implementer::open_wal(&db_path, test_enrollment())?;
        let journal_mode: String = implementer
            .connection
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .map_err(text)?;
        let synchronous: i64 = implementer
            .connection
            .query_row("PRAGMA synchronous", [], |row| row.get(0))
            .map_err(text)?;
        let wal_autocheckpoint: i64 = implementer
            .connection
            .query_row("PRAGMA wal_autocheckpoint", [], |row| row.get(0))
            .map_err(text)?;
        let busy_timeout: i64 = implementer
            .connection
            .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
            .map_err(text)?;
        let foreign_keys: i64 = implementer
            .connection
            .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
            .map_err(text)?;
        let temp_store: i64 = implementer
            .connection
            .query_row("PRAGMA temp_store", [], |row| row.get(0))
            .map_err(text)?;

        assert_eq!(journal_mode.to_ascii_lowercase(), "wal");
        assert_eq!(synchronous, 1);
        assert_eq!(wal_autocheckpoint, i64::from(WAL_AUTOCHECKPOINT_PAGES));
        assert_eq!(busy_timeout, u64_to_i64(WAL_BUSY_TIMEOUT_MS)?);
        assert_eq!(foreign_keys, 1);
        assert_eq!(temp_store, 2);
    }

    let snapshot = Implementer::open_read_only_snapshot(&db_path, test_enrollment())?;
    let query_only: i64 = snapshot
        .connection
        .query_row("PRAGMA query_only", [], |row| row.get(0))
        .map_err(text)?;
    let foreign_keys: i64 = snapshot
        .connection
        .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
        .map_err(text)?;
    let temp_store: i64 = snapshot
        .connection
        .query_row("PRAGMA temp_store", [], |row| row.get(0))
        .map_err(text)?;
    assert_eq!(query_only, 1);
    assert_eq!(foreign_keys, 1);
    assert_eq!(temp_store, 2);
    Ok(())
}

#[test]
fn operator_work_admit_reprioritize_reset_budget_promote_and_cancel_lifecycle() -> Result<(), String>
{
    let dir = tempfile::tempdir().map_err(text)?;
    let db_path = dir.path().join("operator-work.sqlite");
    let enrollment = Enrollment {
        repositories: std::collections::BTreeSet::from(["onix/kiln".to_owned()]),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };
    let mut implementer = Implementer::open_with_local_operator(&db_path, enrollment, "operator")?;

    // Invalid priority, budget, unenrolled repo, and escaping paths fail cleanly.
    assert!(
        implementer
            .admit_operator_work(
                &OperatorWorkSpec {
                    repository: "unknown/repo".to_owned(),
                    title: "fix".to_owned(),
                    requested_outcome: "fix it".to_owned(),
                    priority: 50,
                    permitted_paths: vec![],
                    interactive: true,
                    budget_attempts: 2,
                },
                "operator",
                1_000,
            )
            .is_err()
    );
    assert!(
        implementer
            .admit_operator_work(
                &OperatorWorkSpec {
                    repository: "onix/kiln".to_owned(),
                    title: "fix".to_owned(),
                    requested_outcome: "fix it".to_owned(),
                    priority: 256,
                    permitted_paths: vec![],
                    interactive: true,
                    budget_attempts: 2,
                },
                "operator",
                1_000,
            )
            .is_err()
    );
    assert!(
        implementer
            .admit_operator_work(
                &OperatorWorkSpec {
                    repository: "onix/kiln".to_owned(),
                    title: "fix".to_owned(),
                    requested_outcome: "fix it".to_owned(),
                    priority: 50,
                    permitted_paths: vec![],
                    interactive: true,
                    budget_attempts: 11,
                },
                "operator",
                1_000,
            )
            .is_err()
    );

    let (work_id, decision, work) = implementer.admit_operator_work(
        &OperatorWorkSpec {
            repository: "onix/kiln".to_owned(),
            title: "Operator task".to_owned(),
            requested_outcome: "Make the queue actionable".to_owned(),
            priority: 40,
            permitted_paths: vec!["crates/kiln-fleet".to_owned()],
            interactive: false,
            budget_attempts: 1,
        },
        "britton-desktop",
        1_000,
    )?;
    assert!(matches!(decision, AdmissionDecision::Admitted { .. }));
    assert!(!work.permitted_effects.contains(INTERACTIVE_AGENT_EFFECT));

    // Exhaust the budget by claiming and blocking one attempt.
    let claimed = implementer
        .claim_next(2_000, 10_000)?
        .ok_or("missing claim")?;
    implementer.block(&claimed.identity, claimed.fence, 2_100, "failed")?;
    assert!(implementer.claim_next(2_200, 10_000)?.is_none());

    // Reset budget (+2 attempts above 1 consumed -> budget = 3), reprioritize, promote to fleet.
    let budget_out = implementer.reset_work_budget(&work_id, 2, 3_000)?;
    assert_eq!(budget_out.work.budget.attempts, 3);
    assert_eq!(budget_out.work.revision, 2);

    let prio_out = implementer.reprioritize_work(&budget_out.new_work_id, 95, 3_100)?;
    assert_eq!(prio_out.work.priority, 95);
    assert_eq!(prio_out.work.revision, 3);

    let promo_out = implementer.promote_work_fleet(
        &prio_out.new_work_id,
        true,
        Some(vec![
            "crates/kiln-fleet".to_owned(),
            "crates/kiln-implementer".to_owned(),
        ]),
        3_200,
    )?;
    assert!(
        promo_out
            .work
            .permitted_effects
            .contains(INTERACTIVE_AGENT_EFFECT)
    );
    assert_eq!(promo_out.work.permitted_paths.len(), 2);
    assert_eq!(promo_out.work.revision, 4);

    // Old work_id is no longer active; mutating it must fail.
    assert!(implementer.reprioritize_work(&work_id, 10, 3_300).is_err());

    // Now it is eligible for claim again.
    let claimed_again = implementer.claim_next(3_400, 10_000)?;
    assert!(claimed_again.is_some());

    // Cancel work retires it from WorkLedger while keeping referenced attempt history.
    let retired = implementer.cancel_work(&promo_out.new_work_id, "no longer needed", 3_500)?;
    assert_eq!(retired.title, "Operator task");
    assert!(
        implementer
            .work()?
            .find_current_by_identity(&promo_out.new_work_id)
            .is_none()
    );
    assert!(
        implementer
            .cancel_work(&promo_out.new_work_id, "repeat", 3_600)
            .is_err()
    );
    Ok(())
}
