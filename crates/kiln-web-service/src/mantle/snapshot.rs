//! Mantle Executor status telemetry projection types (`kiln.mantle-status.v1`).

/// Maximum recent builds retained in status projections.
pub const MAX_RECENT_BUILDS: usize = 16;

/// Maximum changed-input reasons retained in [`MantleCacheDiffSummary::changed_inputs`].
pub const MAX_DIFF_REASONS: usize = 16;

const fn empty_string() -> String {
    String::new()
}

const fn empty_vec<T>() -> Vec<T> {
    Vec::new()
}

/// Reproducibility verification state for the latest Mantle build.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum MantleReproducibilityState {
    #[default]
    None,
    SingleHost,
    VerifiedDualHost,
    Equivocation,
}

impl serde::Serialize for MantleReproducibilityState {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> serde::Deserialize<'de> for MantleReproducibilityState {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ReproVisitor;
        impl serde::de::Visitor<'_> for ReproVisitor {
            type Value = MantleReproducibilityState;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(
                    "one of \"none\", \"single_host\", \"verified_dual_host\", \"equivocation\"",
                )
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                match value {
                    "none" => Ok(MantleReproducibilityState::None),
                    "single_host" => Ok(MantleReproducibilityState::SingleHost),
                    "verified_dual_host" => Ok(MantleReproducibilityState::VerifiedDualHost),
                    "equivocation" => Ok(MantleReproducibilityState::Equivocation),
                    other => Err(E::unknown_variant(
                        other,
                        &["none", "single_host", "verified_dual_host", "equivocation"],
                    )),
                }
            }
        }
        deserializer.deserialize_str(ReproVisitor)
    }
}

impl MantleReproducibilityState {
    /// Canonical snake_case wire label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::SingleHost => "single_host",
            Self::VerifiedDualHost => "verified_dual_host",
            Self::Equivocation => "equivocation",
        }
    }
}

/// Bounded cache-miss diff summary comparing two consecutive Mantle build receipts.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MantleCacheDiffSummary {
    #[serde(default = "empty_string")]
    pub previous_receipt: String,
    #[serde(default = "empty_string")]
    pub current_receipt: String,
    #[serde(default = "empty_vec")]
    pub changed_inputs: Vec<String>,
    #[serde(default = "empty_string")]
    pub summary: String,
}

/// Cryptographic provenance chain for the latest Mantle build (`commit -> aterm -> nar -> host`).
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MantleProvenanceChain {
    #[serde(default = "empty_string")]
    pub commit_sha: String,
    #[serde(default = "empty_string")]
    pub aterm_hash: String,
    #[serde(default = "empty_string")]
    pub nar_sha256: String,
    #[serde(default = "empty_string")]
    pub host_system_path: String,
}
