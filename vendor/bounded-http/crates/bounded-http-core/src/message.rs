#[allow(
    non_trait_imports,
    reason = "bounded request text values; owner: bounded-http"
)]
use alloc::string::{String, ToString};

// r[impl onix.bounded_http.request_identity]
// r[impl onix.bounded_http.credential_slots]
#[allow(
    non_trait_imports,
    reason = "bounded request collections; owner: bounded-http"
)]
use alloc::vec::Vec;

#[allow(
    non_trait_imports,
    reason = "request digest helpers; owner: bounded-http"
)]
use crate::framing::{IdentityHasher, body_identity};
#[allow(
    non_trait_imports,
    reason = "closed request domain types; owner: bounded-http"
)]
use crate::{
    BodyIdentity, CanonicalUrl, CredentialSlotId, DeadlineProfile, DestinationProfile, HeaderName,
    IdempotencyIdentity, OperationId, RedirectProfile, RequestIdentity, ResourceLimits,
    RetryProfile, TlsProfile, ValueError,
};

const MAX_HEADER_VALUE_BYTES: usize = 8192;
const MAX_REQUEST_HEADERS: usize = 256;

/// Supported canonical HTTP methods.
#[doc = "`bounded_http_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpMethod {
    /// GET.
    Get,
    /// HEAD.
    Head,
    /// POST.
    Post,
    /// PUT.
    Put,
    /// PATCH.
    Patch,
    /// DELETE.
    Delete,
    /// OPTIONS.
    Options,
}

impl HttpMethod {
    /// Returns the canonical wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Head => "HEAD",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
            Self::Options => "OPTIONS",
        }
    }

    /// Reports whether repeated execution is defined as idempotent by HTTP semantics.
    #[must_use]
    pub const fn is_idempotent(self) -> bool {
        matches!(
            self,
            Self::Get | Self::Head | Self::Put | Self::Delete | Self::Options
        )
    }
}

/// A public request-header construction error.
#[doc = "`bounded_http_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderError {
    /// The header name is invalid.
    InvalidName(ValueError),
    /// The header value is empty, malformed, or too large.
    InvalidValue,
    /// A sensitive header entered public metadata.
    SensitivePublicHeader,
}

/// One public canonical request header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicHeader {
    name: HeaderName,
    value: String,
}

impl PublicHeader {
    /// Constructs one public header.
    ///
    /// # Errors
    ///
    /// Returns [`HeaderError`] for malformed names, values, or sensitive metadata.
    #[allow(
        ambiguous_params,
        reason = "header name and value are distinct validated HTTP fields; owner: bounded-http"
    )]
    pub fn new(name: &str, value: &str) -> Result<Self, HeaderError> {
        let name = HeaderName::new(name).map_err(HeaderError::InvalidName)?;
        if name.is_sensitive() {
            return Err(HeaderError::SensitivePublicHeader);
        }
        if value.is_empty()
            || value.len() > MAX_HEADER_VALUE_BYTES
            || value.bytes().any(|byte| byte.is_ascii_control())
        {
            return Err(HeaderError::InvalidValue);
        }
        Ok(Self {
            name,
            value: value.to_string(),
        })
    }

    /// Returns the canonical name.
    #[must_use]
    pub const fn name(&self) -> &HeaderName {
        &self.name
    }

    /// Returns the public value.
    #[must_use]
    pub fn value(&self) -> &str {
        self.value.as_str()
    }
}

/// One opaque secret-header binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretHeaderSlot {
    name: HeaderName,
    slot: CredentialSlotId,
}

impl SecretHeaderSlot {
    /// Constructs one secret-header slot without resolving its value.
    ///
    /// # Errors
    ///
    /// Returns [`HeaderError`] for a malformed header name or slot identity.
    #[allow(
        ambiguous_params,
        reason = "header name and opaque slot are distinct validated fields; owner: bounded-http"
    )]
    pub fn new(name: &str, slot: &str) -> Result<Self, HeaderError> {
        let name = HeaderName::new(name).map_err(HeaderError::InvalidName)?;
        let slot = CredentialSlotId::new(slot).map_err(HeaderError::InvalidName)?;
        Ok(Self { name, slot })
    }

    /// Returns the canonical header name.
    #[must_use]
    pub const fn name(&self) -> &HeaderName {
        &self.name
    }

    /// Returns the opaque slot identity.
    #[must_use]
    pub const fn slot(&self) -> &CredentialSlotId {
        &self.slot
    }
}

