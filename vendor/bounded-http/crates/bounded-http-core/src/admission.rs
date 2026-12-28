#[allow(
    non_trait_imports,
    reason = "bounded admission collections; owner: bounded-http"
)]
use alloc::vec::Vec;
#[allow(
    non_trait_imports,
    reason = "bounded network value types; owner: bounded-http"
)]
use core::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

#[allow(
    non_trait_imports,
    reason = "closed destination domain types; owner: bounded-http"
)]
use crate::{AddressAdmission, AddressPolicy, CanonicalUrl, DestinationProfile};

// r[impl onix.bounded_http.destination_admission]

const SHARED_IPV4_FIRST_OCTET: u8 = 100;
const SHARED_IPV4_SECOND_MINIMUM: u8 = 64;
const SHARED_IPV4_SECOND_MAXIMUM: u8 = 127;
const BENCHMARK_IPV4_FIRST_OCTET: u8 = 198;
const BENCHMARK_IPV4_SECOND_MINIMUM: u8 = 18;
const BENCHMARK_IPV4_SECOND_MAXIMUM: u8 = 19;
const LOOPBACK_IPV4_PREFIX: u8 = 127;
const DOCUMENTATION_IPV6_FIRST_SEGMENT: u16 = 0x2001;
const DOCUMENTATION_IPV6_SECOND_SEGMENT: u16 = 0x0db8;

/// A stable address classification for destination admission.
#[doc = "`bounded_http_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressClass {
    /// A routable address not covered by a denied special class.
    Global,
    /// A loopback address.
    Loopback,
    /// A private IPv4 or unique-local IPv6 address.
    Private,
    /// A link-local address.
    LinkLocal,
    /// A multicast address.
    Multicast,
    /// An unspecified address.
    Unspecified,
    /// A documentation-only address.
    Documentation,
    /// A shared or benchmarking address.
    Reserved,
}

/// One admitted resolver candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolverCandidate {
    socket: SocketAddr,
    class: AddressClass,
}

impl ResolverCandidate {
    /// Returns the candidate socket address.
    #[must_use]
    #[allow(
        resource_return_from_core,
        reason = "SocketAddr is an observed domain value, not a live socket; owner: bounded-http"
    )]
    pub const fn socket(&self) -> SocketAddr {
        self.socket
    }

    /// Returns the admitted address class.
    #[must_use]
    pub const fn class(&self) -> AddressClass {
        self.class
    }
}

/// A stable destination-admission error.
#[doc = "`bounded_http_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DestinationError {
    /// The host is not admitted.
    HostDenied,
    /// The port is not admitted.
    PortDenied,
    /// The resolver returned no candidates.
    NoCandidates,
    /// The resolver returned more candidates than allowed.
    CandidateLimit,
    /// A candidate port differs from the URL port.
    PortMismatch,
    /// An address class is denied.
    AddressClassDenied(AddressClass),
    /// The actual connected peer differs from the selected candidate.
    PeerMismatch,
}

/// Admits the URL host and port under one destination profile.
///
/// # Errors
///
/// Returns [`DestinationError`] when the host or port is denied.
pub fn admit_url(url: &CanonicalUrl, profile: &DestinationProfile) -> Result<(), DestinationError> {
    if !profile
        .host_patterns()
        .iter()
        .any(|pattern| pattern.admits(url.host()))
    {
        return Err(DestinationError::HostDenied);
    }
    if !profile.allowed_ports().contains(&url.port()) {
        return Err(DestinationError::PortDenied);
    }
    Ok(())
}

/// Admits, classifies, and de-duplicates bounded resolver candidates.
///
/// # Errors
///
/// Returns [`DestinationError`] for missing, excessive, mismatched, or denied candidates.
pub fn admit_candidates(
    candidates: &[SocketAddr],
    url: &CanonicalUrl,
    profile: &DestinationProfile,
    maximum_candidates: u32,
) -> Result<Vec<ResolverCandidate>, DestinationError> {
    if candidates.is_empty() {
        return Err(DestinationError::NoCandidates);
    }
    let candidate_count =
        u64::try_from(candidates.len()).map_err(|_error| DestinationError::CandidateLimit)?;
    if candidate_count > u64::from(maximum_candidates) {
        return Err(DestinationError::CandidateLimit);
    }
    let mut admitted = Vec::with_capacity(candidates.len());
    for socket in candidates {
        if socket.port() != url.port() {
            return Err(DestinationError::PortMismatch);
        }
        let class = classify_address(socket.ip());
        admit_class(class, profile.address_policy())?;
        if !admitted
            .iter()
            .any(|candidate: &ResolverCandidate| candidate.socket == *socket)
        {
            debug_assert!(admitted.len() < candidates.len());
            admitted.push(ResolverCandidate {
                socket: *socket,
                class,
            });
        }
    }
    if admitted.is_empty() {
        return Err(DestinationError::NoCandidates);
    }
    debug_assert!(u64::try_from(admitted.len()).is_ok_and(|count| count <= candidate_count));
    Ok(admitted)
}

