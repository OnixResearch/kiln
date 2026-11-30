//! Explicit collection bounds.

/// A positive collection bound.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Bound(u32);

impl Bound {
    /// Admit a positive bound.
    pub const fn new(value: u32) -> Result<Self, crate::issue::CoreError> {
        if value == 0 {
            return Err(crate::issue::CoreError::ZeroBound);
        }
        Ok(Self(value))
    }

    pub(crate) const fn get(self) -> u32 {
        self.0
    }
}

/// Caller-selected bounds for one planning request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Limits {
    operation_count: Bound,
    prerequisite_count: Bound,
}

impl Limits {
    /// Create explicit operation and prerequisite bounds.
    #[must_use]
    pub const fn new(operation_count: Bound, prerequisite_count: Bound) -> Self {
        Self {
            operation_count,
            prerequisite_count,
        }
    }

    pub(crate) const fn operation_count(self) -> u32 {
        self.operation_count.get()
    }

    pub(crate) const fn prerequisite_count(self) -> u32 {
        self.prerequisite_count.get()
    }
}