/// Complete request profiles that participate in request identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestProfiles {
    /// Destination admission profile.
    pub destination: DestinationProfile,
    /// TLS profile.
    pub tls: TlsProfile,
    /// Redirect profile.
    pub redirect: RedirectProfile,
    /// Deadline profile.
    pub deadlines: DeadlineProfile,
    /// Retry profile.
    pub retry: RetryProfile,
    /// Resource limits.
    pub resources: ResourceLimits,
}

/// Draft values for one canonical request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestDraft {
    /// HTTP method.
    pub method: HttpMethod,
    /// Canonical URL.
    pub url: CanonicalUrl,
    /// Public headers.
    pub public_headers: Vec<PublicHeader>,
    /// Secret-header slot declarations.
    pub secret_headers: Vec<SecretHeaderSlot>,
    /// Request body bytes.
    pub body: Vec<u8>,
    /// Consumer operation identity.
    pub operation: OperationId,
    /// Optional caller-owned idempotency identity.
    pub idempotency: Option<IdempotencyIdentity>,
    /// Complete request profiles.
    pub profiles: RequestProfiles,
}

/// A request-admission error.
#[doc = "`bounded_http_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestError {
    /// A profile is invalid.
    InvalidProfile,
    /// The request body exceeds its selected bound.
    BodyTooLarge,
    /// The header count exceeds the component bound.
    HeaderCount,
    /// A header name occurs more than once in one class.
    DuplicateHeader,
    /// A header appears as both public metadata and a secret slot.
    HeaderClassConflict,
}

/// One admitted canonical request with a complete identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanonicalRequest {
    method: HttpMethod,
    url: CanonicalUrl,
    public_headers: Vec<PublicHeader>,
    secret_headers: Vec<SecretHeaderSlot>,
    body: Vec<u8>,
    body_identity: BodyIdentity,
    operation: OperationId,
    idempotency: Option<IdempotencyIdentity>,
    profiles: RequestProfiles,
    identity: RequestIdentity,
}

impl CanonicalRequest {
    /// Admits one request draft and derives its complete identity.
    ///
    /// # Errors
    ///
    /// Returns [`RequestError`] for invalid profiles, excessive bodies, or header conflicts.
    pub fn admit(draft: RequestDraft) -> Result<Self, RequestError> {
        let resources = draft
            .profiles
            .resources
            .validate()
            .map_err(|_error| RequestError::InvalidProfile)?;
        let deadlines = draft
            .profiles
            .deadlines
            .validate()
            .map_err(|_error| RequestError::InvalidProfile)?;
        let redirect = draft
            .profiles
            .redirect
            .validate()
            .map_err(|_error| RequestError::InvalidProfile)?;
        let retry = draft
            .profiles
            .retry
            .validate()
            .map_err(|_error| RequestError::InvalidProfile)?;
        let body_bytes =
            u64::try_from(draft.body.len()).map_err(|_error| RequestError::BodyTooLarge)?;
        if body_bytes > resources.request_body_bytes {
            return Err(RequestError::BodyTooLarge);
        }
        if draft
            .public_headers
            .len()
            .saturating_add(draft.secret_headers.len())
            > MAX_REQUEST_HEADERS
        {
            return Err(RequestError::HeaderCount);
        }
        validate_header_sets(
            draft.public_headers.as_slice(),
            draft.secret_headers.as_slice(),
        )?;
        let profiles = RequestProfiles {
            resources,
            deadlines,
            redirect,
            retry,
            destination: draft.profiles.destination,
            tls: draft.profiles.tls,
        };
        let body_identity = body_identity(draft.body.as_slice());
        let identity = derive_request_identity(&IdentityInput {
            method: draft.method,
            url: &draft.url,
            public_headers: draft.public_headers.as_slice(),
            secret_headers: draft.secret_headers.as_slice(),
            body: body_identity,
            operation: &draft.operation,
            idempotency: draft.idempotency.as_ref(),
            profiles: &profiles,
        });
        Ok(Self {
            method: draft.method,
            url: draft.url,
            public_headers: draft.public_headers,
            secret_headers: draft.secret_headers,
            body: draft.body,
            body_identity,
            operation: draft.operation,
            idempotency: draft.idempotency,
            profiles,
            identity,
        })
    }

