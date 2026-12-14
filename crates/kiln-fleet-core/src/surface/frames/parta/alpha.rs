//! Numeric bounded newtypes and shared wire constants.

/// Default operator work priority (`1..=255`).
pub const DEFAULT_OPERATOR_WORK_PRIORITY: u8 = 50;
/// Default operator attempt budget (`1..=10`).
pub const DEFAULT_OPERATOR_ATTEMPT_BUDGET: u32 = 2;
/// Reserved connection identifier for the shared fleet-wide `hc` connection.
pub const HC_CONNECTION_ALL_ID: &str = "all";

fn parse_bounded_decimal<N, T>(
    raw: &str,
    label: &str,
    min: N,
    max: N,
    build: fn(N) -> Result<T, alloc::string::String>,
) -> Result<T, alloc::string::String>
where
    N: core::str::FromStr + core::fmt::Display,
{
    let parsed = raw
        .trim()
        .parse::<N>()
        .map_err(|_| alloc::format!("{label} must be an integer within {min}..={max}"))?;
    build(parsed)
}

/// Bounded work queue priority (`1..=255`), backed by [`core::num::NonZeroU8`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct WorkPriority(core::num::NonZeroU8);

impl WorkPriority {
    /// Minimum valid work priority.
    pub const MIN: u8 = 1;
    /// Maximum valid work priority.
    pub const MAX: u8 = 255;

    /// Construct a validated [`WorkPriority`] from a `u8` (`1..=255`).
    ///
    /// # Errors
    /// Returns a diagnostic when `value == 0`.
    pub fn new(value: u8) -> Result<Self, alloc::string::String> {
        core::num::NonZeroU8::new(value).map(Self).ok_or_else(|| {
            alloc::format!("work priority must be within {}..={}", Self::MIN, Self::MAX)
        })
    }

    /// Construct a validated [`WorkPriority`] from a `u16` (`1..=255`).
    ///
    /// # Errors
    /// Returns a diagnostic when `value` is outside `1..=255`.
    pub fn from_u16(value: u16) -> Result<Self, alloc::string::String> {
        let byte = u8::try_from(value).map_err(|_| {
            alloc::format!(
                "work priority {value} must be within {}..={}",
                Self::MIN,
                Self::MAX
            )
        })?;
        Self::new(byte)
    }

    /// Parse a decimal string into a validated [`WorkPriority`] (`1..=255`).
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` is not an integer within `1..=255`.
    pub fn parse(raw: &str) -> Result<Self, alloc::string::String> {
        parse_bounded_decimal(
            raw,
            "work priority",
            u16::from(Self::MIN),
            u16::from(Self::MAX),
            Self::from_u16,
        )
    }

    /// Construct from a [`core::num::NonZeroU8`] without runtime failure.
    #[must_use]
    pub const fn from_non_zero(value: core::num::NonZeroU8) -> Self {
        Self(value)
    }

    /// Default priority (`50`) for operator-admitted work items.
    #[must_use]
    pub const fn default_operator() -> Self {
        match core::num::NonZeroU8::new(DEFAULT_OPERATOR_WORK_PRIORITY) {
            Some(value) => Self(value),
            None => Self(core::num::NonZeroU8::MIN),
        }
    }

    /// Underlying priority value (`1..=255`).
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0.get()
    }

    /// Underlying priority value widened to `u16`.
    #[must_use]
    pub const fn as_u16(self) -> u16 {
        self.0.get() as u16
    }

    /// Underlying [`core::num::NonZeroU8`].
    #[must_use]
    pub const fn into_non_zero(self) -> core::num::NonZeroU8 {
        self.0
    }
}

impl Default for WorkPriority {
    fn default() -> Self {
        Self::default_operator()
    }
}

impl core::fmt::Display for WorkPriority {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl core::str::FromStr for WorkPriority {
    type Err = alloc::string::String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl TryFrom<u8> for WorkPriority {
    type Error = alloc::string::String;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl TryFrom<u16> for WorkPriority {
    type Error = alloc::string::String;

    fn try_from(value: u16) -> Result<Self, Self::Error> {
        Self::from_u16(value)
    }
}

impl serde::Serialize for WorkPriority {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(self.0.get())
    }
}

impl<'de> serde::Deserialize<'de> for WorkPriority {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = <u64 as serde::Deserialize>::deserialize(deserializer)?;
        let narrow = u16::try_from(raw).map_err(|_| {
            serde::de::Error::custom(alloc::format!(
                "work priority {raw} must be within {}..={}",
                Self::MIN,
                Self::MAX
            ))
        })?;
        Self::from_u16(narrow).map_err(serde::de::Error::custom)
    }
}

/// Bounded attempt budget (`1..=10`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct AttemptBudget(u32);

impl AttemptBudget {
    /// Minimum valid attempt budget.
    pub const MIN: u32 = 1;
    /// Maximum valid attempt budget.
    pub const MAX: u32 = 10;

    /// Construct a validated [`AttemptBudget`] (`1..=10`).
    ///
    /// # Errors
    /// Returns a diagnostic when `value` is outside `1..=10`.
    pub fn new(value: u32) -> Result<Self, alloc::string::String> {
        if (Self::MIN..=Self::MAX).contains(&value) {
            Ok(Self(value))
        } else {
            Err(alloc::format!(
                "attempt budget {value} must be within {}..={}",
                Self::MIN,
                Self::MAX
            ))
        }
    }

    /// Parse a decimal string into a validated [`AttemptBudget`] (`1..=10`).
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` is not an integer within `1..=10`.
    pub fn parse(raw: &str) -> Result<Self, alloc::string::String> {
        parse_bounded_decimal(raw, "attempt budget", Self::MIN, Self::MAX, Self::new)
    }

    /// Default attempt budget (`2`) for operator-admitted work items.
    #[must_use]
    pub const fn default_operator() -> Self {
        Self(DEFAULT_OPERATOR_ATTEMPT_BUDGET)
    }

    /// Underlying attempt count (`1..=10`).
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl Default for AttemptBudget {
    fn default() -> Self {
        Self::default_operator()
    }
}

impl core::fmt::Display for AttemptBudget {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl core::str::FromStr for AttemptBudget {
    type Err = alloc::string::String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl TryFrom<u32> for AttemptBudget {
    type Error = alloc::string::String;

    fn try_from(value: u32) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl serde::Serialize for AttemptBudget {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u32(self.0)
    }
}

impl<'de> serde::Deserialize<'de> for AttemptBudget {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = <u32 as serde::Deserialize>::deserialize(deserializer)?;
        Self::new(raw).map_err(serde::de::Error::custom)
    }
}
