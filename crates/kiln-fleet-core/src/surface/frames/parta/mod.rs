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