    /// Returns the method.
    #[must_use]
    pub const fn method(&self) -> HttpMethod {
        self.method
    }

    /// Returns the canonical URL.
    #[must_use]
    pub const fn url(&self) -> &CanonicalUrl {
        &self.url
    }

    /// Returns public headers.
    #[must_use]
    pub fn public_headers(&self) -> &[PublicHeader] {
        self.public_headers.as_slice()
    }

    /// Returns secret-header slot declarations.
    #[must_use]
    pub fn secret_headers(&self) -> &[SecretHeaderSlot] {
        self.secret_headers.as_slice()
    }

    /// Returns request-body bytes.
    #[must_use]
    pub fn body(&self) -> &[u8] {
        self.body.as_slice()
    }

    /// Returns the request-body identity.
    #[must_use]
    pub const fn body_identity(&self) -> BodyIdentity {
        self.body_identity
    }

    /// Returns the operation identity.
    #[must_use]
    pub const fn operation(&self) -> &OperationId {
        &self.operation
    }

    /// Returns the optional idempotency identity.
    #[must_use]
    pub const fn idempotency(&self) -> Option<&IdempotencyIdentity> {
        self.idempotency.as_ref()
    }

    /// Returns all request profiles.
    #[must_use]
    pub const fn profiles(&self) -> &RequestProfiles {
        &self.profiles
    }

    /// Returns the complete request identity.
    #[must_use]
    pub const fn identity(&self) -> RequestIdentity {
        self.identity
    }

    /// Creates an admitted redirect request from a core redirect decision.
    ///
    /// # Errors
    ///
    /// Returns [`RequestError`] when the derived request violates an admission invariant.
    pub fn redirected(
        &self,
        method: HttpMethod,
        url: CanonicalUrl,
        forward_secret_headers: bool,
    ) -> Result<Self, RequestError> {
        let secret_headers = if forward_secret_headers {
            self.secret_headers.clone()
        } else {
            Vec::new()
        };
        let body = if matches!(method, HttpMethod::Get | HttpMethod::Head) && method != self.method
        {
            Vec::new()
        } else {
            self.body.clone()
        };
        debug_assert!(!url.host().is_empty());
        Self::admit(RequestDraft {
            method,
            url,
            public_headers: self.public_headers.clone(),
            secret_headers,
            body,
            operation: self.operation.clone(),
            idempotency: self.idempotency.clone(),
            profiles: self.profiles.clone(),
        })
    }
}

fn validate_header_sets(
    public: &[PublicHeader],
    secret: &[SecretHeaderSlot],
) -> Result<(), RequestError> {
    for (index, header) in public.iter().enumerate() {
        if public
            .iter()
            .skip(index.saturating_add(1))
            .any(|candidate| candidate.name == header.name)
        {
            return Err(RequestError::DuplicateHeader);
        }
        if secret.iter().any(|candidate| candidate.name == header.name) {
            return Err(RequestError::HeaderClassConflict);
        }
    }
    for (index, header) in secret.iter().enumerate() {
        if secret
            .iter()
            .skip(index.saturating_add(1))
            .any(|candidate| candidate.name == header.name)
        {
            return Err(RequestError::DuplicateHeader);
        }
    }
    debug_assert!(public.len().saturating_add(secret.len()) <= MAX_REQUEST_HEADERS);
    Ok(())
}

struct IdentityInput<'a> {
    method: HttpMethod,
    url: &'a CanonicalUrl,
    public_headers: &'a [PublicHeader],
    secret_headers: &'a [SecretHeaderSlot],
    body: BodyIdentity,
    operation: &'a OperationId,
    idempotency: Option<&'a IdempotencyIdentity>,
    profiles: &'a RequestProfiles,
}

fn derive_request_identity(input: &IdentityInput<'_>) -> RequestIdentity {
    let mut hasher = IdentityHasher::new(b"onix.bounded-http.request.v1");
    hasher.text(b"method", input.method.as_str());
    hasher.text(b"url", input.url.as_str());
    for header in input.public_headers {
        hasher.text(b"public-header-name", header.name.as_str());
        hasher.text(b"public-header-value", header.value.as_str());
    }
    for header in input.secret_headers {
        hasher.text(b"secret-header-name", header.name.as_str());
        hasher.text(b"credential-slot", header.slot.as_str());
    }
    hasher.bytes(b"body-identity", input.body.as_bytes());
    hasher.text(b"operation", input.operation.as_str());
    if let Some(identity) = input.idempotency {
        hasher.text(b"idempotency", identity.as_str());
    }
    hash_profiles(&mut hasher, input.profiles);
    debug_assert!(!input.operation.as_str().is_empty());
    RequestIdentity::from_bytes(hasher.finish())
}

