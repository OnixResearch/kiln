//! Subject round-trip, body redaction, fleet signature, and date parsing tests.

use alloc::string::ToString;

pub(super) fn scope() -> super::super::ClaimScope {
    super::super::ClaimScope {
        repository: "OnixResearch/kiln".to_string(),
        scope: "crates/kiln-core".to_string(),
    }
}

#[test]
// r[verify kiln.implementation.swarm.claims.scenario.subject]
fn claim_and_release_subjects_round_trip() {
    let claim = super::super::claim_subject("OnixResearch/kiln", "crates/kiln-core")
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(claim, "CLAIM OnixResearch/kiln crates/kiln-core");
    assert_eq!(
        super::super::parse_subject(&claim),
        super::super::ClaimArticle::Claim(scope())
    );
    let release = super::super::release_subject("OnixResearch/kiln", "crates/kiln-core")
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        super::super::parse_subject(&release),
        super::super::ClaimArticle::Release(scope())
    );
    assert_eq!(
        super::super::parse_subject("claim OnixResearch/kiln scope"),
        super::super::ClaimArticle::Other
    );
    assert_eq!(
        super::super::parse_subject("CLAIM"),
        super::super::ClaimArticle::Other
    );
    assert_eq!(
        super::super::parse_subject("CLAIM repo"),
        super::super::ClaimArticle::Other
    );
    assert_eq!(
        super::super::parse_subject("RENEW repo scope"),
        super::super::ClaimArticle::Other
    );
    assert_eq!(
        super::super::parse_subject("CLAIM  repo\t"),
        super::super::ClaimArticle::Other
    );
}

#[test]
// r[verify kiln.implementation.swarm.claims.scenario.redaction]
fn bodies_are_bounded_and_redacted() {
    let target = scope();
    let facts = super::super::ClaimBodyFacts {
        scope: &target,
        work: "kiln.implementation.work",
        attempt: "attempt-a",
        base_revision: "3a6047ef22ea",
        lease_minutes: 60,
        host: "aspen1",
    };
    let body = super::super::format_claim_body(&facts).unwrap_or_else(|_| unreachable!());
    assert!(body.contains("— kiln on aspen1, attempt attempt-a"));
    assert!(super::super::admit_body(&body).is_ok());
    assert!(super::super::admit_body("token SECRETSPEC_GITHUB").is_err());
    assert!(super::super::admit_body("path /run/secrets/github").is_err());
    assert!(super::super::admit_body("Authorization: Bearer abc").is_err());
    assert!(super::super::admit_body(&"a".repeat(super::super::MAX_BODY_BYTES + 1)).is_err());
    assert!(super::super::admit_body("run 0123456789abcdef0123456789abcdef").is_err());
    assert!(super::super::admit_body("ok short token").is_ok());
    assert!(
        super::super::format_release_body(&target, "attempt-a", "verified", "aspen1")
            .unwrap_or_else(|_| unreachable!())
            .contains("Releasing OnixResearch/kiln crates/kiln-core")
    );
    let mut invalid = facts;
    invalid.lease_minutes = 0;
    assert!(super::super::format_claim_body(&invalid).is_err());
}

#[test]
// r[verify kiln.fleet.mirror]
fn fleet_bodies_carry_the_signature_and_pass_redaction() {
    let signature = super::super::FleetSignature {
        coordinator: "britton-desktop",
        tool: "claude",
        host: "aspen3",
        session: "0b8d3f5e-6c1a-4c2e-9d7f-2f6e1b0a9c11",
    };
    let facts = super::super::FleetClaimBodyFacts {
        target: "onixresearch/kiln",
        path: "crates/kiln-core",
        purpose: "fleet core slice",
        fence: 7,
        lease_minutes: 240,
        signature,
    };
    let body = super::super::format_fleet_claim_body(&facts).unwrap_or_else(|_| unreachable!());
    assert!(body.contains("Claiming onixresearch/kiln crates/kiln-core"));
    assert!(body.contains("— kiln on britton-desktop for claude on aspen3, session 0b8d3f5e-6c1"));
    assert!(super::super::admit_body(&body).is_ok());
    let release = super::super::format_fleet_release_body(&super::super::FleetReleaseBodyFacts {
        target: "onixresearch/kiln",
        path: "crates/kiln-core",
        reason: "lease expired",
        fence: 7,
        signature,
    })
    .unwrap_or_else(|_| unreachable!());
    assert!(release.contains("Releasing onixresearch/kiln crates/kiln-core"));
    assert!(super::super::admit_body(&release).is_ok());

    let mut zero_lease = facts;
    zero_lease.lease_minutes = 0;
    assert!(super::super::format_fleet_claim_body(&zero_lease).is_err());
    let mut secret = facts;
    secret.purpose = "use ghp_ token";
    assert!(super::super::format_fleet_claim_body(&secret).is_err());
    let mut multiline = facts;
    multiline.purpose = "first\nsecond";
    assert!(super::super::format_fleet_claim_body(&multiline).is_err());
    let mut bad_signature = facts;
    bad_signature.signature.host = "aspen 3";
    assert!(super::super::format_fleet_claim_body(&bad_signature).is_err());
}

