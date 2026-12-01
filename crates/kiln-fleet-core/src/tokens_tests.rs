use alloc::string::String;
use alloc::vec;

use revocation_view_core::{AuthenticityObservation, CompletenessObservation};

use super::*;
use crate::admission::admit_revocation_snapshot;

const NOW_MS: u64 = 1_700_001_000_000;
const VALID_TOKEN_A: &str = "kiln_secret_token_alpha_0123456789";
const VALID_TOKEN_B: &str = "kiln_secret_token_bravo_9876543210";

fn mint_spec(
    role: TokenRole,
    allowed_repos: Vec<String>,
    ttl_secs: Option<u64>,
) -> ApiTokenMintSpec {
    ApiTokenMintSpec {
        label: String::from("ci-runner-key"),
        owner: String::from("britton-desktop"),
        role,
        allowed_repos,
        ttl_secs,
    }
}

fn active_revocation_snapshot(revoked_entries: &[&str]) -> RevocationSnapshot {
    admit_revocation_snapshot(
        "kiln-token-authority",
        4,
        1_700_000_500,
        1_700_000_000,
        1_700_005_000,
        CompletenessObservation::Complete,
        AuthenticityObservation::Verified,
        revoked_entries,
        64,
        1,
    )
    .unwrap_or_else(|err| unreachable!("{err:?}"))
}

#[test]
fn mint_and_verify_roundtrip_with_clean_snapshot() {
    let spec = mint_spec(
        TokenRole::RepoWriter,
        vec![String::from("OnixResearch/kiln")],
        Some(3_600),
    );
    let record = mint_api_token_record(&spec, VALID_TOKEN_A, NOW_MS)
        .unwrap_or_else(|err| unreachable!("{err:?}"));
    assert_eq!(record.token_id.len(), 64);
    assert_eq!(record.digest_blake3.len(), 64);
    assert_eq!(record.created_ms, NOW_MS);
    assert_eq!(record.expires_ms, NOW_MS + 3_600_000);
    assert_eq!(record.revoked_at_ms, None);

    let snapshot = active_revocation_snapshot(&["some-other-revoked-actor"]);
    let verified = verify_api_token(
        VALID_TOKEN_A,
        core::slice::from_ref(&record),
        ApiTokenAction::ManageClaims,
        Some("onixresearch/KILN"),
        NOW_MS + 10_000,
        Some(&snapshot),
    )
    .unwrap_or_else(|err| unreachable!("{err:?}"));

    assert_eq!(
        verified,
        ApiTokenAuthResult {
            token_id: record.token_id,
            owner: String::from("britton-desktop"),
            role: TokenRole::RepoWriter,
        }
    );

    // Default TTL applies when `ttl_secs` is None.
    let default_record = mint_api_token_record(
        &mint_spec(TokenRole::ReadOnly, vec![String::from("*")], None),
        VALID_TOKEN_B,
        NOW_MS,
    )
    .unwrap_or_else(|err| unreachable!("{err:?}"));
    assert_eq!(
        default_record.expires_ms,
        NOW_MS + DEFAULT_TOKEN_TTL_SECS * 1_000
    );
}

#[test]
fn hash_api_token_validates_prefix_bounds_and_charset() {
    let digest_a = hash_api_token(VALID_TOKEN_A).unwrap_or_else(|err| unreachable!("{err:?}"));
    let digest_a_again =
        hash_api_token(VALID_TOKEN_A).unwrap_or_else(|err| unreachable!("{err:?}"));
    let digest_b = hash_api_token(VALID_TOKEN_B).unwrap_or_else(|err| unreachable!("{err:?}"));
    assert_eq!(digest_a, digest_a_again);
    assert_ne!(digest_a, digest_b);
    assert_eq!(digest_a.len(), 64);

    // Missing prefix.
    let err = hash_api_token("bad_prefix_0123456789abcdef")
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "fleet_token_prefix");

    // Too short (< MIN_API_TOKEN_BYTES).
    let short = "kiln_short_123456";
    assert!(short.len() < MIN_API_TOKEN_BYTES);
    let err = hash_api_token(short)
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "fleet_token_format");

    // Too long (> MAX_API_TOKEN_BYTES).
    let mut long = String::from(API_TOKEN_PREFIX);
    long.push_str(&"a".repeat(MAX_API_TOKEN_BYTES));
    let err = hash_api_token(&long)
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "fleet_token_format");

    // Whitespace or control char inside token.
    let err = hash_api_token("kiln_has space_0123456789012")
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "fleet_token_format");
}

