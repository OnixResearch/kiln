//! Canonical validated Slurm job / Kiln correlation path identifier.
//!
//! Shared across `kiln-fleet` (HTTP gateway, MCP tools, `squeue` bridge) and
//! `kiln-cockpit-gui` so client and server can never drift on whether
//! `slurm:<id>` external refs, array/step IDs (`slurm:13_0`, `slurm:13.batch`),
//! or hex correlation IDs are valid URL path segments.

use alloc::string::{String, ToString};

/// Validated Slurm job / Kiln correlation identifier (`1..=128` bytes).
///
/// Accepts optional `"slurm:"` prefix followed by `[A-Za-z0-9_.-]` with no
/// leading/trailing dot and no `..` traversal sequence.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct SlurmJobId(String);

impl SlurmJobId {
    /// Maximum UTF-8 byte length for a Slurm job or correlation identifier.
    pub const MAX_BYTES: usize = 128;
    /// Canonical provider-native external reference prefix emitted by `kiln-fleet`.
    pub const EXTERNAL_REF_PREFIX: &'static str = "slurm:";

    /// Parse and validate a Slurm job or Kiln correlation identifier.
    ///
    /// # Errors
    /// Returns a diagnostic if `raw` is empty, exceeds [`Self::MAX_BYTES`],
    /// contains path traversal or control/query characters, or has an empty
    /// suffix after `"slurm:"`.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() > Self::MAX_BYTES {
            return Err(alloc::format!(
                "Slurm job ID must be 1..={} characters.",
                Self::MAX_BYTES
            ));
        }
        let body = trimmed
            .strip_prefix(Self::EXTERNAL_REF_PREFIX)
            .unwrap_or(trimmed);
        if body.is_empty()
            || body == "."
            || body == ".."
            || body.contains("..")
            || body.starts_with('.')
            || body.ends_with('.')
            || !body
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            return Err(alloc::format!(
                "Slurm job ID '{trimmed}' contains disallowed characters."
            ));
        }
        Ok(Self(trimmed.to_string()))
    }

    /// Construct a validated `"slurm:<id>"` external reference from a raw Slurm
    /// job identifier (such as `"13"` or `"13_0"`).
    ///
    /// # Errors
    /// Returns a diagnostic when `raw_id` fails [`Self::parse`] or already
    /// contains a colon.
    pub fn from_slurm_native_id(raw_id: &str) -> Result<Self, String> {
        let clean = raw_id.trim();
        let prefixed = if clean.starts_with(Self::EXTERNAL_REF_PREFIX) {
            clean.to_string()
        } else {
            alloc::format!("{}{clean}", Self::EXTERNAL_REF_PREFIX)
        };
        Self::parse(&prefixed)
    }

    /// Validated identifier slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consume this identifier and return the owned `String`.
    #[must_use]
    pub fn into_inner(self) -> String {
        self.0
    }

    /// Strip any leading `"slurm:"` prefix to inspect the bare job/correlation body.
    #[must_use]
    pub fn bare_id(&self) -> &str {
        self.0
            .strip_prefix(Self::EXTERNAL_REF_PREFIX)
            .unwrap_or(&self.0)
    }

    /// Canonical `/slurm/jobs/{id}` subpath for detail and log-tail queries.
    #[must_use]
    pub fn detail_subpath(&self) -> String {
        alloc::format!("/slurm/jobs/{}", self.0)
    }

    /// Canonical `/slurm/jobs/{id}/cancel` subpath for cancellation requests.
    #[must_use]
    pub fn cancel_subpath(&self) -> String {
        alloc::format!("/slurm/jobs/{}/cancel", self.0)
    }
}

impl AsRef<str> for SlurmJobId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl core::fmt::Display for SlurmJobId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.0)
    }
}

impl core::str::FromStr for SlurmJobId {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl serde::Serialize for SlurmJobId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> serde::Deserialize<'de> for SlurmJobId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = <String as serde::Deserialize>::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::String;

    use super::SlurmJobId;

    #[test]
    fn slurm_job_id_roundtrips_native_external_refs_and_subpaths() -> Result<(), String> {
        for raw in [
            "13",
            "slurm:13",
            "slurm:48291_0",
            "slurm:13.batch",
            "be74e219805751aad66586c6edc3ac645f9beff9e17427f569fa581293881a15",
        ] {
            let parsed = SlurmJobId::parse(raw)?;
            assert_eq!(parsed.as_str(), raw);
            assert_eq!(parsed.detail_subpath(), alloc::format!("/slurm/jobs/{raw}"));
            assert_eq!(
                parsed.cancel_subpath(),
                alloc::format!("/slurm/jobs/{raw}/cancel")
            );
        }
        let native = SlurmJobId::from_slurm_native_id("13")?;
        assert_eq!(native.as_str(), "slurm:13");
        assert_eq!(native.bare_id(), "13");
        Ok(())
    }

    #[test]
    fn slurm_job_id_rejects_traversal_empty_suffix_and_injection() {
        for invalid in [
            "",
            "   ",
            "slurm:",
            "slurm:13:extra",
            "../etc/passwd",
            "slurm:../13",
            "13/cancel",
            "13?foo=bar",
            "13#frag",
            ".hidden",
            "13.",
            "slurm:13..2",
        ] {
            assert!(
                SlurmJobId::parse(invalid).is_err(),
                "expected invalid SlurmJobId {invalid:?} to be rejected"
            );
        }
    }
}
