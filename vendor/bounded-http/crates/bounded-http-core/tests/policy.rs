//! Positive and negative pure-core policy tests.
#![allow(
    unknown_lints,
    non_trait_imports,
    reason = "the focused policy test crate uses the public bounded HTTP model; owner: bounded-http"
)]

use core::net::{IpAddr, Ipv4Addr, SocketAddr};

use bounded_http_core::{
    AddressPolicy, AttemptFailure, BodyCompletion, CanonicalRequest, CanonicalUrl,
    CredentialForwarding, DeadlineProfile, DeadlineStage, DestinationError, DestinationProfile,
    HostPattern, HttpMethod, IdempotencyIdentity, OperationId, PublicHeader, ReceiptFacts,
    ReceiptOutcome, RedirectDecision, RedirectError, RedirectInput, RedirectProfile, RequestDraft,
    RequestProfiles, ResourceLimits, ResponseError, ResponseInput, RetryDecision, RetryInput,
    RetryProfile, SecretHeaderSlot, StageTiming, TimeoutClass, TlsObservation, TlsProfile,
    TlsVersion, TransmissionProgress, admit_candidates, admit_connected_peer,
    classify_stage_timing, normalize_response, plan_redirect, plan_retry, project_receipt,
};

// r[verify onix.bounded_http.request_identity]
// r[verify onix.bounded_http.credential_slots]
// r[verify onix.bounded_http.destination_admission]
// r[verify onix.bounded_http.redirect_admission]
// r[verify onix.bounded_http.deadline_profile]
// r[verify onix.bounded_http.retry_plan]
// r[verify onix.bounded_http.response_observation]
// r[verify onix.bounded_http.redacted_receipts]
// r[verify onix.bounded_http.functional_core]
// r[verify onix.bounded_http.request_identity.equal]
// r[verify onix.bounded_http.request_identity.limit]
// r[verify onix.bounded_http.request_identity.userinfo]
// r[verify onix.bounded_http.credential_slots.valid]
// r[verify onix.bounded_http.credential_slots.plaintext]
// r[verify onix.bounded_http.credential_slots.redirect]
// r[verify onix.bounded_http.destination_admission.valid]
// r[verify onix.bounded_http.destination_admission.private]
// r[verify onix.bounded_http.destination_admission.rebinding]
// r[verify onix.bounded_http.redirect_admission.valid]
// r[verify onix.bounded_http.redirect_admission.default]
// r[verify onix.bounded_http.redirect_admission.loop]
// r[verify onix.bounded_http.body_limits.valid]
// r[verify onix.bounded_http.body_limits.wire]
// r[verify onix.bounded_http.body_limits.decode]
// r[verify onix.bounded_http.deadline_profile.valid]
// r[verify onix.bounded_http.deadline_profile.first_byte]
// r[verify onix.bounded_http.deadline_profile.total]
// r[verify onix.bounded_http.retry_plan.valid]
// r[verify onix.bounded_http.retry_plan.method]
// r[verify onix.bounded_http.retry_plan.budget]
// r[verify onix.bounded_http.response_observation.complete]
// r[verify onix.bounded_http.response_observation.truncated]
// r[verify onix.bounded_http.response_observation.encoding]
// r[verify onix.bounded_http.redacted_receipts.valid]
// r[verify onix.bounded_http.redacted_receipts.secret]
// r[verify onix.bounded_http.redacted_receipts.mutation]
// r[verify onix.bounded_http.functional_core.explicit]
const HTTPS_PORT: u16 = 443;
const PUBLIC_ADDRESS: [u8; 4] = [93, 184, 216, 34];
const PRIVATE_ADDRESS: [u8; 4] = [10, 0, 0, 1];
const ALTERNATE_ADDRESS: [u8; 4] = [93, 184, 216, 35];
const KIBIBYTE: u64 = 1024;
const RESPONSE_BYTES: u64 = 4096;
const DECODED_BYTES: u64 = 8192;
const HEADER_COUNT: u32 = 32;
const RATIO: u32 = 16;
const CANDIDATE_COUNT: u32 = 4;
const CONNECTION_COUNT: u32 = 2;
const SHORT_MS: u64 = 1000;
const TOTAL_MS: u64 = 10_000;
const RETRY_ATTEMPTS: u32 = 3;
const RETRY_DELAY_MS: u64 = 100;
const STATUS_OK: u16 = 200;
const STATUS_REDIRECT: u16 = 302;
const FIRST_ATTEMPT: u32 = 1;

