#[allow(
    non_trait_imports,
    reason = "bounded response collections; owner: bounded-http"
)]
use alloc::vec::Vec;
#[allow(non_trait_imports, reason = "observed peer value; owner: bounded-http")]
use core::net::SocketAddr;

#[allow(
    non_trait_imports,
    reason = "response digest helper; owner: bounded-http"
)]
use crate::framing::body_identity;
#[allow(
    non_trait_imports,
    reason = "closed response domain types; owner: bounded-http"
)]
use crate::{BodyIdentity, PublicHeader, ResourceLimits, TimeoutClass, TlsVersion};

// r[impl onix.bounded_http.response_observation]
const STATUS_MINIMUM: u16 = 100;
const STATUS_MAXIMUM: u16 = 599;

/// Supported response content encodings.
#[doc = "`bounded_http_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentEncoding {
    /// No content encoding.
    Identity,
    /// Gzip content encoding.
    Gzip,
    /// An unsupported content encoding.
    Unsupported,
}

/// Response-body completion state.
#[doc = "`bounded_http_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyCompletion {
    /// The selected response body completed.
    Complete,
    /// Reading stopped at the encoded-byte limit.
    TruncatedWire,
    /// Decoding stopped at the decoded-byte or ratio limit.
    TruncatedDecoded,
}

/// Bounded TLS facts from the selected adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TlsObservation {
    /// Negotiated protocol version.
    pub version: TlsVersion,
    /// Whether certificate verification used the canonical request host.
    pub server_name_verified: bool,
}

/// Explicit response-normalization inputs.
#[derive(Debug, Clone)]
pub struct ResponseInput {
    /// HTTP response status.
    pub status: u16,
    /// Selected bounded public response headers.
    pub selected_headers: Vec<PublicHeader>,
    /// Admitted decoded body bytes. The shell stops collection at selected limits.
    pub decoded_body: Vec<u8>,
    /// Count of encoded response-body bytes observed.
    pub wire_bytes: u64,
    /// Content encoding.
    pub encoding: ContentEncoding,
    /// Completion state from the bounded shell.
    pub completion: BodyCompletion,
    /// Actual connected peer.
    pub peer: SocketAddr,
    /// TLS observation.
    pub tls: TlsObservation,
    /// Timeout classification.
    pub timeout: TimeoutClass,
    /// Selected resource limits.
    pub limits: ResourceLimits,
}

/// A stable response-normalization error.
#[doc = "`bounded_http_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseError {
    /// The status code is outside the HTTP status range.
    InvalidStatus,
    /// An unsupported content encoding was selected.
    UnsupportedEncoding,
    /// Response headers exceed the selected count or byte bound.
    HeaderLimit,
    /// Encoded response bytes contradict the selected completion state.
    WireLimit,
    /// Decoded response bytes contradict the selected completion state.
    DecodedLimit,
    /// The decoded-to-wire ratio exceeds its selected limit.
    DecompressionRatio,
    /// A complete response carries an expired or contradictory timing class.
    TimeoutConflict,
}

/// One loss-visible bounded response observation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseObservation {
    status: u16,
    selected_headers: Vec<PublicHeader>,
    body_identity: BodyIdentity,
    retained_prefix: Vec<u8>,
    completion: BodyCompletion,
    wire_bytes: u64,
    decoded_bytes: u64,
    encoding: ContentEncoding,
    peer: SocketAddr,
    tls: TlsObservation,
    timeout: TimeoutClass,
}

impl ResponseObservation {
    /// Returns the HTTP status.
    #[must_use]
    pub const fn status(&self) -> u16 {
        self.status
    }

    /// Returns the selected public headers.
    #[must_use]
    pub fn selected_headers(&self) -> &[PublicHeader] {
        self.selected_headers.as_slice()
    }

    /// Returns the body identity.
    #[must_use]
    pub const fn body_identity(&self) -> BodyIdentity {
        self.body_identity
    }

    /// Returns the bounded retained prefix.
    #[must_use]
    pub fn retained_prefix(&self) -> &[u8] {
        self.retained_prefix.as_slice()
    }

    /// Returns the body completion class.
    #[must_use]
    pub const fn completion(&self) -> BodyCompletion {
        self.completion
    }

    /// Returns the encoded byte count.
    #[must_use]
    pub const fn wire_bytes(&self) -> u64 {
        self.wire_bytes
    }

    /// Returns the decoded byte count.
    #[must_use]
    pub const fn decoded_bytes(&self) -> u64 {
        self.decoded_bytes
    }

    /// Returns the content encoding.
    #[must_use]
    pub const fn encoding(&self) -> ContentEncoding {
        self.encoding
    }

