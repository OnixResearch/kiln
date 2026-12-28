//! Explicit admission limits.

/// An invalid limits declaration.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LimitsError {
    /// The identity byte bound is zero.
    IdentityBytesZero,
    /// The component bound is zero.
    ComponentsZero,
    /// The binding bound is zero.
    BindingsZero,
    /// The effect bound is zero.
    EffectsZero,
}

/// Explicit finite limits for all core operations.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Limits {
    max_identity_bytes: u32,
    max_components: u32,
    max_bindings: u32,
    max_effects: u32,
}

impl Limits {
    /// Creates one complete limits declaration.
    pub const fn new(
        max_identity_bytes: u32,
        max_components: u32,
        max_bindings: u32,
        max_effects: u32,
    ) -> Result<Self, LimitsError> {
        if max_identity_bytes == 0 {
            return Err(LimitsError::IdentityBytesZero);
        }
        if max_components == 0 {
            return Err(LimitsError::ComponentsZero);
        }
        if max_bindings == 0 {
            return Err(LimitsError::BindingsZero);
        }
        if max_effects == 0 {
            return Err(LimitsError::EffectsZero);
        }
        Ok(Self {
            max_identity_bytes,
            max_components,
            max_bindings,
            max_effects,
        })
    }

    /// Returns the identity byte bound.
    #[must_use]
    pub const fn max_identity_bytes(self) -> u32 {
        self.max_identity_bytes
    }

    /// Returns the component bound.
    #[must_use]
    pub const fn max_components(self) -> u32 {
        self.max_components
    }

    /// Returns the requirement, provision, or binding bound.
    #[must_use]
    pub const fn max_bindings(self) -> u32 {
        self.max_bindings
    }

    /// Returns the effect bound.
    #[must_use]
    pub const fn max_effects(self) -> u32 {
        self.max_effects
    }
}

pub(crate) fn within_bound(length: usize, bound: u32) -> bool {
    u32::try_from(length).is_ok_and(|value| value <= bound)
}