#[allow(
    mutating_input_in_pure,
    reason = "local deterministic request hashing mutates only the supplied hasher; owner: bounded-http"
)]
fn hash_profiles(hasher: &mut IdentityHasher, profiles: &RequestProfiles) {
    hasher.text(b"destination-profile", profiles.destination.id().as_str());
    for pattern in profiles.destination.host_patterns() {
        let (kind, value) = pattern.parts();
        hasher.text(b"host-pattern-kind", kind);
        hasher.text(b"host-pattern-value", value);
    }
    for port in profiles.destination.allowed_ports() {
        hasher.number(b"allowed-port", u64::from(*port));
    }
    let address = profiles.destination.address_policy();
    hasher.text(b"loopback", address_admission_text(address.loopback));
    hasher.text(b"private", address_admission_text(address.private));
    hasher.text(b"link-local", address_admission_text(address.link_local));
    hasher.text(b"multicast", address_admission_text(address.multicast));
    hasher.text(b"unspecified", address_admission_text(address.unspecified));
    hasher.text(b"tls-profile", profiles.tls.id().as_str());
    hasher.text(
        b"tls-minimum",
        match profiles.tls.minimum_version() {
            crate::TlsVersion::Tls12 => "1.2",
            crate::TlsVersion::Tls13 => "1.3",
        },
    );
    hash_limits(hasher, profiles);
    debug_assert!(!profiles.destination.id().as_str().is_empty());
}

const fn address_admission_text(admission: crate::AddressAdmission) -> &'static str {
    match admission {
        crate::AddressAdmission::Deny => "deny",
        crate::AddressAdmission::Allow => "allow",
    }
}

#[allow(
    mutating_input_in_pure,
    reason = "local deterministic request hashing mutates only the supplied hasher; owner: bounded-http"
)]
fn hash_limits(hasher: &mut IdentityHasher, profiles: &RequestProfiles) {
    let redirect = profiles.redirect;
    hasher.number(b"redirect-hops", u64::from(redirect.max_hops));
    hasher.boolean(b"redirect-cross-authority", redirect.allow_cross_authority);
    hasher.boolean(
        b"redirect-forward-same-authority",
        redirect.forward_credentials_same_authority,
    );
    let deadlines = profiles.deadlines;
    for (tag, value) in [
        (b"resolve-ms".as_slice(), deadlines.resolve_ms),
        (b"connect-ms".as_slice(), deadlines.connect_ms),
        (b"tls-ms".as_slice(), deadlines.tls_ms),
        (b"first-byte-ms".as_slice(), deadlines.first_byte_ms),
        (b"idle-ms".as_slice(), deadlines.idle_ms),
        (b"body-ms".as_slice(), deadlines.body_ms),
        (b"total-ms".as_slice(), deadlines.total_ms),
    ] {
        hasher.number(tag, value);
    }
    hasher.number(b"retry-attempts", u64::from(profiles.retry.max_attempts));
    hasher.number(b"retry-delay-ms", profiles.retry.delay_ms);
    let resources = profiles.resources;
    for (tag, value) in [
        (
            b"request-body-bytes".as_slice(),
            resources.request_body_bytes,
        ),
        (
            b"wire-response-bytes".as_slice(),
            resources.wire_response_bytes,
        ),
        (
            b"decoded-response-bytes".as_slice(),
            resources.decoded_response_bytes,
        ),
        (
            b"retained-prefix-bytes".as_slice(),
            resources.retained_prefix_bytes,
        ),
        (b"header-bytes".as_slice(), resources.header_bytes),
        (b"chunk-bytes".as_slice(), resources.chunk_bytes),
    ] {
        hasher.number(tag, value);
    }
    hasher.number(b"header-count", u64::from(resources.header_count));
    hasher.number(
        b"decompression-ratio",
        u64::from(resources.decompression_ratio),
    );
    hasher.number(
        b"resolver-candidates",
        u64::from(resources.resolver_candidates),
    );
    hasher.number(b"connections", u64::from(resources.connections));
    debug_assert!(resources.connections > 0);
}