    /// Returns the actual connected peer.
    #[must_use]
    #[allow(
        resource_return_from_core,
        reason = "SocketAddr is an observed domain value, not a live socket; owner: bounded-http"
    )]
    pub const fn peer(&self) -> SocketAddr {
        self.peer
    }

    /// Returns the TLS observation.
    #[must_use]
    pub const fn tls(&self) -> TlsObservation {
        self.tls
    }

    /// Returns the timeout classification.
    #[must_use]
    pub const fn timeout(&self) -> TimeoutClass {
        self.timeout
    }
}

/// Normalizes one bounded response without hiding truncation or timeout facts.
///
/// # Errors
///
/// Returns [`ResponseError`] for malformed, unsupported, excessive, or contradictory facts.
pub fn normalize_response(input: ResponseInput) -> Result<ResponseObservation, ResponseError> {
    if !(STATUS_MINIMUM..=STATUS_MAXIMUM).contains(&input.status) {
        return Err(ResponseError::InvalidStatus);
    }
    if input.encoding == ContentEncoding::Unsupported {
        return Err(ResponseError::UnsupportedEncoding);
    }
    validate_headers(input.selected_headers.as_slice(), input.limits)?;
    let decoded_bytes =
        u64::try_from(input.decoded_body.len()).map_err(|_error| ResponseError::DecodedLimit)?;
    validate_body_counts(&BodyCounts {
        wire_bytes: input.wire_bytes,
        decoded_bytes,
        completion: input.completion,
        encoding: input.encoding,
        limits: input.limits,
    })?;
    if input.completion == BodyCompletion::Complete && input.timeout != TimeoutClass::WithinLimit {
        return Err(ResponseError::TimeoutConflict);
    }
    let prefix_bound = input.limits.retained_prefix_bytes.min(decoded_bytes);
    let prefix_length_bytes =
        usize::try_from(prefix_bound).map_err(|_error| ResponseError::DecodedLimit)?;
    let retained_prefix = input
        .decoded_body
        .get(..prefix_length_bytes)
        .ok_or(ResponseError::DecodedLimit)?
        .to_vec();
    debug_assert!(decoded_bytes <= input.limits.decoded_response_bytes);
    Ok(ResponseObservation {
        status: input.status,
        selected_headers: input.selected_headers,
        body_identity: body_identity(input.decoded_body.as_slice()),
        retained_prefix,
        completion: input.completion,
        wire_bytes: input.wire_bytes,
        decoded_bytes,
        encoding: input.encoding,
        peer: input.peer,
        tls: input.tls,
        timeout: input.timeout,
    })
}

fn validate_headers(headers: &[PublicHeader], limits: ResourceLimits) -> Result<(), ResponseError> {
    let count = u64::try_from(headers.len()).map_err(|_error| ResponseError::HeaderLimit)?;
    if count > u64::from(limits.header_count) {
        return Err(ResponseError::HeaderLimit);
    }
    let mut bytes = 0_u64;
    for header in headers {
        let name_bytes = u64::try_from(header.name().as_str().len())
            .map_err(|_error| ResponseError::HeaderLimit)?;
        let value_bytes =
            u64::try_from(header.value().len()).map_err(|_error| ResponseError::HeaderLimit)?;
        bytes = bytes
            .checked_add(name_bytes)
            .and_then(|value| value.checked_add(value_bytes))
            .ok_or(ResponseError::HeaderLimit)?;
    }
    if bytes > limits.header_bytes {
        return Err(ResponseError::HeaderLimit);
    }
    debug_assert!(count <= u64::from(limits.header_count));
    Ok(())
}

struct BodyCounts {
    wire_bytes: u64,
    decoded_bytes: u64,
    completion: BodyCompletion,
    encoding: ContentEncoding,
    limits: ResourceLimits,
}

fn validate_body_counts(input: &BodyCounts) -> Result<(), ResponseError> {
    if input.wire_bytes > input.limits.wire_response_bytes
        && input.completion != BodyCompletion::TruncatedWire
    {
        return Err(ResponseError::WireLimit);
    }
    if input.decoded_bytes > input.limits.decoded_response_bytes {
        return Err(ResponseError::DecodedLimit);
    }
    if input.encoding == ContentEncoding::Gzip && input.wire_bytes > 0 {
        let maximum_decoded = input
            .wire_bytes
            .checked_mul(u64::from(input.limits.decompression_ratio))
            .ok_or(ResponseError::DecompressionRatio)?;
        if input.decoded_bytes > maximum_decoded
            && input.completion != BodyCompletion::TruncatedDecoded
        {
            return Err(ResponseError::DecompressionRatio);
        }
    }
    debug_assert!(input.decoded_bytes <= input.limits.decoded_response_bytes);
    Ok(())
}
