//! Implementation runner core: trials, routing, bundle, verdict, and summary.

pub mod bundle;
pub mod routing;
mod tally;
pub mod trials;
pub mod verdict;

pub mod summary {
    pub use super::tally::*;
}

pub(crate) use crate::push_str;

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