#[test]
// r[verify kiln.fleet.mirror]
fn fleet_and_attempt_bodies_allow_long_repo_slugs_and_paths() {
    let signature = super::super::FleetSignature {
        coordinator: "britton-desktop",
        tool: "antigravity",
        host: "aspen3",
        session: "30cf97c7-d416-4bd3-a690-d562f5a8ca4e",
    };
    let cases = [
        (
            "onixresearch/differential-execution-harness",
            "crates/kiln-impl-core/src/hopper/cluster/codec.rs",
        ),
        (
            "onixresearch/bounded-observability",
            "crates/kiln-impl-core/src/hopper/cluster",
        ),
        (
            "brittonr/hello-world-rust-wasm-cloudflare-workers",
            "AGENTS.md",
        ),
        (
            "britton-mac-pro",
            "/nix/store/9qds9g8a27z80x3inz7nfn03nkb020dh-qemu-utils",
        ),
    ];
    for (target, path) in cases {
        let claim = super::super::format_fleet_claim_body(&super::super::FleetClaimBodyFacts {
            target,
            path,
            purpose: "rising tide rollout",
            fence: 42,
            lease_minutes: 60,
            signature,
        })
        .unwrap_or_else(|error| unreachable!("{target} {path}: {error}"));
        assert!(claim.contains(&alloc::format!(
            "Claiming {target} {path} through the Kiln fleet."
        )));
        assert!(
            super::super::admit_body(&claim).is_ok(),
            "admit_body must accept formatted fleet claim for {target} {path}"
        );

        let release =
            super::super::format_fleet_release_body(&super::super::FleetReleaseBodyFacts {
                target,
                path,
                reason: "rollout complete",
                fence: 42,
                signature,
            })
            .unwrap_or_else(|error| unreachable!("{target} {path}: {error}"));
        assert!(release.contains(&alloc::format!(
            "Releasing {target} {path} through the Kiln fleet: rollout complete"
        )));
        assert!(
            super::super::admit_body(&release).is_ok(),
            "admit_body must accept formatted fleet release for {target} {path}"
        );

        let scope = super::super::ClaimScope {
            repository: target.to_string(),
            scope: path.to_string(),
        };
        let attempt_claim = super::super::format_claim_body(&super::super::ClaimBodyFacts {
            scope: &scope,
            work: "kiln.implementation.work",
            attempt: "attempt-a",
            base_revision: "3a6047ef22ea",
            lease_minutes: 60,
            host: "aspen1",
        })
        .unwrap_or_else(|error| unreachable!("{target} {path}: {error}"));
        assert!(super::super::admit_body(&attempt_claim).is_ok());

        let attempt_release =
            super::super::format_release_body(&scope, "attempt-a", "verified", "aspen1")
                .unwrap_or_else(|error| unreachable!("{target} {path}: {error}"));
        assert!(super::super::admit_body(&attempt_release).is_ok());
    }
}

