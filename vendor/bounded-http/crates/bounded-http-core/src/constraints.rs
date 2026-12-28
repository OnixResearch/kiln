#[allow(
    non_trait_imports,
    reason = "bounded policy text values; owner: bounded-http"
)]
use alloc::string::String;
#[allow(
    non_trait_imports,
    reason = "bounded policy collections; owner: bounded-http"
)]
use alloc::vec::Vec;

#[allow(
    non_trait_imports,
    reason = "closed policy identity types; owner: bounded-http"
)]
use crate::{ProfileId, ValueError};

// r[impl onix.bounded_http.body_limits]
// r[impl onix.bounded_http.deadline_profile]
const MAX_HOST_PATTERN_BYTES: usize = 253;
const MAX_HOST_PATTERNS: usize = 64;
const MAX_ALLOWED_PORTS: usize = 32;
const MAX_RESOURCE_BYTES: u64 = 1_073_741_824;
const MAX_HEADERS: u32 = 1024;
const MAX_RESOLVER_CANDIDATES: u32 = 64;
const MAX_CONNECTIONS: u32 = 32;
const MAX_DECOMPRESSION_RATIO: u32 = 1024;
const MAX_STAGE_MILLISECONDS: u64 = 3_600_000;
const MAX_REDIRECT_HOPS: u32 = 32;
const MAX_RETRY_ATTEMPTS: u32 = 16;

/// A profile-construction error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileError {
    /// A required limit is zero.
    ZeroLimit,
    /// A limit exceeds the component safety ceiling.
    LimitTooLarge,
    /// Related limits contradict each other.
    ContradictoryLimit,
    /// A list is empty or exceeds its count bound.
    InvalidCount,
    /// A host pattern is malformed.
    InvalidHostPattern,
    /// A contained identity is invalid.
    InvalidIdentity(ValueError),
}

/// One exact host or DNS suffix pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostPattern {
    /// Matches one exact lowercase host.
    Exact(String),
    /// Matches subdomains under one lowercase suffix.
    Suffix(String),
}

impl HostPattern {
    /// Constructs one exact host pattern.
    ///
    /// # Errors
    ///
    /// Returns [`ProfileError::InvalidHostPattern`] for malformed host text.
    pub fn exact(host: &str) -> Result<Self, ProfileError> {
        canonical_host_pattern(host).map(Self::Exact)
    }

    /// Constructs one suffix pattern.
    ///
    /// # Errors
    ///
    /// Returns [`ProfileError::InvalidHostPattern`] for malformed suffix text.
    pub fn suffix(suffix: &str) -> Result<Self, ProfileError> {
        canonical_host_pattern(suffix.trim_start_matches('.')).map(Self::Suffix)
    }

    /// Reports whether the pattern admits a canonical host.
    #[must_use]
    pub fn admits(&self, host: &str) -> bool {
        match self {
            Self::Exact(expected) => expected == host,
            Self::Suffix(suffix) => {
                host.len() > suffix.len()
                    && host.ends_with(suffix)
                    && host
                        .as_bytes()
                        .get(host.len().saturating_sub(suffix.len()).saturating_sub(1))
                        == Some(&b'.')
            }
        }
    }

    /// Returns the pattern kind and value.
    #[must_use]
    pub fn parts(&self) -> (&'static str, &str) {
        match self {
            Self::Exact(value) => ("exact", value.as_str()),
            Self::Suffix(value) => ("suffix", value.as_str()),
        }
    }
}

#[allow(
    missing_const_fn,
    reason = "host-pattern canonicalization allocates lowercase text; owner: bounded-http"
)]
fn canonical_host_pattern(host: &str) -> Result<String, ProfileError> {
    if host.is_empty() || host.len() > MAX_HOST_PATTERN_BYTES {
        return Err(ProfileError::InvalidHostPattern);
    }
    if host.starts_with('.') || host.ends_with('.') || host.contains("..") {
        return Err(ProfileError::InvalidHostPattern);
    }
    if !host
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-')
    {
        return Err(ProfileError::InvalidHostPattern);
    }
    Ok(host.to_ascii_lowercase())
}

/// One explicit address-class disposition.
#[doc = "`bounded_http_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressAdmission {
    /// Deny the address class.
    Deny,
    /// Admit the address class.
    Allow,
}

/// Address classes that a destination profile can admit or deny.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AddressPolicy {
    /// Loopback address disposition.
    pub loopback: AddressAdmission,
    /// Private IPv4 and unique-local IPv6 disposition.
    pub private: AddressAdmission,
    /// Link-local address disposition.
    pub link_local: AddressAdmission,
    /// Multicast address disposition.
    pub multicast: AddressAdmission,
    /// Unspecified address disposition.
    pub unspecified: AddressAdmission,
}

