//! Unit tests for Fleet wire DTOs and bounded parse-don't-validate newtypes.

mod alpha;
mod beta;
mod delta;
mod epsilon;
mod gamma;

pub(super) fn to_json<T: serde::Serialize>(value: &T) -> alloc::string::String {
    serde_json::to_string(value).unwrap_or_else(|_| crate::support::empty_string())
}