#[test]
fn mint_rejects_invalid_specs_and_bounds() {
    let bad_ttl_low = mint_spec(TokenRole::ReadOnly, vec![], Some(MIN_TOKEN_TTL_SECS - 1));
    assert_eq!(
        mint_api_token_record(&bad_ttl_low, VALID_TOKEN_A, NOW_MS)
            .err()
            .unwrap_or_else(|| unreachable!())
            .code,
        "fleet_token_ttl"
    );

    let bad_ttl_high = mint_spec(TokenRole::ReadOnly, vec![], Some(MAX_TOKEN_TTL_SECS + 1));
    assert_eq!(
        mint_api_token_record(&bad_ttl_high, VALID_TOKEN_A, NOW_MS)
            .err()
            .unwrap_or_else(|| unreachable!())
            .code,
        "fleet_token_ttl"
    );

    let bad_repo_pattern = mint_spec(
        TokenRole::RepoWriter,
        vec![String::from("OnixResearch/*/*")],
        Some(120),
    );
    assert_eq!(
        mint_api_token_record(&bad_repo_pattern, VALID_TOKEN_A, NOW_MS)
            .err()
            .unwrap_or_else(|| unreachable!())
            .code,
        "fleet_token_repo_pattern"
    );

    let mut too_many_repos = Vec::new();
    for index in 0..=MAX_TOKEN_REPOS {
        too_many_repos.push(alloc::format!("onix/repo-{index}"));
    }
    let excess_repos = mint_spec(TokenRole::RepoWriter, too_many_repos, Some(120));
    assert_eq!(
        mint_api_token_record(&excess_repos, VALID_TOKEN_A, NOW_MS)
            .err()
            .unwrap_or_else(|| unreachable!())
            .code,
        "fleet_token_repos_limit"
    );

    let bad_label = ApiTokenMintSpec {
        label: String::from("  leading-space"),
        owner: String::from("britton-desktop"),
        role: TokenRole::ReadOnly,
        allowed_repos: vec![],
        ttl_secs: Some(120),
    };
    assert_eq!(
        mint_api_token_record(&bad_label, VALID_TOKEN_A, NOW_MS)
            .err()
            .unwrap_or_else(|| unreachable!())
            .code,
        "fleet_token_label"
    );
}

#[test]
fn verify_rejects_digest_mismatch_and_expired_tokens() {
    let record = mint_api_token_record(
        &mint_spec(TokenRole::Admin, vec![String::from("*")], Some(120)),
        VALID_TOKEN_A,
        NOW_MS,
    )
    .unwrap_or_else(|err| unreachable!("{err:?}"));

    // Mismatched plaintext token rejected (constant-time digest compare).
    let mismatch_err = verify_api_token(
        VALID_TOKEN_B,
        core::slice::from_ref(&record),
        ApiTokenAction::ReadFleet,
        None,
        NOW_MS + 1_000,
        None,
    )
    .err()
    .unwrap_or_else(|| unreachable!());
    assert_eq!(mismatch_err.code, "fleet_token_invalid");

    // Mutated digest in stored record also rejected.
    let mut tampered = record.clone();
    tampered.digest_blake3 = "0".repeat(64);
    let tampered_err = verify_api_token(
        VALID_TOKEN_A,
        &[tampered],
        ApiTokenAction::ReadFleet,
        None,
        NOW_MS + 1_000,
        None,
    )
    .err()
    .unwrap_or_else(|| unreachable!());
    assert_eq!(tampered_err.code, "fleet_token_invalid");

    // Expired at exact boundary (`now_ms == expires_ms`).
    let expired_err = verify_api_token(
        VALID_TOKEN_A,
        core::slice::from_ref(&record),
        ApiTokenAction::ReadFleet,
        None,
        record.expires_ms,
        None,
    )
    .err()
    .unwrap_or_else(|| unreachable!());
    assert_eq!(expired_err.code, "fleet_token_expired");
}