impl AddressPolicy {
    /// Returns the secure public-network policy.
    #[must_use]
    pub const fn public_only() -> Self {
        Self {
            loopback: AddressAdmission::Deny,
            private: AddressAdmission::Deny,
            link_local: AddressAdmission::Deny,
            multicast: AddressAdmission::Deny,
            unspecified: AddressAdmission::Deny,
        }
    }
}

/// URL and resolved-address admission policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DestinationProfile {
    id: ProfileId,
    host_patterns: Vec<HostPattern>,
    allowed_ports: Vec<u16>,
    address_policy: AddressPolicy,
}

impl DestinationProfile {
    /// Constructs one bounded destination profile.
    ///
    /// # Errors
    ///
    /// Returns [`ProfileError`] for invalid identities, counts, ports, or patterns.
    pub fn new(
        id: &str,
        host_patterns: Vec<HostPattern>,
        allowed_ports: Vec<u16>,
        address_policy: AddressPolicy,
    ) -> Result<Self, ProfileError> {
        if host_patterns.is_empty() || host_patterns.len() > MAX_HOST_PATTERNS {
            return Err(ProfileError::InvalidCount);
        }
        if allowed_ports.is_empty()
            || allowed_ports.len() > MAX_ALLOWED_PORTS
            || allowed_ports.contains(&0)
        {
            return Err(ProfileError::InvalidCount);
        }
        Ok(Self {
            id: ProfileId::new(id).map_err(ProfileError::InvalidIdentity)?,
            host_patterns,
            allowed_ports,
            address_policy,
        })
    }

    /// Returns the profile identity.
    #[must_use]
    pub const fn id(&self) -> &ProfileId {
        &self.id
    }

    /// Returns the host patterns.
    #[must_use]
    pub fn host_patterns(&self) -> &[HostPattern] {
        self.host_patterns.as_slice()
    }

    /// Returns the allowed HTTPS ports.
    #[must_use]
    pub fn allowed_ports(&self) -> &[u16] {
        self.allowed_ports.as_slice()
    }

    /// Returns the address-class policy.
    #[must_use]
    pub const fn address_policy(&self) -> AddressPolicy {
        self.address_policy
    }
}

/// Explicit request and response resource limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceLimits {
    /// Maximum request-body bytes.
    pub request_body_bytes: u64,
    /// Maximum encoded response-body bytes.
    pub wire_response_bytes: u64,
    /// Maximum decoded response-body bytes.
    pub decoded_response_bytes: u64,
    /// Maximum retained response-prefix bytes.
    pub retained_prefix_bytes: u64,
    /// Maximum total response-header bytes.
    pub header_bytes: u64,
    /// Maximum response-header count.
    pub header_count: u32,
    /// Maximum one-chunk bytes.
    pub chunk_bytes: u64,
    /// Maximum decoded-to-wire byte ratio.
    pub decompression_ratio: u32,
    /// Maximum resolver candidates.
    pub resolver_candidates: u32,
    /// Maximum connection attempts per request attempt.
    pub connections: u32,
}

impl ResourceLimits {
    /// Validates all resource limits.
    ///
    /// # Errors
    ///
    /// Returns [`ProfileError`] for zero, excessive, or contradictory limits.
    pub fn validate(self) -> Result<Self, ProfileError> {
        let byte_limits = [
            self.request_body_bytes,
            self.wire_response_bytes,
            self.decoded_response_bytes,
            self.retained_prefix_bytes,
            self.header_bytes,
            self.chunk_bytes,
        ];
        if byte_limits.contains(&0) {
            return Err(ProfileError::ZeroLimit);
        }
        if self.header_count == 0 {
            return Err(ProfileError::ZeroLimit);
        }
        if self.decompression_ratio == 0 {
            return Err(ProfileError::ZeroLimit);
        }
        if self.resolver_candidates == 0 {
            return Err(ProfileError::ZeroLimit);
        }
        if self.connections == 0 {
            return Err(ProfileError::ZeroLimit);
        }
        if byte_limits.iter().any(|limit| *limit > MAX_RESOURCE_BYTES) {
            return Err(ProfileError::LimitTooLarge);
        }
        if self.header_count > MAX_HEADERS {
            return Err(ProfileError::LimitTooLarge);
        }
        if self.decompression_ratio > MAX_DECOMPRESSION_RATIO {
            return Err(ProfileError::LimitTooLarge);
        }
        if self.resolver_candidates > MAX_RESOLVER_CANDIDATES {
            return Err(ProfileError::LimitTooLarge);
        }
        if self.connections > MAX_CONNECTIONS {
            return Err(ProfileError::LimitTooLarge);
        }
        if self.retained_prefix_bytes > self.decoded_response_bytes
            || self.chunk_bytes > self.wire_response_bytes
        {
            return Err(ProfileError::ContradictoryLimit);
        }
        Ok(self)
    }
}

