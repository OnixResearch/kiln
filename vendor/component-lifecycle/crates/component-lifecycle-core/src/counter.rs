//! Checked scalar values for generations, episodes, effects, and usage.

const FIRST_SEQUENCE_VALUE: u64 = 1;

/// A checked scalar validation failure.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScalarError {
    /// A zero value was supplied where a positive value is required.
    Zero,
    /// A checked successor does not exist.
    Overflow,
    /// A supplied successor is not exactly next.
    NotSuccessor,
}

macro_rules! positive_u64 {
    ($name:ident, $docs:literal) => {
        #[doc = $docs]
        #[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
        pub struct $name(u64);

        impl $name {
            /// Creates a positive value.
            pub const fn new(value: u64) -> Result<Self, ScalarError> {
                if value == 0 {
                    Err(ScalarError::Zero)
                } else {
                    Ok(Self(value))
                }
            }

            /// Creates the first value in the sequence.
            #[must_use]
            pub const fn first() -> Self {
                Self(FIRST_SEQUENCE_VALUE)
            }

            /// Returns the contained value.
            #[must_use]
            pub const fn get(self) -> u64 {
                self.0
            }

            /// Returns the checked exact successor.
            pub const fn next(self) -> Result<Self, ScalarError> {
                match self.0.checked_add(FIRST_SEQUENCE_VALUE) {
                    Some(value) => Ok(Self(value)),
                    None => Err(ScalarError::Overflow),
                }
            }

            /// Checks that `candidate` is the exact successor.
            pub const fn require_successor(self, candidate: Self) -> Result<(), ScalarError> {
                match self.next() {
                    Ok(expected) if expected.0 == candidate.0 => Ok(()),
                    Ok(_) => Err(ScalarError::NotSuccessor),
                    Err(error) => Err(error),
                }
            }
        }
    };
}

positive_u64!(Generation, "A positive component generation.");
positive_u64!(LifecycleEpisode, "A positive lifecycle episode.");
positive_u64!(
    AcquisitionPosition,
    "A positive effect acquisition position."
);

/// A bounded count of admitted component uses.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub struct UsageCount(u32);

impl UsageCount {
    /// Returns an empty use count.
    #[must_use]
    pub const fn zero() -> Self {
        Self(0)
    }

    /// Returns the contained count.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// Returns a checked increment.
    pub const fn increment(self) -> Result<Self, ScalarError> {
        match self.0.checked_add(1) {
            Some(value) => Ok(Self(value)),
            None => Err(ScalarError::Overflow),
        }
    }

    /// Returns a checked decrement.
    pub const fn decrement(self) -> Result<Self, ScalarError> {
        match self.0.checked_sub(1) {
            Some(value) => Ok(Self(value)),
            None => Err(ScalarError::Zero),
        }
    }
}
