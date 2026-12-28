//! Delivery domain: Cairn package lifecycle, DAG Slurm execution, merge train
//! persistence, dynamic project catalog, and fleet repository census.

pub mod autonomous_factory;
pub mod catalog;
pub mod chaos_hypervisor_gate;
pub mod fence;
pub mod graph;
pub mod lifecycle;
pub mod model_promotion_gate;
pub mod queue;
pub mod repos;

macro_rules! impl_coded_error_ctors {
    ($ty:ty { $( $fn_name:ident => $variant:ident ),+ $(,)? }) => {
        impl $ty {
            $(
                pub(super) fn $fn_name(code: &'static str, message: impl Into<String>) -> Self {
                    Self::$variant {
                        code,
                        message: message.into(),
                    }
                }
            )+
        }
    };
}
pub(crate) use impl_coded_error_ctors;

/// Detect a Markdown fenced code block opener/closer (3+ backticks or tildes).
pub(crate) fn detect_fence_marker(trimmed: &str) -> Option<(u8, usize)> {
    let first = *trimmed.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let len = trimmed.bytes().take_while(|&byte| byte == first).count();
    (len >= 3).then_some((first, len))
}

/// Maximum byte length accepted for bounded single-line gate identifiers/fields.
pub(crate) const MAX_GATE_TEXT_BYTES: usize = 256;

/// Returns `true` iff `value` is non-empty after trimming, within
/// [`MAX_GATE_TEXT_BYTES`], and contains no ASCII control bytes.
pub(crate) fn is_valid_bounded_text(value: &str) -> bool {
    !value.trim().is_empty()
        && value.len() <= MAX_GATE_TEXT_BYTES
        && !value.bytes().any(|b| b.is_ascii_control())
}

/// Strip trailing `:line` or `:start-end` numeric suffixes from a path token.
pub(crate) fn strip_line_number_suffix(mut input: &str) -> &str {
    while let Some((prefix, suffix)) = input.rsplit_once(':') {
        if !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
            input = prefix;
        } else {
            break;
        }
    }
    input
}
