//! Secret-like input screening delegated to `secret-screen-core`.
//!
//! Refuses secret-like `relative_path` parameter names, `LATTICE_PARAM_*`
//! binding suffixes, and supplied values without echoing the supplied value.

pub(super) fn is_secret_identifier(identifier: &str) -> bool {
    secret_screen_core::is_secret_identifier(identifier)
}

pub(super) fn is_secret_value(value: &str) -> bool {
    secret_screen_core::is_secret_value(value)
}
