#[allow(
    non_trait_imports,
    reason = "bounded receipt identity text; owner: bounded-http"
)]
use alloc::string::{String, ToString};
#[allow(non_trait_imports, reason = "observed peer value; owner: bounded-http")]
use core::net::SocketAddr;

#[allow(
    non_trait_imports,
    reason = "receipt digest helper; owner: bounded-http"
)]
use crate::framing::IdentityHasher;
#[allow(
    non_trait_imports,
    reason = "closed receipt domain types; owner: bounded-http"
)]
use crate::{
    BodyCompletion, CanonicalRequest, ReceiptIdentity, RequestIdentity, ResponseObservation,
    TimeoutClass,
};

// r[impl onix.bounded_http.redacted_receipts]
/// Stable transport receipt outcomes.
#[doc = "`bounded_http_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptOutcome {
    /// A complete response was observed.
    Complete,
    /// A bounded truncated response was observed.
    Truncated,
    /// Destination or redirect policy denied execution.
    PolicyDenied,
    /// A resource limit stopped execution.
    ResourceLimit,
    /// A stage timed out.
    Timeout,
    /// A transport or TLS mechanism failed.
    TransportFailure,
    /// Retry policy reported an uncertain remote effect.
    Uncertain,
}

impl ReceiptOutcome {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::Truncated => "truncated",
            Self::PolicyDenied => "policy-denied",
            Self::ResourceLimit => "resource-limit",
            Self::Timeout => "timeout",
            Self::TransportFailure => "transport-failure",
            Self::Uncertain => "uncertain",
        }
    }
}

/// Explicit metadata facts for receipt projection.
#[derive(Debug, Clone, Copy)]
pub struct ReceiptFacts<'a> {
    /// Admitted request.
    pub request: &'a CanonicalRequest,
    /// Optional response observation.
    pub response: Option<&'a ResponseObservation>,
    /// Stable outcome.
    pub outcome: ReceiptOutcome,
    /// Total attempts observed.
    pub attempt_count: u32,
    /// Redirect hops followed.
    pub redirect_count: u32,
}

/// A deterministic metadata-only transport receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransportReceipt {
    identity: ReceiptIdentity,
    request_identity: RequestIdentity,
    destination_profile: String,
    tls_profile: String,
    peer: Option<SocketAddr>,
    status: Option<u16>,
    wire_bytes: u64,
    decoded_bytes: u64,
    attempt_count: u32,
    redirect_count: u32,
    timeout: Option<TimeoutClass>,
    outcome: ReceiptOutcome,
}

impl TransportReceipt {
    /// Returns the receipt identity.
    #[must_use]
    pub const fn identity(&self) -> ReceiptIdentity {
        self.identity
    }

    /// Returns the request identity.
    #[must_use]
    pub const fn request_identity(&self) -> RequestIdentity {
        self.request_identity
    }

    /// Returns the destination profile identity.
    #[must_use]
    pub fn destination_profile(&self) -> &str {
        self.destination_profile.as_str()
    }

    /// Returns the TLS profile identity.
    #[must_use]
    pub fn tls_profile(&self) -> &str {
        self.tls_profile.as_str()
    }

    /// Returns the observed peer when present.
    #[must_use]
    #[allow(
        resource_return_from_core,
        reason = "SocketAddr is observed metadata, not a live socket; owner: bounded-http"
    )]
    pub const fn peer(&self) -> Option<SocketAddr> {
        self.peer
    }

    /// Returns the response status when present.
    #[must_use]
    pub const fn status(&self) -> Option<u16> {
        self.status
    }

    /// Returns the encoded response-byte count.
    #[must_use]
    pub const fn wire_bytes(&self) -> u64 {
        self.wire_bytes
    }

    /// Returns the decoded response-byte count.
    #[must_use]
    pub const fn decoded_bytes(&self) -> u64 {
        self.decoded_bytes
    }

    /// Returns the attempt count.
    #[must_use]
    pub const fn attempt_count(&self) -> u32 {
        self.attempt_count
    }

    /// Returns the redirect count.
    #[must_use]
    pub const fn redirect_count(&self) -> u32 {
        self.redirect_count
    }

    /// Returns the timeout class when present.
    #[must_use]
    pub const fn timeout(&self) -> Option<TimeoutClass> {
        self.timeout
    }

    /// Returns the stable outcome.
    #[must_use]
    pub const fn outcome(&self) -> ReceiptOutcome {
        self.outcome
    }
}

