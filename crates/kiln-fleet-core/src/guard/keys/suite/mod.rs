mod parta;
mod partb;
mod partc;
mod partd;

pub(super) const NOW_MS: u64 = 1_700_001_000_000;
pub(super) const VALID_TOKEN_A: &str = "kiln_secret_token_alpha_0123456789";
pub(super) const VALID_TOKEN_B: &str = "kiln_secret_token_bravo_9876543210";

pub(super) fn mint_spec(
    role: super::TokenRole,
    allowed_repos: alloc::vec::Vec<alloc::string::String>,
    ttl_secs: Option<u64>,
) -> super::ApiTokenMintSpec {
    super::ApiTokenMintSpec {
        label: alloc::string::String::from("ci-runner-key"),
        owner: alloc::string::String::from("britton-desktop"),
        role,
        allowed_repos,
        ttl_secs,
    }
}

pub(super) fn active_revocation_snapshot(
    revoked_entries: &[&str],
) -> Result<revocation_view_core::RevocationSnapshot, crate::admission::AdmissionRejection> {
    crate::admission::admit_revocation_snapshot(&crate::admission::RevocationSnapshotInput {
        source_id: "kiln-token-authority",
        generation: 4,
        observed_at_secs: 1_700_000_500,
        effective_from_secs: 1_700_000_000,
        expires_at_secs: 1_700_005_000,
        completeness: revocation_view_core::CompletenessObservation::Complete,
        authenticity: revocation_view_core::AuthenticityObservation::Verified,
        revoked_actors: revoked_entries,
        max_entries: 64,
        current_rv: 1,
    })
}