/// Explicit stage and total deadlines in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeadlineProfile {
    /// Resolver deadline.
    pub resolve_ms: u64,
    /// Connection deadline.
    pub connect_ms: u64,
    /// TLS handshake deadline.
    pub tls_ms: u64,
    /// First response-byte deadline.
    pub first_byte_ms: u64,
    /// Idle read deadline.
    pub idle_ms: u64,
    /// Complete body deadline.
    pub body_ms: u64,
    /// Total request deadline across redirects and retries.
    pub total_ms: u64,
}

impl DeadlineProfile {
    /// Validates every deadline and the total bound.
    ///
    /// # Errors
    ///
    /// Returns [`ProfileError`] for zero, excessive, or contradictory deadlines.
    pub fn validate(self) -> Result<Self, ProfileError> {
        let stages = [
            self.resolve_ms,
            self.connect_ms,
            self.tls_ms,
            self.first_byte_ms,
            self.idle_ms,
            self.body_ms,
        ];
        if stages.contains(&0) || self.total_ms == 0 {
            return Err(ProfileError::ZeroLimit);
        }
        if stages.iter().any(|limit| *limit > MAX_STAGE_MILLISECONDS)
            || self.total_ms > MAX_STAGE_MILLISECONDS
        {
            return Err(ProfileError::LimitTooLarge);
        }
        if stages.iter().any(|limit| *limit > self.total_ms) {
            return Err(ProfileError::ContradictoryLimit);
        }
        Ok(self)
    }
}

/// Redirect admission policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RedirectProfile {
    /// Maximum followed redirect hops. Zero denies all redirects.
    pub max_hops: u32,
    /// Allows a redirect to a different host or port.
    pub allow_cross_authority: bool,
    /// Allows credential forwarding to the same authority.
    pub forward_credentials_same_authority: bool,
}

impl RedirectProfile {
    /// Returns the default no-redirect policy.
    #[must_use]
    pub const fn deny() -> Self {
        Self {
            max_hops: 0,
            allow_cross_authority: false,
            forward_credentials_same_authority: false,
        }
    }

    /// Validates a redirect policy.
    ///
    /// # Errors
    ///
    /// Returns [`ProfileError`] for an excessive or contradictory redirect policy.
    pub fn validate(self) -> Result<Self, ProfileError> {
        if self.max_hops > MAX_REDIRECT_HOPS {
            return Err(ProfileError::LimitTooLarge);
        }
        if self.max_hops == 0
            && (self.allow_cross_authority || self.forward_credentials_same_authority)
        {
            return Err(ProfileError::ContradictoryLimit);
        }
        Ok(self)
    }
}

/// Retry admission policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryProfile {
    /// Maximum total attempts, including the first attempt.
    pub max_attempts: u32,
    /// Fixed delay before each retry.
    pub delay_ms: u64,
}

impl RetryProfile {
    /// Validates a retry profile.
    ///
    /// # Errors
    ///
    /// Returns [`ProfileError`] for a zero or excessive retry bound.
    pub fn validate(self) -> Result<Self, ProfileError> {
        if self.max_attempts == 0 {
            return Err(ProfileError::ZeroLimit);
        }
        if self.max_attempts > MAX_RETRY_ATTEMPTS || self.delay_ms > MAX_STAGE_MILLISECONDS {
            return Err(ProfileError::LimitTooLarge);
        }
        Ok(self)
    }
}

/// Supported minimum TLS versions.
#[doc = "`bounded_http_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsVersion {
    /// TLS 1.2 or later.
    Tls12,
    /// TLS 1.3 only.
    Tls13,
}

/// TLS profile identity and minimum version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsProfile {
    id: ProfileId,
    minimum_version: TlsVersion,
}

impl TlsProfile {
    /// Constructs one TLS profile.
    ///
    /// # Errors
    ///
    /// Returns [`ProfileError`] when the profile identity is invalid.
    pub fn new(id: &str, minimum_version: TlsVersion) -> Result<Self, ProfileError> {
        Ok(Self {
            id: ProfileId::new(id).map_err(ProfileError::InvalidIdentity)?,
            minimum_version,
        })
    }

    /// Returns the profile identity.
    #[must_use]
    pub const fn id(&self) -> &ProfileId {
        &self.id
    }

    /// Returns the minimum version.
    #[must_use]
    pub const fn minimum_version(&self) -> TlsVersion {
        self.minimum_version
    }
}