/// Re-admits the actual peer and rejects DNS rebinding or adapter substitution.
///
/// # Errors
///
/// Returns [`DestinationError`] when the peer differs or its address class is denied.
pub fn admit_connected_peer(
    selected: ResolverCandidate,
    actual: SocketAddr,
    profile: &DestinationProfile,
) -> Result<AddressClass, DestinationError> {
    if selected.socket != actual {
        return Err(DestinationError::PeerMismatch);
    }
    let class = classify_address(actual.ip());
    admit_class(class, profile.address_policy())?;
    Ok(class)
}

/// Classifies one IP address without network effects.
#[must_use]
pub fn classify_address(address: IpAddr) -> AddressClass {
    match address {
        IpAddr::V4(ipv4) => classify_ipv4(ipv4),
        IpAddr::V6(ipv6) => classify_ipv6(ipv6),
    }
}

#[allow(
    missing_const_fn,
    reason = "runtime debug assertions expose address-class invariants; owner: bounded-http"
)]
fn classify_ipv4(address: Ipv4Addr) -> AddressClass {
    let is_unspecified = address.is_unspecified();
    let is_loopback = address.is_loopback();
    debug_assert_eq!(is_unspecified, address.to_bits() == 0);
    debug_assert_eq!(is_loopback, address.octets()[0] == LOOPBACK_IPV4_PREFIX);
    if is_unspecified {
        return AddressClass::Unspecified;
    }
    if is_loopback {
        return AddressClass::Loopback;
    }
    if address.is_private() {
        return AddressClass::Private;
    }
    if address.is_link_local() {
        return AddressClass::LinkLocal;
    }
    if address.is_multicast() {
        return AddressClass::Multicast;
    }
    if address.is_documentation() {
        return AddressClass::Documentation;
    }
    if is_reserved_ipv4(address) {
        return AddressClass::Reserved;
    }
    AddressClass::Global
}

#[allow(
    missing_const_fn,
    reason = "runtime debug assertions expose address-class invariants; owner: bounded-http"
)]
fn classify_ipv6(address: Ipv6Addr) -> AddressClass {
    let is_unspecified = address.is_unspecified();
    let is_loopback = address.is_loopback();
    debug_assert_eq!(is_unspecified, address.to_bits() == 0);
    debug_assert_eq!(is_loopback, address.to_bits() == 1);
    if is_unspecified {
        return AddressClass::Unspecified;
    }
    if is_loopback {
        return AddressClass::Loopback;
    }
    if address.is_unique_local() {
        return AddressClass::Private;
    }
    if address.is_unicast_link_local() {
        return AddressClass::LinkLocal;
    }
    if address.is_multicast() {
        return AddressClass::Multicast;
    }
    if is_documentation_ipv6(address) {
        return AddressClass::Documentation;
    }
    AddressClass::Global
}

const fn is_reserved_ipv4(address: Ipv4Addr) -> bool {
    let octets = address.octets();
    let is_shared = octets[0] == SHARED_IPV4_FIRST_OCTET
        && octets[1] >= SHARED_IPV4_SECOND_MINIMUM
        && octets[1] <= SHARED_IPV4_SECOND_MAXIMUM;
    let is_benchmark = octets[0] == BENCHMARK_IPV4_FIRST_OCTET
        && octets[1] >= BENCHMARK_IPV4_SECOND_MINIMUM
        && octets[1] <= BENCHMARK_IPV4_SECOND_MAXIMUM;
    is_shared || is_benchmark || address.is_broadcast()
}

const fn is_documentation_ipv6(address: Ipv6Addr) -> bool {
    let segments = address.segments();
    segments[0] == DOCUMENTATION_IPV6_FIRST_SEGMENT
        && segments[1] == DOCUMENTATION_IPV6_SECOND_SEGMENT
}

#[allow(
    missing_const_fn,
    reason = "stable Rust does not permit derived enum equality in const evaluation; owner: bounded-http"
)]
fn admit_class(class: AddressClass, policy: AddressPolicy) -> Result<(), DestinationError> {
    let is_allowed = match class {
        AddressClass::Global => true,
        AddressClass::Loopback => policy.loopback == AddressAdmission::Allow,
        AddressClass::Private => policy.private == AddressAdmission::Allow,
        AddressClass::LinkLocal => policy.link_local == AddressAdmission::Allow,
        AddressClass::Multicast => policy.multicast == AddressAdmission::Allow,
        AddressClass::Unspecified => policy.unspecified == AddressAdmission::Allow,
        AddressClass::Documentation | AddressClass::Reserved => false,
    };
    if is_allowed {
        Ok(())
    } else {
        Err(DestinationError::AddressClassDenied(class))
    }
}