/// Projects one deterministic receipt without credential values or response bytes.
#[must_use]
pub fn project_receipt(facts: ReceiptFacts<'_>) -> TransportReceipt {
    debug_assert!(facts.attempt_count > 0);
    let response = facts.response;
    let peer = response.map(ResponseObservation::peer);
    let status = response.map(ResponseObservation::status);
    let wire_bytes = response.map_or(0, ResponseObservation::wire_bytes);
    let decoded_bytes = response.map_or(0, ResponseObservation::decoded_bytes);
    let timeout = response.map(ResponseObservation::timeout);
    let destination_profile = facts.request.profiles().destination.id().as_str().into();
    let tls_profile = facts.request.profiles().tls.id().as_str().into();
    let identity = receipt_identity(&ReceiptIdentityInput {
        request: facts.request.identity(),
        destination_profile: facts.request.profiles().destination.id().as_str(),
        tls_profile: facts.request.profiles().tls.id().as_str(),
        peer,
        status,
        wire_bytes,
        decoded_bytes,
        attempt_count: facts.attempt_count,
        redirect_count: facts.redirect_count,
        timeout,
        outcome: facts.outcome,
    });
    debug_assert!(response.is_none_or(|value| {
        facts.outcome != ReceiptOutcome::Complete || value.completion() == BodyCompletion::Complete
    }));
    TransportReceipt {
        identity,
        request_identity: facts.request.identity(),
        destination_profile,
        tls_profile,
        peer,
        status,
        wire_bytes,
        decoded_bytes,
        attempt_count: facts.attempt_count,
        redirect_count: facts.redirect_count,
        timeout,
        outcome: facts.outcome,
    }
}

struct ReceiptIdentityInput<'a> {
    request: RequestIdentity,
    destination_profile: &'a str,
    tls_profile: &'a str,
    peer: Option<SocketAddr>,
    status: Option<u16>,
    wire_bytes: u64,
    decoded_bytes: u64,
    attempt_count: u32,
    redirect_count: u32,
    timeout: Option<TimeoutClass>,
    outcome: ReceiptOutcome,
}

fn receipt_identity(input: &ReceiptIdentityInput<'_>) -> ReceiptIdentity {
    let mut hasher = IdentityHasher::new(b"onix.bounded-http.receipt.v1");
    hasher.bytes(b"request", input.request.as_bytes());
    hasher.text(b"destination-profile", input.destination_profile);
    hasher.text(b"tls-profile", input.tls_profile);
    if let Some(peer) = input.peer {
        hasher.text(b"peer", peer.to_string().as_str());
    }
    if let Some(status) = input.status {
        hasher.number(b"status", u64::from(status));
    }
    hasher.number(b"wire-bytes", input.wire_bytes);
    hasher.number(b"decoded-bytes", input.decoded_bytes);
    hasher.number(b"attempt-count", u64::from(input.attempt_count));
    hasher.number(b"redirect-count", u64::from(input.redirect_count));
    if let Some(timeout) = input.timeout {
        hasher.text(b"timeout", timeout_text(timeout));
    }
    hasher.text(b"outcome", input.outcome.as_str());
    debug_assert!(!input.destination_profile.is_empty());
    ReceiptIdentity::from_bytes(hasher.finish())
}

const fn timeout_text(timeout: TimeoutClass) -> &'static str {
    match timeout {
        TimeoutClass::WithinLimit => "within-limit",
        TimeoutClass::Expired(crate::DeadlineStage::Resolve) => "resolve",
        TimeoutClass::Expired(crate::DeadlineStage::Connect) => "connect",
        TimeoutClass::Expired(crate::DeadlineStage::Tls) => "tls",
        TimeoutClass::Expired(crate::DeadlineStage::FirstByte) => "first-byte",
        TimeoutClass::Expired(crate::DeadlineStage::Idle) => "idle",
        TimeoutClass::Expired(crate::DeadlineStage::Body) => "body",
        TimeoutClass::Expired(crate::DeadlineStage::Total) => "total",
        TimeoutClass::ContradictoryTime => "contradictory-time",
    }
}
