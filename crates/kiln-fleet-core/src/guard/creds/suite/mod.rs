mod parta;
mod partb;
mod partc;

pub(super) fn sample_policy() -> super::WorkloadIdentityPolicy {
    super::WorkloadIdentityPolicy {
        issuer_url: alloc::string::String::from("https://kiln.onix.example"),
        allowed_audiences: alloc::vec![
            alloc::string::String::from("https://vault.onix.example"),
            alloc::string::String::from("did:web:executor.onix.example"),
        ],
        default_ttl_secs: super::DEFAULT_WORKLOAD_TOKEN_TTL_SECS,
        max_ttl_secs: super::MAX_WORKLOAD_TOKEN_TTL_SECS,
        allow_pr_issuance: false,
    }
}

pub(super) fn sample_oidc_request() -> super::WorkloadTokenRequest {
    super::WorkloadTokenRequest {
        audience: alloc::string::String::from("https://vault.onix.example"),
        format: super::WorkloadTokenFormat::OidcJwt,
        repository: alloc::string::String::from("OnixResearch/kiln"),
        revision: alloc::string::String::from("0123456789abcdef0123456789abcdef01234567"),
        branch: alloc::string::String::from("main"),
        candidate_id: alloc::string::String::from("cand-9f8e7d6c5b4a"),
        attempt_id: Some(alloc::string::String::from("attempt-42")),
        fence: Some(1436),
        is_pull_request: false,
        actor: alloc::string::String::from("aspen3-worker"),
        requested_ttl_secs: None,
        requested_capabilities: alloc::vec::Vec::new(),
    }
}

pub(super) fn sample_ucan_request() -> super::WorkloadTokenRequest {
    let mut req = sample_oidc_request();
    req.audience = alloc::string::String::from("did:web:executor.onix.example");
    req.format = super::WorkloadTokenFormat::Ucan;
    req.requested_ttl_secs = Some(120);
    req.requested_capabilities = alloc::vec![
        super::UcanCapability {
            with: alloc::string::String::from("kiln:repo:OnixResearch/kiln"),
            can: alloc::string::String::from("nix/build"),
        },
        super::UcanCapability {
            with: alloc::string::String::from("kiln:cache:onix-prod"),
            can: alloc::string::String::from("nar/read"),
        },
    ];
    req
}

fn decode_b64url_sextet(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'-' => Some(62),
        b'_' => Some(63),
        _ => None,
    }
}

pub(super) fn base64url_decode_for_test(input: &str) -> Option<alloc::vec::Vec<u8>> {
    let bytes = input.as_bytes();
    if bytes.len() % 4 == 1 {
        return None;
    }
    let mut out = alloc::vec::Vec::with_capacity(bytes.len().div_ceil(4).saturating_mul(3));
    for chunk in bytes.chunks(4) {
        let s0 = decode_b64url_sextet(*chunk.first()?)?;
        let s1 = decode_b64url_sextet(*chunk.get(1)?)?;
        out.push((s0 << 2) | (s1 >> 4));
        if let Some(&b2) = chunk.get(2) {
            let s2 = decode_b64url_sextet(b2)?;
            out.push((s1 << 4) | (s2 >> 2));
            if let Some(&b3) = chunk.get(3) {
                let s3 = decode_b64url_sextet(b3)?;
                out.push((s2 << 6) | s3);
            }
        }
    }
    Some(out)
}

pub(super) fn active_revocation_snapshot(
    revoked: &[&str],
) -> crate::types::CoreResult<revocation_view_core::RevocationSnapshot> {
    crate::admission::admit_revocation_snapshot(&crate::admission::RevocationSnapshotInput {
        source_id: "kiln-workload-revocations",
        generation: 7,
        observed_at_secs: 1_700_000_050,
        effective_from_secs: 1_700_000_000,
        expires_at_secs: 1_700_003_600,
        completeness: revocation_view_core::CompletenessObservation::Complete,
        authenticity: revocation_view_core::AuthenticityObservation::Verified,
        revoked_actors: revoked,
        max_entries: 64,
        current_rv: 1,
    })
    .map_err(|err| crate::support::refusal(&err.code, "snapshot", &err.message))
}
