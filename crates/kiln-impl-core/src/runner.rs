//! Implementation runner core: trials, routing, bundle, verdict, and summary.

pub mod bundle;
pub mod routing;
mod tally;
pub mod trials;
pub mod verdict;

pub mod summary {
    pub use super::tally::*;
}

pub(crate) fn push_str(
    bytes: &mut impl core::iter::Extend<u8>,
    value: &str,
) -> crate::types::CoreResult<()> {
    let length = u32::try_from(value.len()).map_err(|_| {
        crate::types::Diagnostic::new(
            "implementation_encoding",
            "work.identity",
            "work field exceeds the encoding bound",
        )
    })?;
    bytes.extend(length.to_be_bytes());
    bytes.extend(value.as_bytes().iter().copied());
    Ok(())
}

pub(crate) fn push_external(
    bytes: &mut impl core::iter::Extend<u8>,
    external: Option<&crate::types::ExternalRef>,
) -> crate::types::CoreResult<()> {
    bytes.extend(core::iter::once(u8::from(external.is_some())));
    if let Some(external) = external {
        push_str(bytes, external.provider_namespace.as_str())?;
        push_str(bytes, external.native_kind.as_str())?;
        push_str(bytes, external.native_id.as_str())?;
    }
    Ok(())
}
