//! Canonical BLAKE3 encoding for implementation work identities and keys.

use alloc::string::ToString;

impl super::model::ImplementationWork {
    /// Canonical work identity over every admitted field except the revision.
    // r[impl kiln.implementation.contract]
    pub fn identity(&self) -> crate::types::CoreResult<crate::types::ContentId> {
        let mut bytes = alloc::vec::Vec::new();
        push_str(&mut bytes, super::model::IMPLEMENTATION_WORK_SCHEMA)?;
        push_str(&mut bytes, &self.repository)?;
        push_str(&mut bytes, &self.project)?;
        if let Some(base) = &self.base {
            bytes.push(1);
            push_str(&mut bytes, base.provider_namespace.as_str())?;
            push_str(&mut bytes, base.native_kind.as_str())?;
            push_str(&mut bytes, base.native_id.as_str())?;
        } else {
            bytes.push(0);
        }
        push_str(&mut bytes, &self.title)?;
        push_str(&mut bytes, &self.requested_outcome)?;
        let mut acceptance: alloc::vec::Vec<&super::model::AcceptanceObligation> =
            self.acceptance.iter().collect();
        acceptance.sort_by(|left, right| left.id.cmp(&right.id));
        for obligation in acceptance {
            push_str(&mut bytes, &obligation.id)?;
            push_str(&mut bytes, &obligation.statement)?;
        }
        let mut dependencies: alloc::vec::Vec<&str> = self
            .dependencies
            .iter()
            .map(crate::types::ContentId::as_str)
            .collect();
        dependencies.sort_unstable();
        for dependency in dependencies {
            push_str(&mut bytes, dependency)?;
        }
        let mut paths: alloc::vec::Vec<&str> = self
            .permitted_paths
            .iter()
            .map(alloc::string::String::as_str)
            .collect();
        paths.sort_unstable();
        for path in paths {
            push_str(&mut bytes, path)?;
        }
        for effect in &self.permitted_effects {
            push_str(&mut bytes, effect)?;
        }
        push_str(&mut bytes, self.verification_profile.as_str())?;
        bytes.push(self.budget.attempts);
        bytes.extend_from_slice(&self.budget.minutes_per_attempt.to_be_bytes());
        push_str(&mut bytes, self.terminal_policy.as_str())?;
        bytes.push(self.priority);
        let mut aliases: alloc::vec::Vec<&super::model::SourceRef> = self.aliases.iter().collect();
        aliases.sort();
        for alias in aliases {
            push_alias(&mut bytes, alias, true)?;
        }
        content_identity(&bytes)
    }

    /// Canonical key over the exact source alias set only. Versions of the same
    /// aliases share one key and are ordered by `revision`.
    pub fn canonical_key(&self) -> crate::types::CoreResult<crate::types::ContentId> {
        let mut aliases: alloc::vec::Vec<&super::model::SourceRef> = self.aliases.iter().collect();
        aliases.sort();
        let mut bytes = alloc::vec::Vec::new();
        push_str(&mut bytes, super::model::IMPLEMENTATION_WORK_SCHEMA)?;
        for alias in aliases {
            push_alias(&mut bytes, alias, false)?;
        }
        content_identity(&bytes)
    }
}

fn push_alias(
    bytes: &mut impl core::iter::Extend<u8>,
    alias: &super::model::SourceRef,
    include_version: bool,
) -> crate::types::CoreResult<()> {
    push_str(bytes, alias.kind.as_str())?;
    push_str(bytes, alias.source.provider_namespace.as_str())?;
    push_str(bytes, alias.source.native_kind.as_str())?;
    push_str(bytes, alias.source.native_id.as_str())?;
    push_str(bytes, &alias.native_id)?;
    if include_version {
        push_str(bytes, alias.version.as_str())?;
    }
    Ok(())
}

pub(super) fn push_str(
    bytes: &mut impl core::iter::Extend<u8>,
    value: &str,
) -> crate::types::CoreResult<()> {
    let length = u32::try_from(value.len()).map_err(|_| {
        super::refusal(
            "implementation_encoding",
            "work.identity",
            "work field exceeds the encoding bound",
        )
    })?;
    bytes.extend(length.to_be_bytes());
    bytes.extend(value.as_bytes().iter().copied());
    Ok(())
}

pub(super) fn content_identity(bytes: &[u8]) -> crate::types::CoreResult<crate::types::ContentId> {
    crate::types::ContentId::from_blake3_hex(blake3::hash(bytes).to_hex().to_string())
}