#[test]
fn verify_rejects_revoked_tokens_via_record_and_revocation_view_core() {
    let record = mint_api_token_record(
        &mint_spec(TokenRole::Admin, vec![String::from("*")], Some(3_600)),
        VALID_TOKEN_A,
        NOW_MS,
    )
    .unwrap_or_else(|err| unreachable!("{err:?}"));

    // 1. Direct record revocation.
    let revoked =
        revoke_api_token(&record, NOW_MS + 5_000).unwrap_or_else(|err| unreachable!("{err:?}"));
    assert_eq!(revoked.revoked_at_ms, Some(NOW_MS + 5_000));

    let double_revoke_err = revoke_api_token(&revoked, NOW_MS + 6_000)
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(double_revoke_err.code, "fleet_token_already_revoked");

    let record_revoked_err = verify_api_token(
        VALID_TOKEN_A,
        &[revoked],
        ApiTokenAction::ReadFleet,
        None,
        NOW_MS + 10_000,
        None,
    )
    .err()
    .unwrap_or_else(|| unreachable!());
    assert_eq!(record_revoked_err.code, "fleet_token_revoked");

    // 2. Revocation via revocation-view-core matching `token_id`.
    let by_token_snapshot = active_revocation_snapshot(&[&record.token_id]);
    let token_snap_err = verify_api_token(
        VALID_TOKEN_A,
        core::slice::from_ref(&record),
        ApiTokenAction::ReadFleet,
        None,
        NOW_MS + 10_000,
        Some(&by_token_snapshot),
    )
    .err()
    .unwrap_or_else(|| unreachable!());
    assert_eq!(token_snap_err.code, "fleet_token_revoked");
    assert_eq!(token_snap_err.field, "token_id");

    // 3. Revocation via revocation-view-core matching `owner`.
    let by_owner_snapshot = active_revocation_snapshot(&[&record.owner]);
    let owner_snap_err = verify_api_token(
        VALID_TOKEN_A,
        core::slice::from_ref(&record),
        ApiTokenAction::ReadFleet,
        None,
        NOW_MS + 10_000,
        Some(&by_owner_snapshot),
    )
    .err()
    .unwrap_or_else(|| unreachable!());
    assert_eq!(owner_snap_err.code, "fleet_token_revoked");
    assert_eq!(owner_snap_err.field, "owner");

    // 4. Partial/unauthenticated/expired revocation snapshot fails closed.
    let partial_snapshot = admit_revocation_snapshot(
        "kiln-token-authority",
        4,
        1_700_000_500,
        1_700_000_000,
        1_700_005_000,
        CompletenessObservation::Partial,
        AuthenticityObservation::Verified,
        &[],
        64,
        1,
    )
    .unwrap_or_else(|err| unreachable!("{err:?}"));
    let untrusted_err = verify_api_token(
        VALID_TOKEN_A,
        &[record],
        ApiTokenAction::ReadFleet,
        None,
        NOW_MS + 10_000,
        Some(&partial_snapshot),
    )
    .err()
    .unwrap_or_else(|| unreachable!());
    assert_eq!(untrusted_err.code, "fleet_revocation_view_untrusted");
}

