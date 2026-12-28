#[allow(
    non_trait_imports,
    reason = "bounded scalar text values; owner: bounded-http"
)]
use alloc::string::{String, ToString};
#[allow(
    non_trait_imports,
    reason = "redacted scalar formatting trait types; owner: bounded-http"
)]
use core::fmt;

const MAX_IDENTIFIER_BYTES: usize = 256;
const MAX_HEADER_NAME_BYTES: usize = 128;

/// A stable value-construction error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueError {
    /// The value is empty.
    Empty,
    /// The value exceeds its declared bound.
    TooLong,
    /// The value contains unsupported bytes.
    InvalidCharacter,
}

#[allow(
    missing_const_fn,
    reason = "bounded scalar admission allocates owned text; owner: bounded-http"
)]
fn bounded_text(value: &str, maximum_bytes: usize) -> Result<String, ValueError> {
    if value.is_empty() {
        return Err(ValueError::Empty);
    }
    if value.len() > maximum_bytes {
        return Err(ValueError::TooLong);
    }
    if value.bytes().any(|byte| byte.is_ascii_control()) {
        return Err(ValueError::InvalidCharacter);
    }
    Ok(value.to_string())
}

macro_rules! identifier_type {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(String);

        impl $name {
            /// Constructs one bounded identifier.
            ///
            /// # Errors
            ///
            /// Returns [`ValueError`] for empty, oversized, or control-bearing text.
            pub fn new(value: &str) -> Result<Self, ValueError> {
                bounded_text(value, MAX_IDENTIFIER_BYTES).map(Self)
            }

            /// Returns the admitted identifier.
            #[must_use]
            pub fn as_str(&self) -> &str {
                self.0.as_str()
            }
        }

        impl fmt::Debug for $name {
            #[allow(
                mutating_input_in_pure,
                reason = "the standard Debug trait requires a mutable formatter; owner: bounded-http"
            )]
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter
                    .debug_tuple(stringify!($name))
                    .field(&self.0)
                    .finish()
            }
        }
    };
}

identifier_type!(ProfileId, "A reviewed profile identity.");
identifier_type!(OperationId, "A consumer-owned operation identity.");
identifier_type!(CredentialSlotId, "An opaque credential-slot identity.");
identifier_type!(IdempotencyIdentity, "A caller-owned idempotency identity.");

/// A lowercase HTTP header name.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HeaderName(String);

impl HeaderName {
    /// Constructs and canonicalizes one header name.
    ///
    /// # Errors
    ///
    /// Returns [`ValueError`] for an empty, oversized, or malformed name.
    pub fn new(value: &str) -> Result<Self, ValueError> {
        if value.is_empty() {
            return Err(ValueError::Empty);
        }
        if value.len() > MAX_HEADER_NAME_BYTES {
            return Err(ValueError::TooLong);
        }
        if !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return Err(ValueError::InvalidCharacter);
        }
        Ok(Self(value.to_ascii_lowercase()))
    }

    /// Returns the canonical header name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// Reports whether this name usually carries credential material.
    #[must_use]
    pub fn is_sensitive(&self) -> bool {
        matches!(
            self.0.as_str(),
            "authorization" | "proxy-authorization" | "cookie" | "set-cookie" | "x-api-key"
        )
    }
}

impl fmt::Debug for HeaderName {
    #[allow(
        mutating_input_in_pure,
        reason = "the standard Debug trait requires a mutable formatter; owner: bounded-http"
    )]
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_tuple("HeaderName").field(&self.0).finish()
    }
}
