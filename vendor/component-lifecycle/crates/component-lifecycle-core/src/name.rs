//! Bounded nominal lifecycle identities.

/// The kind of lifecycle identity under validation.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum IdentityKind {
    /// A stable component identity.
    Component,
    /// An interface contract identity.
    Interface,
    /// A requirement declaration identity.
    Requirement,
    /// A provision declaration identity.
    Provision,
    /// An immutable implementation identity.
    Implementation,
    /// An immutable provider snapshot identity.
    Snapshot,
    /// An acquired effect identity.
    Effect,
    /// A cleanup operation identity.
    Operation,
    /// A compensation operation identity.
    Compensation,
}

/// A bounded identity validation failure.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IdentityError {
    /// The supplied identity is empty.
    Empty(IdentityKind),
    /// The supplied identity exceeds the configured byte bound.
    TooLong(IdentityKind),
    /// The supplied identity contains an unsupported byte.
    InvalidByte(IdentityKind),
}

fn valid_identity_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':' | b'/')
}

pub(crate) fn validate(
    value: &str,
    kind: IdentityKind,
    limits: crate::bounds::Limits,
) -> Result<(), IdentityError> {
    if value.is_empty() {
        return Err(IdentityError::Empty(kind));
    }
    let Ok(length) = u32::try_from(value.len()) else {
        return Err(IdentityError::TooLong(kind));
    };
    if length > limits.max_identity_bytes() {
        return Err(IdentityError::TooLong(kind));
    }
    if value.bytes().any(|byte| !valid_identity_byte(byte)) {
        return Err(IdentityError::InvalidByte(kind));
    }
    Ok(())
}

macro_rules! nominal_identity {
    ($name:ident, $kind:expr, $docs:literal) => {
        #[doc = $docs]
        #[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
        pub struct $name(alloc::string::String);

        impl $name {
            /// Parses one bounded identity.
            pub fn parse(
                value: impl Into<alloc::string::String>,
                limits: crate::bounds::Limits,
            ) -> Result<Self, IdentityError> {
                let value = value.into();
                validate(&value, $kind, limits)?;
                Ok(Self(value))
            }

            /// Returns the admitted identity text.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
    };
}

nominal_identity!(
    ComponentId,
    IdentityKind::Component,
    "A stable component identity."
);
nominal_identity!(
    InterfaceId,
    IdentityKind::Interface,
    "An exact interface contract identity."
);
nominal_identity!(
    RequirementId,
    IdentityKind::Requirement,
    "A requirement declaration identity."
);
nominal_identity!(
    ProvisionId,
    IdentityKind::Provision,
    "A provision declaration identity."
);
nominal_identity!(
    ImplementationId,
    IdentityKind::Implementation,
    "An immutable component implementation identity."
);
nominal_identity!(
    SnapshotId,
    IdentityKind::Snapshot,
    "An immutable provider snapshot identity."
);
nominal_identity!(
    EffectId,
    IdentityKind::Effect,
    "An acquired effect identity."
);
nominal_identity!(
    OperationId,
    IdentityKind::Operation,
    "A cleanup operation identity."
);
nominal_identity!(
    CompensationId,
    IdentityKind::Compensation,
    "A compensation operation identity."
);
