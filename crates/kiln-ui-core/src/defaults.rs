//! Explicit `#[serde(default = "...")]` value constructors for `kiln-ui-core` DTOs.

pub(crate) fn empty_string() -> alloc::string::String {
    alloc::string::String::new()
}

pub(crate) fn empty_vec<T>() -> alloc::vec::Vec<T> {
    alloc::vec::Vec::new()
}

pub(crate) const fn none<T>() -> Option<T> {
    None
}

pub(crate) const fn false_flag() -> bool {
    false
}

pub(crate) const fn zero_usize() -> usize {
    0
}

pub(crate) const fn zero_u32() -> u32 {
    0
}

pub(crate) const fn zero_u64() -> u64 {
    0
}
