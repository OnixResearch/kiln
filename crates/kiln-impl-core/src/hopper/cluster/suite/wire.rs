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