#[test]
fn role_permissions_and_repo_scope_wildcards_enforced() {
    // Permission matrix checks.
    assert!(role_permits(TokenRole::Admin, ApiTokenAction::AdminControl));
    assert!(role_permits(TokenRole::Admin, ApiTokenAction::ManageTokens));
    assert!(role_permits(
        TokenRole::Admin,
        ApiTokenAction::ProjectManage
    ));
    assert!(role_permits(
        TokenRole::RepoWriter,
        ApiTokenAction::ApprovePr
    ));
    assert!(role_permits(
        TokenRole::RepoWriter,
        ApiTokenAction::ManageEffects
    ));
    assert!(role_permits(
        TokenRole::RepoWriter,
        ApiTokenAction::WorkMutate
    ));
    assert!(role_permits(
        TokenRole::RepoWriter,
        ApiTokenAction::CairnWrite
    ));
    assert!(role_permits(
        TokenRole::RepoWriter,
        ApiTokenAction::PaneObserve
    ));
    assert!(role_permits(
        TokenRole::RepoWriter,
        ApiTokenAction::PaneControl
    ));
    assert!(!role_permits(
        TokenRole::RepoWriter,
        ApiTokenAction::ProjectManage
    ));
    assert!(!role_permits(
        TokenRole::RepoWriter,
        ApiTokenAction::ManageTokens
    ));
    assert!(!role_permits(
        TokenRole::RepoWriter,
        ApiTokenAction::AdminControl
    ));
    assert!(role_permits(
        TokenRole::PrAuthor,
        ApiTokenAction::TriggerBuild
    ));
    assert!(role_permits(
        TokenRole::PrAuthor,
        ApiTokenAction::ManageClaims
    ));
    assert!(role_permits(
        TokenRole::PrAuthor,
        ApiTokenAction::PaneObserve
    ));
    assert!(role_permits(
        TokenRole::PrAuthor,
        ApiTokenAction::CairnWrite
    ));
    assert!(!role_permits(
        TokenRole::PrAuthor,
        ApiTokenAction::ApprovePr
    ));
    assert!(!role_permits(
        TokenRole::PrAuthor,
        ApiTokenAction::WorkMutate
    ));
    assert!(!role_permits(
        TokenRole::PrAuthor,
        ApiTokenAction::PaneControl
    ));
    assert!(!role_permits(
        TokenRole::PrAuthor,
        ApiTokenAction::ProjectManage
    ));
    assert!(role_permits(TokenRole::ReadOnly, ApiTokenAction::ReadFleet));
    assert!(role_permits(
        TokenRole::ReadOnly,
        ApiTokenAction::PaneObserve
    ));
    assert!(!role_permits(
        TokenRole::ReadOnly,
        ApiTokenAction::TriggerBuild
    ));
    assert!(!role_permits(
        TokenRole::ReadOnly,
        ApiTokenAction::PaneControl
    ));
    assert!(!role_permits(
        TokenRole::ReadOnly,
        ApiTokenAction::CairnWrite
    ));

    // Repo scope checks.
    assert!(repo_matches_scope("OnixResearch/kiln", "*"));
    assert!(repo_matches_scope("OnixResearch/kiln", "onixresearch/*"));
    assert!(repo_matches_scope("OnixResearch/kiln", "ONIXRESEARCH/kiln"));
    assert!(!repo_matches_scope("OtherOrg/kiln", "onixresearch/*"));
    assert!(!repo_matches_scope(
        "OnixResearch/kiln",
        "onixresearch/noble"
    ));
    assert!(!repo_matches_scope(
        "OnixResearch/kiln/sub",
        "onixresearch/*"
    ));
    assert!(!repo_matches_scope("", "*"));
    assert!(!repo_matches_scope("OnixResearch/kiln", "*/*"));

    // Verify rejects insufficient role.
    let pr_author_record = mint_api_token_record(
        &mint_spec(
            TokenRole::PrAuthor,
            vec![String::from("OnixResearch/*")],
            Some(3_600),
        ),
        VALID_TOKEN_A,
        NOW_MS,
    )
    .unwrap_or_else(|err| unreachable!("{err:?}"));

    let role_err = verify_api_token(
        VALID_TOKEN_A,
        core::slice::from_ref(&pr_author_record),
        ApiTokenAction::ApprovePr,
        Some("OnixResearch/kiln"),
        NOW_MS + 1_000,
        None,
    )
    .err()
    .unwrap_or_else(|| unreachable!());
    assert_eq!(role_err.code, "fleet_token_forbidden");

    // Verify allows matching wildcard org repo, rejects non-matching org repo.
    assert!(
        verify_api_token(
            VALID_TOKEN_A,
            core::slice::from_ref(&pr_author_record),
            ApiTokenAction::TriggerBuild,
            Some("onixresearch/noble-lang"),
            NOW_MS + 1_000,
            None,
        )
        .is_ok()
    );
    let scope_err = verify_api_token(
        VALID_TOKEN_A,
        &[pr_author_record],
        ApiTokenAction::TriggerBuild,
        Some("brittonr/nix-redox"),
        NOW_MS + 1_000,
        None,
    )
    .err()
    .unwrap_or_else(|| unreachable!());
    assert_eq!(scope_err.code, "fleet_token_repo_denied");
}