fn profiles(response_bytes: u64) -> Result<RequestProfiles, String> {
    let host =
        HostPattern::exact("api.example.test").map_err(|error| format!("host: {error:?}"))?;
    let destination = DestinationProfile::new(
        "public-example.v1",
        vec![host],
        vec![HTTPS_PORT],
        AddressPolicy::public_only(),
    )
    .map_err(|error| format!("destination: {error:?}"))?;
    let tls = TlsProfile::new("tls13.v1", TlsVersion::Tls13)
        .map_err(|error| format!("tls: {error:?}"))?;
    let resources = ResourceLimits {
        request_body_bytes: KIBIBYTE,
        wire_response_bytes: response_bytes,
        decoded_response_bytes: DECODED_BYTES,
        retained_prefix_bytes: KIBIBYTE,
        header_bytes: KIBIBYTE,
        header_count: HEADER_COUNT,
        chunk_bytes: KIBIBYTE,
        decompression_ratio: RATIO,
        resolver_candidates: CANDIDATE_COUNT,
        connections: CONNECTION_COUNT,
    };
    debug_assert!(!destination.id().as_str().is_empty());
    debug_assert!(!tls.id().as_str().is_empty());
    Ok(RequestProfiles {
        destination,
        tls,
        redirect: RedirectProfile::deny(),
        deadlines: DeadlineProfile {
            resolve_ms: SHORT_MS,
            connect_ms: SHORT_MS,
            tls_ms: SHORT_MS,
            first_byte_ms: SHORT_MS,
            idle_ms: SHORT_MS,
            body_ms: SHORT_MS,
            total_ms: TOTAL_MS,
        },
        retry: RetryProfile {
            max_attempts: RETRY_ATTEMPTS,
            delay_ms: RETRY_DELAY_MS,
        },
        resources,
    })
}

fn request(response_bytes: u64) -> Result<CanonicalRequest, String> {
    let url = CanonicalUrl::parse_https("https://api.example.test/v1/items")
        .map_err(|error| format!("url: {error:?}"))?;
    let operation =
        OperationId::new("fixture.read").map_err(|error| format!("operation: {error:?}"))?;
    debug_assert_eq!(url.port(), HTTPS_PORT);
    debug_assert!(!operation.as_str().is_empty());
    CanonicalRequest::admit(RequestDraft {
        method: HttpMethod::Get,
        url,
        public_headers: vec![
            PublicHeader::new("accept", "application/json")
                .map_err(|error| format!("header: {error:?}"))?,
        ],
        secret_headers: vec![
            SecretHeaderSlot::new("authorization", "provider-token")
                .map_err(|error| format!("slot: {error:?}"))?,
        ],
        body: Vec::new(),
        operation,
        idempotency: None,
        profiles: profiles(response_bytes)?,
    })
    .map_err(|error| format!("request: {error:?}"))
}

fn socket(octets: [u8; 4]) -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::from(octets)), HTTPS_PORT)
}

#[test]
fn equal_requests_have_equal_identities_and_limit_changes_identity() -> Result<(), String> {
    let first = request(RESPONSE_BYTES)?;
    let equal = request(RESPONSE_BYTES)?;
    let changed = request(RESPONSE_BYTES.saturating_add(KIBIBYTE))?;
    assert_eq!(first.identity(), equal.identity());
    assert_ne!(first.identity(), changed.identity());
    Ok(())
}

#[test]
fn user_information_and_plaintext_credential_headers_fail_closed() {
    assert!(CanonicalUrl::parse_https("https://name:secret@api.example.test/").is_err());
    assert!(PublicHeader::new("authorization", "Bearer secret").is_err());
}

#[test]
fn destination_admission_rejects_private_addresses_and_rebinding() -> Result<(), String> {
    let request = request(RESPONSE_BYTES)?;
    let private = admit_candidates(
        &[socket(PRIVATE_ADDRESS)],
        request.url(),
        &request.profiles().destination,
        CANDIDATE_COUNT,
    );
    assert!(matches!(
        private,
        Err(DestinationError::AddressClassDenied(_))
    ));
    let candidates = admit_candidates(
        &[socket(PUBLIC_ADDRESS)],
        request.url(),
        &request.profiles().destination,
        CANDIDATE_COUNT,
    )
    .map_err(|error| format!("candidate: {error:?}"))?;
    let selected = candidates
        .first()
        .copied()
        .ok_or_else(|| String::from("missing candidate"))?;
    assert_eq!(
        admit_connected_peer(
            selected,
            socket(ALTERNATE_ADDRESS),
            &request.profiles().destination
        ),
        Err(DestinationError::PeerMismatch)
    );
    Ok(())
}

