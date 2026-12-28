#[allow(
    non_trait_imports,
    reason = "closed redirect domain types; owner: bounded-http"
)]
use crate::{
    CanonicalUrl, DestinationError, DestinationProfile, HttpMethod, RedirectProfile, admit_url,
};

// r[impl onix.bounded_http.redirect_admission]
const STATUS_MOVED_PERMANENTLY: u16 = 301;
const STATUS_FOUND: u16 = 302;
const STATUS_SEE_OTHER: u16 = 303;
const STATUS_TEMPORARY_REDIRECT: u16 = 307;
const STATUS_PERMANENT_REDIRECT: u16 = 308;

/// Secret-header forwarding for one redirect hop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialForwarding {
    /// Forward the declared secret-header slots.
    Forward,
    /// Strip all declared secret-header slots.
    Strip,
}

/// Redirect denial or admission error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectError {
    /// The profile denies all redirects.
    Disabled,
    /// The next hop exceeds the positive hop bound.
    HopLimit,
    /// The response status is not a supported redirect status.
    UnsupportedStatus,
    /// A different authority is denied.
    CrossAuthority,
    /// The new destination is denied.
    Destination(DestinationError),
}

/// Explicit redirect admission inputs.
#[derive(Debug, Clone, Copy)]
pub struct RedirectInput<'a> {
    /// Current request URL.
    pub current_url: &'a CanonicalUrl,
    /// Parsed absolute redirect URL.
    pub next_url: &'a CanonicalUrl,
    /// Current method.
    pub method: HttpMethod,
    /// Redirect response status.
    pub status: u16,
    /// Number of hops already followed.
    pub followed_hops: u32,
    /// Redirect profile.
    pub redirect: RedirectProfile,
    /// Destination profile.
    pub destination: &'a DestinationProfile,
}

/// One redirect decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectDecision {
    /// Continue with a re-admitted next-hop plan.
    Follow {
        /// Method for the next hop.
        method: HttpMethod,
        /// Secret-header forwarding decision.
        credentials: CredentialForwarding,
        /// New hop count.
        followed_hops: u32,
    },
    /// Stop with a stable denial.
    Stop(RedirectError),
}

/// Plans one redirect hop without network effects.
#[must_use]
pub fn plan_redirect(input: RedirectInput<'_>) -> RedirectDecision {
    if input.redirect.max_hops == 0 {
        return RedirectDecision::Stop(RedirectError::Disabled);
    }
    if input.followed_hops >= input.redirect.max_hops {
        return RedirectDecision::Stop(RedirectError::HopLimit);
    }
    let Some(method) = redirected_method(input.status, input.method) else {
        return RedirectDecision::Stop(RedirectError::UnsupportedStatus);
    };
    let is_same_authority = input.current_url.has_same_authority(input.next_url);
    if !is_same_authority && !input.redirect.allow_cross_authority {
        return RedirectDecision::Stop(RedirectError::CrossAuthority);
    }
    if let Err(error) = admit_url(input.next_url, input.destination) {
        return RedirectDecision::Stop(RedirectError::Destination(error));
    }
    let credentials = if is_same_authority && input.redirect.forward_credentials_same_authority {
        CredentialForwarding::Forward
    } else {
        CredentialForwarding::Strip
    };
    debug_assert!(input.followed_hops < input.redirect.max_hops);
    RedirectDecision::Follow {
        method,
        credentials,
        followed_hops: input.followed_hops.saturating_add(1),
    }
}

#[allow(
    missing_const_fn,
    reason = "stable Rust does not permit derived method equality in const guards; owner: bounded-http"
)]
fn redirected_method(status: u16, current: HttpMethod) -> Option<HttpMethod> {
    match status {
        STATUS_SEE_OTHER if current != HttpMethod::Head => Some(HttpMethod::Get),
        STATUS_MOVED_PERMANENTLY | STATUS_FOUND if current == HttpMethod::Post => {
            Some(HttpMethod::Get)
        }
        STATUS_MOVED_PERMANENTLY
        | STATUS_FOUND
        | STATUS_SEE_OTHER
        | STATUS_TEMPORARY_REDIRECT
        | STATUS_PERMANENT_REDIRECT => Some(current),
        _ => None,
    }
}