#[test]
fn pr_trust_and_approval_gate_prevent_toctou_and_unauthorized_approvers() {
    let trusted = [
        AuthorAssociation::Owner,
        AuthorAssociation::Member,
        AuthorAssociation::Collaborator,
    ];
    assert!(evaluate_pr_trust(AuthorAssociation::Owner, &trusted));
    assert!(evaluate_pr_trust(AuthorAssociation::Collaborator, &trusted));
    assert!(!evaluate_pr_trust(AuthorAssociation::Contributor, &trusted));
    assert!(!evaluate_pr_trust(
        AuthorAssociation::FirstTimeContributor,
        &trusted
    ));
    assert!(!evaluate_pr_trust(AuthorAssociation::None, &trusted));
    assert!(!evaluate_pr_trust(
        AuthorAssociation::None,
        &[AuthorAssociation::None]
    ));

    let pending = create_pr_approval(
        "OnixResearch/kiln",
        42,
        "cand-sha-111",
        "rev-commit-111",
        "external-contributor",
        AuthorAssociation::FirstTimeContributor,
        NOW_MS,
    )
    .unwrap_or_else(|err| unreachable!("{err:?}"));
    assert_eq!(pending.status, PrApprovalStatus::Pending);
    assert_eq!(pending.approval_id.len(), 64);

    // Deterministic approval_id for identical inputs.
    let pending_dup = create_pr_approval(
        "OnixResearch/kiln",
        42,
        "cand-sha-111",
        "rev-commit-111",
        "external-contributor",
        AuthorAssociation::FirstTimeContributor,
        NOW_MS,
    )
    .unwrap_or_else(|err| unreachable!("{err:?}"));
    assert_eq!(pending.approval_id, pending_dup.approval_id);

    // ReadOnly and PrAuthor cannot decide PR approvals.
    for role in [TokenRole::ReadOnly, TokenRole::PrAuthor] {
        let err = decide_pr_approval(
            &pending,
            "untrusted-reviewer",
            role,
            "cand-sha-111",
            true,
            Some("looks ok"),
            NOW_MS + 1_000,
        )
        .err()
        .unwrap_or_else(|| unreachable!());
        assert_eq!(err.code, "fleet_pr_approval_forbidden");
    }

    // Stale candidate_id (e.g. contributor pushed new commit `cand-sha-222`) rejected.
    let toctou_err = decide_pr_approval(
        &pending,
        "brittonr",
        TokenRole::RepoWriter,
        "cand-sha-222",
        true,
        Some("reviewed earlier push"),
        NOW_MS + 1_000,
    )
    .err()
    .unwrap_or_else(|| unreachable!());
    assert_eq!(toctou_err.code, "fleet_pr_approval_candidate_mismatch");

    // Valid approval by RepoWriter with exact candidate_id succeeds.
    let approved = decide_pr_approval(
        &pending,
        "brittonr",
        TokenRole::RepoWriter,
        "cand-sha-111",
        true,
        Some("safe pure core change"),
        NOW_MS + 2_000,
    )
    .unwrap_or_else(|err| unreachable!("{err:?}"));
    assert_eq!(approved.status, PrApprovalStatus::Approved);
    assert_eq!(approved.decided_by.as_deref(), Some("brittonr"));
    assert_eq!(approved.decided_ms, Some(NOW_MS + 2_000));
    assert_eq!(approved.reason.as_deref(), Some("safe pure core change"));

    // Already-decided record cannot be decided again.
    let redecide_err = decide_pr_approval(
        &approved,
        "admin-user",
        TokenRole::Admin,
        "cand-sha-111",
        false,
        Some("changed mind"),
        NOW_MS + 3_000,
    )
    .err()
    .unwrap_or_else(|| unreachable!());
    assert_eq!(redecide_err.code, "fleet_pr_approval_already_decided");

    // Valid rejection by Admin succeeds on a fresh pending record.
    let rejected = decide_pr_approval(
        &pending,
        "admin-user",
        TokenRole::Admin,
        "cand-sha-111",
        false,
        None,
        NOW_MS + 4_000,
    )
    .unwrap_or_else(|err| unreachable!("{err:?}"));
    assert_eq!(rejected.status, PrApprovalStatus::Rejected);
    assert_eq!(rejected.reason, None);
}