#[test]
// r[verify kiln.fleet.mirror]
fn fleet_bodies_still_reject_tokens_secrets_whitespace_and_bounds() {
    let signature = super::super::FleetSignature {
        coordinator: "britton-desktop",
        tool: "antigravity",
        host: "aspen3",
        session: "30cf97c7-d416-4bd3-a690-d562f5a8ca4e",
    };
    let base_claim = super::super::FleetClaimBodyFacts {
        target: "onixresearch/differential-execution-harness",
        path: "crates/kiln-impl-core/src/hopper/cluster/codec.rs",
        purpose: "rising tide rollout",
        fence: 42,
        lease_minutes: 60,
        signature,
    };
    let base_release = super::super::FleetReleaseBodyFacts {
        target: "onixresearch/differential-execution-harness",
        path: "crates/kiln-impl-core/src/hopper/cluster/codec.rs",
        reason: "rollout complete",
        fence: 42,
        signature,
    };

    // Real token-shaped values in purpose and reason must still be rejected.
    let token_36 = "0123456789abcdef0123456789abcdef0123";
    let mut token_purpose = base_claim;
    token_purpose.purpose = "token 0123456789abcdef0123456789abcdef0123";
    assert!(super::super::format_fleet_claim_body(&token_purpose).is_err());

    let mut token_reason = base_release;
    token_reason.reason = "done 0123456789abcdef0123456789abcdef0123";
    assert!(super::super::format_fleet_release_body(&token_reason).is_err());

    // Raw opaque tokens and base64-shaped values in target or path are rejected.
    let mut token_target = base_claim;
    token_target.target = token_36;
    assert!(super::super::format_fleet_claim_body(&token_target).is_err());

    let mut token_path = base_claim;
    token_path.path = token_36;
    assert!(super::super::format_fleet_claim_body(&token_path).is_err());

    let mut b64_path = base_claim;
    b64_path.path = "AbCdEf0123456789/qrstuvwxyz01234567=";
    assert!(super::super::format_fleet_claim_body(&b64_path).is_err());

    // Every secret marker is strictly rejected in target, path, purpose, and reason.
    for marker in [
        "ghp_secret123",
        "github_pat_secret123",
        "Bearer secret123",
        "SECRETSPEC_GITHUB",
        "/run/secrets/github",
        "rad_secret123",
    ] {
        let mut in_target = base_claim;
        in_target.target = marker;
        assert!(
            super::super::format_fleet_claim_body(&in_target).is_err(),
            "target must reject {marker}"
        );

        let mut in_path = base_claim;
        in_path.path = marker;
        assert!(
            super::super::format_fleet_claim_body(&in_path).is_err(),
            "path must reject {marker}"
        );

        let mut in_purpose = base_claim;
        in_purpose.purpose = marker;
        assert!(
            super::super::format_fleet_claim_body(&in_purpose).is_err(),
            "purpose must reject {marker}"
        );

        let mut in_release_target = base_release;
        in_release_target.target = marker;
        assert!(
            super::super::format_fleet_release_body(&in_release_target).is_err(),
            "release target must reject {marker}"
        );

        let mut in_release_path = base_release;
        in_release_path.path = marker;
        assert!(
            super::super::format_fleet_release_body(&in_release_path).is_err(),
            "release path must reject {marker}"
        );

        let mut in_reason = base_release;
        in_reason.reason = marker;
        assert!(
            super::super::format_fleet_release_body(&in_reason).is_err(),
            "reason must reject {marker}"
        );
    }

    // Whitespace, control characters, and oversized bounds in target/path/body are rejected.
    let mut spaced_target = base_claim;
    spaced_target.target = "onixresearch/kiln extra";
    assert!(super::super::format_fleet_claim_body(&spaced_target).is_err());

    let mut spaced_path = base_claim;
    spaced_path.path = "crates/kiln core";
    assert!(super::super::format_fleet_claim_body(&spaced_path).is_err());

    let mut control_target = base_claim;
    control_target.target = "onixresearch/kiln\n";
    assert!(super::super::format_fleet_claim_body(&control_target).is_err());

    let oversized_target =
        alloc::format!("owner/{}", "a".repeat(super::super::MAX_REPOSITORY_BYTES));
    let mut long_target = base_claim;
    long_target.target = &oversized_target;
    assert!(super::super::format_fleet_claim_body(&long_target).is_err());

    let oversized_path = alloc::format!("crates/{}", "a".repeat(super::super::MAX_SCOPE_BYTES));
    let mut long_path = base_claim;
    long_path.path = &oversized_path;
    assert!(super::super::format_fleet_claim_body(&long_path).is_err());

    let oversized_purpose = "word ".repeat(super::super::MAX_BODY_BYTES / 4);
    let mut long_body = base_claim;
    long_body.purpose = &oversized_purpose;
    assert!(super::super::format_fleet_claim_body(&long_body).is_err());
}