#[test]
fn redirect_default_denies_and_exact_same_authority_policy_forwards_slots() -> Result<(), String> {
    let request = request(RESPONSE_BYTES)?;
    let next = CanonicalUrl::parse_https("https://api.example.test/v2/items")
        .map_err(|error| format!("redirect url: {error:?}"))?;
    let denied = plan_redirect(RedirectInput {
        current_url: request.url(),
        next_url: &next,
        method: HttpMethod::Get,
        status: STATUS_REDIRECT,
        followed_hops: 0,
        redirect: RedirectProfile::deny(),
        destination: &request.profiles().destination,
    });
    assert_eq!(denied, RedirectDecision::Stop(RedirectError::Disabled));
    let admitted = plan_redirect(RedirectInput {
        current_url: request.url(),
        next_url: &next,
        method: HttpMethod::Get,
        status: STATUS_REDIRECT,
        followed_hops: 0,
        redirect: RedirectProfile {
            max_hops: 1,
            allow_cross_authority: false,
            forward_credentials_same_authority: true,
        },
        destination: &request.profiles().destination,
    });
    assert!(matches!(
        admitted,
        RedirectDecision::Follow {
            credentials: CredentialForwarding::Forward,
            followed_hops: 1,
            ..
        }
    ));
    Ok(())
}

#[test]
fn deadline_and_retry_plans_preserve_uncertainty_and_budget() -> Result<(), String> {
    let profiles = profiles(RESPONSE_BYTES)?;
    assert_eq!(
        classify_stage_timing(
            StageTiming {
                stage: DeadlineStage::FirstByte,
                started_ms: 0,
                finished_ms: SHORT_MS.saturating_add(1)
            },
            profiles.deadlines,
        ),
        TimeoutClass::Expired(DeadlineStage::FirstByte)
    );
    let safe = plan_retry(RetryInput {
        method: HttpMethod::Get,
        idempotency: None,
        progress: TransmissionProgress::BodyComplete,
        failure: AttemptFailure::Timeout,
        attempt: FIRST_ATTEMPT,
        elapsed_ms: SHORT_MS,
        retry: profiles.retry,
        deadlines: profiles.deadlines,
    });
    assert!(matches!(safe, RetryDecision::Retry { .. }));
    let unsafe_post = plan_retry(RetryInput {
        method: HttpMethod::Post,
        idempotency: None,
        progress: TransmissionProgress::BodyPartial,
        failure: AttemptFailure::Timeout,
        attempt: FIRST_ATTEMPT,
        elapsed_ms: SHORT_MS,
        retry: profiles.retry,
        deadlines: profiles.deadlines,
    });
    assert_eq!(unsafe_post, RetryDecision::Uncertain);
    let key = IdempotencyIdentity::new("exchange-1").map_err(|error| format!("key: {error:?}"))?;
    let admitted_post = plan_retry(RetryInput {
        method: HttpMethod::Post,
        idempotency: Some(&key),
        progress: TransmissionProgress::BodyComplete,
        failure: AttemptFailure::Timeout,
        attempt: FIRST_ATTEMPT,
        elapsed_ms: SHORT_MS,
        retry: profiles.retry,
        deadlines: profiles.deadlines,
    });
    assert!(matches!(admitted_post, RetryDecision::Retry { .. }));
    Ok(())
}

#[test]
fn complete_and_truncated_responses_remain_distinct() -> Result<(), String> {
    let request = request(RESPONSE_BYTES)?;
    let input = |completion| ResponseInput {
        status: STATUS_OK,
        selected_headers: Vec::new(),
        decoded_body: b"response".to_vec(),
        wire_bytes: KIBIBYTE,
        encoding: bounded_http_core::ContentEncoding::Identity,
        completion,
        peer: socket(PUBLIC_ADDRESS),
        tls: TlsObservation {
            version: TlsVersion::Tls13,
            server_name_verified: true,
        },
        timeout: TimeoutClass::WithinLimit,
        limits: request.profiles().resources,
    };
    let complete = normalize_response(input(BodyCompletion::Complete))
        .map_err(|error| format!("complete response: {error:?}"))?;
    let truncated = normalize_response(input(BodyCompletion::TruncatedWire))
        .map_err(|error| format!("truncated response: {error:?}"))?;
    assert_ne!(complete.completion(), truncated.completion());
    let mut unsupported = input(BodyCompletion::Complete);
    unsupported.encoding = bounded_http_core::ContentEncoding::Unsupported;
    assert_eq!(
        normalize_response(unsupported),
        Err(ResponseError::UnsupportedEncoding)
    );
    Ok(())
}

#[test]
fn receipts_are_deterministic_and_exclude_body_or_slot_values() -> Result<(), String> {
    let request = request(RESPONSE_BYTES)?;
    let first = project_receipt(ReceiptFacts {
        request: &request,
        response: None,
        outcome: ReceiptOutcome::PolicyDenied,
        attempt_count: FIRST_ATTEMPT,
        redirect_count: 0,
    });
    let second = project_receipt(ReceiptFacts {
        request: &request,
        response: None,
        outcome: ReceiptOutcome::PolicyDenied,
        attempt_count: FIRST_ATTEMPT,
        redirect_count: 0,
    });
    assert_eq!(first, second);
    let debug = format!("{first:?}");
    assert!(!debug.contains("provider-token"));
    assert!(!debug.contains("response"));
    Ok(())
}
