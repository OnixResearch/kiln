#![no_std]
#![forbid(unsafe_code)]
#![allow(
    unknown_lints,
    reason = "Octet Dylint names load only during the pinned cargo-octet gate; owner: bounded-http"
)]
#![allow(
    clippy::useless_attribute,
    reason = "Octet allow attributes become active only under the pinned Dylint driver; owner: bounded-http"
)]
//! Pure bounded HTTP policy, admission, identity, and observation mechanics.
//!
//! The crate accepts explicit values only. It performs no DNS, socket, TLS,
//! clock, timer, credential, streaming, or decompression effects.

// r[impl onix.bounded_http.functional_core]
extern crate alloc;

mod admission;
mod constraints;
mod evidence;
mod framing;
mod hop;
mod message;
mod planning;
mod result;
mod scalar;
mod target;
mod time;

pub use admission::{
    AddressClass, DestinationError, ResolverCandidate, admit_candidates, admit_connected_peer,
    admit_url, classify_address,
};
pub use constraints::{
    AddressAdmission, AddressPolicy, DeadlineProfile, DestinationProfile, HostPattern,
    ProfileError, RedirectProfile, ResourceLimits, RetryProfile, TlsProfile, TlsVersion,
};
pub use evidence::{ReceiptFacts, ReceiptOutcome, TransportReceipt, project_receipt};
pub use framing::{BodyIdentity, ReceiptIdentity, RequestIdentity};
pub use hop::{
    CredentialForwarding, RedirectDecision, RedirectError, RedirectInput, plan_redirect,
};
pub use message::{
    CanonicalRequest, HeaderError, HttpMethod, PublicHeader, RequestDraft, RequestError,
    RequestProfiles, SecretHeaderSlot,
};
pub use planning::{AttemptFailure, RetryDecision, RetryInput, TransmissionProgress, plan_retry};
pub use result::{
    BodyCompletion, ContentEncoding, ResponseError, ResponseInput, ResponseObservation,
    TlsObservation, normalize_response,
};
pub use scalar::{
    CredentialSlotId, HeaderName, IdempotencyIdentity, OperationId, ProfileId, ValueError,
};
pub use target::{CanonicalUrl, UrlError};
pub use time::{DeadlineStage, StageTiming, TimeoutClass, classify_stage_timing, stage_limit};