#[test]
// r[verify kiln.fleet.mirror]
fn fleet_bodies_accept_alphabetic_type_pairs_and_reject_real_tokens() {
    let signature = super::super::FleetSignature {
        coordinator: "britton-desktop",
        tool: "antigravity",
        host: "britton-desktop",
        session: "20f92de7-0602-4826-9adf-6644eadd59c6",
    };
    let base_claim = super::super::FleetClaimBodyFacts {
        target: "onixresearch/kiln",
        path: "crates/kiln-impl-core",
        purpose: "TrackedGuestMemory/HostDirtyBitmap",
        fence: 4260,
        lease_minutes: 30,
        signature,
    };
    let base_release = super::super::FleetReleaseBodyFacts {
        target: "onixresearch/kiln",
        path: "crates/kiln-impl-core",
        reason: "landed TrackedGuestMemory/HostDirtyBitmap",
        fence: 4260,
        signature,
    };

    for benign_note in [
        "TrackedGuestMemory/HostDirtyBitmap",
        "Landed `TrackedGuestMemory/HostDirtyBitmap` dirty-page tracking.",
        "FooBarBaz/QuxQuuxCorge",
        "FooBarBazAlphaBeta/QuxQuuxCorgeGammaDelta",
        "DeterministicSnapshotCaptureEngine",
        "implement_dirty_bitmap_page_tracking",
        "tracked-guest-memory-dirty-bitmap",
        "disk-image-builder-snapshot-runner",
        "scope=TrackedGuestMemory/HostDirtyBitmap",
    ] {
        assert!(
            super::super::admit_body(benign_note).is_ok(),
            "admit_body must accept benign identifier/note: {benign_note}"
        );

        let mut claim = base_claim;
        claim.purpose = benign_note;
        let rendered_claim = super::super::format_fleet_claim_body(&claim)
            .unwrap_or_else(|error| unreachable!("benign claim purpose {benign_note}: {error}"));
        assert!(super::super::admit_body(&rendered_claim).is_ok());

        let mut release = base_release;
        release.reason = benign_note;
        let rendered_release = super::super::format_fleet_release_body(&release)
            .unwrap_or_else(|error| unreachable!("benign release reason {benign_note}: {error}"));
        assert!(super::super::admit_body(&rendered_release).is_ok());
    }

    for secret_note in [
        "jwt eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U",
        "wrapped (eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U).",
        "token=eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U",
        "b64 AbCdEf0123456789/qrstuvwxyz01234567=",
        "b64pad QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVo=",
        "b64plus QUJDREVGR0hJSktMTU5PUFFSU1RVVld+WVox",
        "b64slash x9K2mP7qR4vL8nJ3/cF6hB1tY5zA0eG9",
        "b64key MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCg",
        "ghp_1234567890abcdef1234567890abcdef1234",
        "openai sk-proj-AbCdEf0123456789xyz987654321",
        "anthropic sk-ant-api03-abcdef1234567890",
        "stripe sk_live_51AbCdEfGhIjKlMnOpQrSt",
        "aws AKIAIOSFODNN7EXAMPLE",
        "AWS_ACCESS_KEY_ID=AKIAIOSFODNN7EXAMPLE",
        "Authorization: Bearer supersecretvalue",
        "hex 0123456789abcdef0123456789abcdef",
        "uuid 30cf97c7-d416-4bd3-a690-d562f5a8ca4e",
        "alnum k9Xm2pQ8vR4wL7nJ3cF6hB1tY5zA0eG9",
        "TrackedGuestMemory/HostDirtyBitmap sk-proj-AbCdEf0123456789xyz",
    ] {
        assert!(
            super::super::admit_body(secret_note).is_err(),
            "admit_body must reject secret-shaped note: {secret_note}"
        );

        let mut claim = base_claim;
        claim.purpose = secret_note;
        assert!(
            super::super::format_fleet_claim_body(&claim).is_err(),
            "claim purpose must reject secret-shaped note: {secret_note}"
        );

        let mut release = base_release;
        release.reason = secret_note;
        assert!(
            super::super::format_fleet_release_body(&release).is_err(),
            "release reason must reject secret-shaped note: {secret_note}"
        );
    }

    // Structured secrets smuggled into target or path segments must also fail closed.
    let mut secret_target = base_claim;
    secret_target.target = "owner/AKIAIOSFODNN7EXAMPLE";
    assert!(super::super::format_fleet_claim_body(&secret_target).is_err());

    let mut secret_path = base_claim;
    secret_path.path = "crates/sk-proj-AbCdEf0123456789";
    assert!(super::super::format_fleet_claim_body(&secret_path).is_err());
}

#[test]
// r[verify kiln.implementation.swarm.transport.scenario.date]
fn rfc2822_dates_parse() {
    assert_eq!(
        super::super::parse_rfc2822_ms("Wed, 18 Nov 2026 23:01:00 +0000"),
        Some(1_795_042_860_000)
    );
    assert_eq!(
        super::super::parse_rfc2822_ms("18 Nov 2026 18:01:00 -0500"),
        Some(1_795_042_860_000)
    );
    assert_eq!(
        super::super::parse_rfc2822_ms("18 Nov 2026 23:01:00 GMT"),
        Some(1_795_042_860_000)
    );
    assert_eq!(
        super::super::parse_rfc2822_ms("18 Nov 2026 23:01:00 +0000").map(|_| ()),
        Some(())
    );
    assert!(super::super::parse_rfc2822_ms("31 Feb 2026 00:00:00 +0000").is_none());
    assert!(super::super::parse_rfc2822_ms("18 Foo 2026 00:00:00 +0000").is_none());
    assert!(super::super::parse_rfc2822_ms("18 Nov 2026 24:00:00 +0000").is_none());
    assert!(super::super::parse_rfc2822_ms("nonsense").is_none());
}
