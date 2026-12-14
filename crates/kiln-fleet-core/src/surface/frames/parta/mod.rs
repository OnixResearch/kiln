//! Bounded parse-don't-validate newtypes and default constants for Fleet wire frames.

mod alpha;
mod beta;
mod delta;
mod epsilon;
mod gamma;
mod slurm_id;

pub use alpha::{
    AttemptBudget, DEFAULT_OPERATOR_ATTEMPT_BUDGET, DEFAULT_OPERATOR_WORK_PRIORITY,
    HC_CONNECTION_ALL_ID, WorkPriority,
};
pub use beta::{CairnChangeId, RepoSlug};
pub use delta::{HexIdentity, TenantId};
pub use epsilon::HcConnectionId;
pub use gamma::{MachineLabel, PaneHandle};
pub use slurm_id::SlurmJobId;

macro_rules! impl_deserialize_parse_str {
    ($($ty:ty),* $(,)?) => {
        $(
            impl<'de> serde::Deserialize<'de> for $ty {
                fn deserialize<D: serde::Deserializer<'de>>(
                    deserializer: D,
                ) -> Result<Self, D::Error> {
                    let raw =
                        <alloc::string::String as serde::Deserialize>::deserialize(deserializer)?;
                    Self::parse(&raw).map_err(serde::de::Error::custom)
                }
            }
        )*
    };
}

impl_deserialize_parse_str!(
    RepoSlug,
    CairnChangeId,
    HexIdentity,
    TenantId,
    HcConnectionId,
    PaneHandle,
    MachineLabel,
    SlurmJobId,
);

macro_rules! impl_str_newtype_traits {
    ($($ty:ty),* $(,)?) => {
        $(
            impl $ty {
                /// Construct a validated identifier.
                ///
                /// # Errors
                /// Returns a diagnostic when `raw` violates identifier constraints.
                pub fn new(raw: impl AsRef<str>) -> Result<Self, alloc::string::String> {
                    Self::parse(raw.as_ref())
                }

                /// Validated identifier string slice.
                #[must_use]
                pub fn as_str(&self) -> &str {
                    &self.0
                }

                /// Consume this identifier and return the owned `String`.
                #[must_use]
                pub fn into_inner(self) -> alloc::string::String {
                    self.0
                }
            }

            impl AsRef<str> for $ty {
                fn as_ref(&self) -> &str {
                    self.as_str()
                }
            }

            impl core::fmt::Display for $ty {
                fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                    f.write_str(&self.0)
                }
            }

            impl core::str::FromStr for $ty {
                type Err = alloc::string::String;

                fn from_str(s: &str) -> Result<Self, Self::Err> {
                    Self::parse(s)
                }
            }

            impl serde::Serialize for $ty {
                fn serialize<S: serde::Serializer>(
                    &self,
                    serializer: S,
                ) -> Result<S::Ok, S::Error> {
                    serializer.serialize_str(&self.0)
                }
            }
        )*
    };
}

impl_str_newtype_traits!(HexIdentity, TenantId, HcConnectionId);

pub(super) struct SlugIdSpec {
    pub field: &'static str,
    pub max_bytes: usize,
    pub normalize_lowercase: bool,
    pub reject_path_separators: bool,
    pub extra_bytes: &'static [u8],
    pub pattern: &'static str,
}

pub(super) fn parse_slug_id(
    raw: &str,
    spec: &SlugIdSpec,
) -> Result<alloc::string::String, alloc::string::String> {
    if raw.is_empty() || raw.len() > spec.max_bytes {
        return Err(alloc::format!(
            "{} must be 1..={} bytes",
            spec.field,
            spec.max_bytes
        ));
    }
    if spec.reject_path_separators
        && (raw.contains("..") || raw.contains('/') || raw.contains('\\'))
    {
        return Err(alloc::format!(
            "{} must not contain path separators or `..`",
            spec.field
        ));
    }
    let normalized = if spec.normalize_lowercase {
        raw.to_ascii_lowercase()
    } else {
        alloc::string::String::from(raw)
    };
    let is_first_ok = normalized
        .bytes()
        .next()
        .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
    let is_rest_ok = normalized.bytes().all(|byte| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || spec.extra_bytes.contains(&byte)
    });
    if !is_first_ok || !is_rest_ok {
        return Err(alloc::format!(
            "{} must match `{}`",
            spec.field,
            spec.pattern
        ));
    }
    Ok(normalized)
}

const _: () = {
    assert!(WorkPriority::MIN == 1);
    assert!(WorkPriority::MAX == 255);
    assert!(WorkPriority::default_operator().get() == DEFAULT_OPERATOR_WORK_PRIORITY);
    assert!(AttemptBudget::MIN == 1);
    assert!(AttemptBudget::MAX == 10);
    assert!(AttemptBudget::default_operator().get() == DEFAULT_OPERATOR_ATTEMPT_BUDGET);
    assert!(RepoSlug::MAX_BYTES == 128);
    assert!(CairnChangeId::MAX_BYTES == 96);
    assert!(PaneHandle::MAX_BYTES == 128);
    assert!(MachineLabel::MAX_BYTES == 63);
    assert!(HexIdentity::LEN == 64);
    assert!(TenantId::MAX_BYTES == 96);
    assert!(HcConnectionId::MAX_BYTES == 64);
    assert!(SlurmJobId::MAX_BYTES == 128);
};
