//! Pure causal diff comparing two Mantle derivations/receipts to explain why
//! a build missed cache, with deterministic BLAKE3 digest and bounded output.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use kiln_core::types::ContentId;
use serde::{Deserialize, Serialize};

/// Maximum number of causal diff entries emitted in one [`CacheMissCausalDiff`].
pub const MAX_CAUSAL_DIFF_ENTRIES: usize = 256;
/// Maximum number of entries per map inside a [`DerivationFingerprint`].
pub const MAX_FINGERPRINT_MAP_ENTRIES: usize = 1024;

const CAUSAL_DIFF_DOMAIN: &str = "kiln.mantle.cache-miss-causal-diff.v1";

/// Canonical, ordered fingerprint of a Mantle derivation or build receipt.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DerivationFingerprint {
    pub derivation_id: ContentId,
    pub store_prefix: String,
    pub builder: String,
    pub input_derivations: BTreeMap<String, ContentId>,
    pub env_vars: BTreeMap<String, String>,
    pub targets: BTreeMap<String, ContentId>,
    pub output_hashes: BTreeMap<String, ContentId>,
}

/// Typed root-cause entry explaining one divergence between two derivations.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CausalDiffEntry {
    StorePrefixChanged {
        baseline: String,
        candidate: String,
    },
    InputDerivationChanged {
        input_name: String,
        baseline: Option<ContentId>,
        candidate: Option<ContentId>,
    },
    EnvVarChanged {
        key: String,
        baseline: Option<String>,
        candidate: Option<String>,
    },
    BuilderChanged {
        baseline: String,
        candidate: String,
    },
    TargetAdded {
        target: String,
        digest: ContentId,
    },
    TargetRemoved {
        target: String,
        digest: ContentId,
    },
    OutputHashDiverged {
        output_name: String,
        baseline: Option<ContentId>,
        candidate: Option<ContentId>,
    },
}

/// Typed validation error for [`CacheMissCausalDiff::compute`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CausalDiffError {
    TooManyInputs { side: DiffSide, count: usize, max: usize },
    TooManyEnvVars { side: DiffSide, count: usize, max: usize },
    TooManyTargets { side: DiffSide, count: usize, max: usize },
    TooManyOutputs { side: DiffSide, count: usize, max: usize },
}

/// Identifies which side of a causal diff exceeded a structural bound.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffSide {
    Baseline,
    Candidate,
}

impl DiffSide {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Baseline => "baseline",
            Self::Candidate => "candidate",
        }
    }
}

impl fmt::Display for CausalDiffError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooManyInputs { side, count, max } => write!(
                f,
                "{} fingerprint input_derivations count {count} exceeds bound {max}",
                side.as_str()
            ),
            Self::TooManyEnvVars { side, count, max } => write!(
                f,
                "{} fingerprint env_vars count {count} exceeds bound {max}",
                side.as_str()
            ),
            Self::TooManyTargets { side, count, max } => write!(
                f,
                "{} fingerprint targets count {count} exceeds bound {max}",
                side.as_str()
            ),
            Self::TooManyOutputs { side, count, max } => write!(
                f,
                "{} fingerprint output_hashes count {count} exceeds bound {max}",
                side.as_str()
            ),
        }
    }
}

impl std::error::Error for CausalDiffError {}

/// Bounded, deterministic explanation of why `candidate` missed cache relative
/// to `baseline`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CacheMissCausalDiff {
    pub baseline_derivation_id: ContentId,
    pub candidate_derivation_id: ContentId,
    pub entries: Vec<CausalDiffEntry>,
    pub total_diff_count: usize,
    pub truncated_count: usize,
    pub diff_digest: ContentId,
}

impl CacheMissCausalDiff {
    /// Computes the deterministic causal diff between `baseline` and `candidate`.
    pub fn compute(
        baseline: &DerivationFingerprint,
        candidate: &DerivationFingerprint,
    ) -> Result<Self, CausalDiffError> {
        validate_fingerprint(baseline, DiffSide::Baseline)?;
        validate_fingerprint(candidate, DiffSide::Candidate)?;

        let mut collector = BoundedDiffCollector::new(MAX_CAUSAL_DIFF_ENTRIES);

        if baseline.store_prefix != candidate.store_prefix {
            collector.push(CausalDiffEntry::StorePrefixChanged {
                baseline: baseline.store_prefix.clone(),
                candidate: candidate.store_prefix.clone(),
            });
        }

        if baseline.builder != candidate.builder {
            collector.push(CausalDiffEntry::BuilderChanged {
                baseline: baseline.builder.clone(),
                candidate: candidate.builder.clone(),
            });
        }

        let input_keys: BTreeSet<&String> = baseline
            .input_derivations
            .keys()
            .chain(candidate.input_derivations.keys())
            .collect();
        for key in input_keys {
            let base_val = baseline.input_derivations.get(key);
            let cand_val = candidate.input_derivations.get(key);
            if base_val != cand_val {
                collector.push(CausalDiffEntry::InputDerivationChanged {
                    input_name: key.clone(),
                    baseline: base_val.cloned(),
                    candidate: cand_val.cloned(),
                });
            }
        }

        let env_keys: BTreeSet<&String> = baseline
            .env_vars
            .keys()
            .chain(candidate.env_vars.keys())
            .collect();
        for key in env_keys {
            let base_val = baseline.env_vars.get(key);
            let cand_val = candidate.env_vars.get(key);
            if base_val != cand_val {
                collector.push(CausalDiffEntry::EnvVarChanged {
                    key: key.clone(),
                    baseline: base_val.cloned(),
                    candidate: cand_val.cloned(),
                });
            }
        }

        let target_keys: BTreeSet<&String> = baseline
            .targets
            .keys()
            .chain(candidate.targets.keys())
            .collect();
        for key in target_keys {
            match (baseline.targets.get(key), candidate.targets.get(key)) {
                (None, Some(digest)) => collector.push(CausalDiffEntry::TargetAdded {
                    target: key.clone(),
                    digest: digest.clone(),
                }),
                (Some(digest), None) => collector.push(CausalDiffEntry::TargetRemoved {
                    target: key.clone(),
                    digest: digest.clone(),
                }),
                (Some(base_digest), Some(cand_digest)) if base_digest != cand_digest => {
                    collector.push(CausalDiffEntry::TargetRemoved {
                        target: key.clone(),
                        digest: base_digest.clone(),
                    });
                    collector.push(CausalDiffEntry::TargetAdded {
                        target: key.clone(),
                        digest: cand_digest.clone(),
                    });
                }
                (Some(_), Some(_)) | (None, None) => {}
            }
        }

        let output_keys: BTreeSet<&String> = baseline
            .output_hashes
            .keys()
            .chain(candidate.output_hashes.keys())
            .collect();
        for key in output_keys {
            let base_val = baseline.output_hashes.get(key);
            let cand_val = candidate.output_hashes.get(key);
            if base_val != cand_val {
                collector.push(CausalDiffEntry::OutputHashDiverged {
                    output_name: key.clone(),
                    baseline: base_val.cloned(),
                    candidate: cand_val.cloned(),
                });
            }
        }

        let diff_digest = compute_diff_digest(
            &baseline.derivation_id,
            &candidate.derivation_id,
            &collector.entries,
            collector.total_diff_count,
            collector.truncated_count,
        );

        Ok(Self {
            baseline_derivation_id: baseline.derivation_id.clone(),
            candidate_derivation_id: candidate.derivation_id.clone(),
            entries: collector.entries,
            total_diff_count: collector.total_diff_count,
            truncated_count: collector.truncated_count,
            diff_digest,
        })
    }

    #[must_use]
    pub fn is_identical(&self) -> bool {
        self.total_diff_count == 0
    }
}

struct BoundedDiffCollector {
    max_entries: usize,
    entries: Vec<CausalDiffEntry>,
    total_diff_count: usize,
    truncated_count: usize,
}

impl BoundedDiffCollector {
    fn new(max_entries: usize) -> Self {
        Self {
            max_entries,
            entries: Vec::new(),
            total_diff_count: 0,
            truncated_count: 0,
        }
    }

    fn push(&mut self, entry: CausalDiffEntry) {
        self.total_diff_count = self.total_diff_count.saturating_add(1);
        if self.entries.len() < self.max_entries {
            self.entries.push(entry);
        } else {
            self.truncated_count = self.truncated_count.saturating_add(1);
        }
    }
}

fn validate_fingerprint(
    fingerprint: &DerivationFingerprint,
    side: DiffSide,
) -> Result<(), CausalDiffError> {
    if fingerprint.input_derivations.len() > MAX_FINGERPRINT_MAP_ENTRIES {
        return Err(CausalDiffError::TooManyInputs {
            side,
            count: fingerprint.input_derivations.len(),
            max: MAX_FINGERPRINT_MAP_ENTRIES,
        });
    }
    if fingerprint.env_vars.len() > MAX_FINGERPRINT_MAP_ENTRIES {
        return Err(CausalDiffError::TooManyEnvVars {
            side,
            count: fingerprint.env_vars.len(),
            max: MAX_FINGERPRINT_MAP_ENTRIES,
        });
    }
    if fingerprint.targets.len() > MAX_FINGERPRINT_MAP_ENTRIES {
        return Err(CausalDiffError::TooManyTargets {
            side,
            count: fingerprint.targets.len(),
            max: MAX_FINGERPRINT_MAP_ENTRIES,
        });
    }
    if fingerprint.output_hashes.len() > MAX_FINGERPRINT_MAP_ENTRIES {
        return Err(CausalDiffError::TooManyOutputs {
            side,
            count: fingerprint.output_hashes.len(),
            max: MAX_FINGERPRINT_MAP_ENTRIES,
        });
    }
    Ok(())
}

fn update_opt_str(hasher: &mut blake3::Hasher, value: Option<&str>) {
    match value {
        Some(text) => {
            hasher.update(&[1]);
            hasher.update(&(text.len() as u64).to_le_bytes());
            hasher.update(text.as_bytes());
        }
        None => {
            hasher.update(&[0]);
        }
    }
}

fn update_str(hasher: &mut blake3::Hasher, value: &str) {
    hasher.update(&(value.len() as u64).to_le_bytes());
    hasher.update(value.as_bytes());
}

fn compute_diff_digest(
    baseline_id: &ContentId,
    candidate_id: &ContentId,
    entries: &[CausalDiffEntry],
    total_diff_count: usize,
    truncated_count: usize,
) -> ContentId {
    let mut hasher = blake3::Hasher::new();
    hasher.update(CAUSAL_DIFF_DOMAIN.as_bytes());
    hasher.update(&[0]);
    update_str(&mut hasher, baseline_id.as_str());
    update_str(&mut hasher, candidate_id.as_str());
    hasher.update(&(total_diff_count as u64).to_le_bytes());
    hasher.update(&(truncated_count as u64).to_le_bytes());

    for entry in entries {
        match entry {
            CausalDiffEntry::StorePrefixChanged {
                baseline,
                candidate,
            } => {
                hasher.update(&[1]);
                update_str(&mut hasher, baseline);
                update_str(&mut hasher, candidate);
            }
            CausalDiffEntry::InputDerivationChanged {
                input_name,
                baseline,
                candidate,
            } => {
                hasher.update(&[2]);
                update_str(&mut hasher, input_name);
                update_opt_str(&mut hasher, baseline.as_ref().map(ContentId::as_str));
                update_opt_str(&mut hasher, candidate.as_ref().map(ContentId::as_str));
            }
            CausalDiffEntry::EnvVarChanged {
                key,
                baseline,
                candidate,
            } => {
                hasher.update(&[3]);
                update_str(&mut hasher, key);
                update_opt_str(&mut hasher, baseline.as_deref());
                update_opt_str(&mut hasher, candidate.as_deref());
            }
            CausalDiffEntry::BuilderChanged {
                baseline,
                candidate,
            } => {
                hasher.update(&[4]);
                update_str(&mut hasher, baseline);
                update_str(&mut hasher, candidate);
            }
            CausalDiffEntry::TargetAdded { target, digest } => {
                hasher.update(&[5]);
                update_str(&mut hasher, target);
                update_str(&mut hasher, digest.as_str());
            }
            CausalDiffEntry::TargetRemoved { target, digest } => {
                hasher.update(&[6]);
                update_str(&mut hasher, target);
                update_str(&mut hasher, digest.as_str());
            }
            CausalDiffEntry::OutputHashDiverged {
                output_name,
                baseline,
                candidate,
            } => {
                hasher.update(&[7]);
                update_str(&mut hasher, output_name);
                update_opt_str(&mut hasher, baseline.as_ref().map(ContentId::as_str));
                update_opt_str(&mut hasher, candidate.as_ref().map(ContentId::as_str));
            }
        }
    }

    let hex = hasher.finalize().to_hex().to_string();
    ContentId::from_blake3_hex(hex).unwrap_or_else(|_| baseline_id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cid(ch: char) -> ContentId {
        ContentId::from_blake3_hex(ch.to_string().repeat(64)).unwrap_or_else(|_| unreachable!())
    }

    fn base_fingerprint() -> DerivationFingerprint {
        DerivationFingerprint {
            derivation_id: cid('1'),
            store_prefix: "/nix/store".to_owned(),
            builder: "/nix/store/aaa-bash/bin/bash".to_owned(),
            input_derivations: BTreeMap::from([("rustc".to_owned(), cid('a'))]),
            env_vars: BTreeMap::from([("CARGO_PROFILE".to_owned(), "release".to_owned())]),
            targets: BTreeMap::from([("kiln-cli".to_owned(), cid('b'))]),
            output_hashes: BTreeMap::from([("out".to_owned(), cid('c'))]),
        }
    }

    #[test]
    fn identical_fingerprints_produce_empty_diff_and_deterministic_digest() {
        let fp = base_fingerprint();
        let Ok(first) = CacheMissCausalDiff::compute(&fp, &fp) else {
            unreachable!("identical diff must succeed");
        };
        let Ok(second) = CacheMissCausalDiff::compute(&fp, &fp) else {
            unreachable!("identical diff replay must succeed");
        };
        assert!(first.is_identical());
        assert!(first.entries.is_empty());
        assert_eq!(first.truncated_count, 0);
        assert_eq!(first.diff_digest, second.diff_digest);
    }

    #[test]
    fn detects_all_causal_diff_variants() {
        let base = base_fingerprint();
        let mut cand = base.clone();
        cand.derivation_id = cid('2');
        cand.store_prefix = "/mantle/store".to_owned();
        cand.builder = "/mantle/store/bbb-bash/bin/bash".to_owned();
        cand.input_derivations.insert("rustc".to_owned(), cid('d'));
        cand.env_vars
            .insert("CARGO_PROFILE".to_owned(), "dev".to_owned());
        cand.targets.remove("kiln-cli");
        cand.targets.insert("kiln-fleet".to_owned(), cid('e'));
        cand.output_hashes.insert("out".to_owned(), cid('f'));

        let Ok(diff) = CacheMissCausalDiff::compute(&base, &cand) else {
            unreachable!("causal diff must succeed");
        };
        assert!(!diff.is_identical());
        assert_eq!(diff.truncated_count, 0);
        assert_eq!(diff.entries.len(), 7);
        assert_eq!(
            diff.entries,
            vec![
                CausalDiffEntry::StorePrefixChanged {
                    baseline: "/nix/store".to_owned(),
                    candidate: "/mantle/store".to_owned(),
                },
                CausalDiffEntry::BuilderChanged {
                    baseline: "/nix/store/aaa-bash/bin/bash".to_owned(),
                    candidate: "/mantle/store/bbb-bash/bin/bash".to_owned(),
                },
                CausalDiffEntry::InputDerivationChanged {
                    input_name: "rustc".to_owned(),
                    baseline: Some(cid('a')),
                    candidate: Some(cid('d')),
                },
                CausalDiffEntry::EnvVarChanged {
                    key: "CARGO_PROFILE".to_owned(),
                    baseline: Some("release".to_owned()),
                    candidate: Some("dev".to_owned()),
                },
                CausalDiffEntry::TargetRemoved {
                    target: "kiln-cli".to_owned(),
                    digest: cid('b'),
                },
                CausalDiffEntry::TargetAdded {
                    target: "kiln-fleet".to_owned(),
                    digest: cid('e'),
                },
                CausalDiffEntry::OutputHashDiverged {
                    output_name: "out".to_owned(),
                    baseline: Some(cid('c')),
                    candidate: Some(cid('f')),
                },
            ]
        );
    }

    #[test]
    fn truncates_entries_at_max_causal_diff_entries() {
        let mut base = base_fingerprint();
        let mut cand = base_fingerprint();
        cand.derivation_id = cid('9');
        base.env_vars.clear();
        cand.env_vars.clear();

        let total_changes = MAX_CAUSAL_DIFF_ENTRIES + 15;
        for i in 0..total_changes {
            let key = format!("VAR_{i:04}");
            base.env_vars.insert(key.clone(), "0".to_owned());
            cand.env_vars.insert(key, "1".to_owned());
        }

        let Ok(diff) = CacheMissCausalDiff::compute(&base, &cand) else {
            unreachable!("bounded truncation must succeed");
        };
        assert_eq!(diff.entries.len(), MAX_CAUSAL_DIFF_ENTRIES);
        assert_eq!(diff.total_diff_count, total_changes);
        assert_eq!(diff.truncated_count, 15);
    }

    #[test]
    fn rejects_over_bound_fingerprint_maps() {
        let base = base_fingerprint();
        let mut cand = base_fingerprint();
        cand.env_vars.clear();
        for i in 0..=MAX_FINGERPRINT_MAP_ENTRIES {
            cand.env_vars.insert(format!("K_{i:04}"), "v".to_owned());
        }
        assert_eq!(
            CacheMissCausalDiff::compute(&base, &cand),
            Err(CausalDiffError::TooManyEnvVars {
                side: DiffSide::Candidate,
                count: MAX_FINGERPRINT_MAP_ENTRIES + 1,
                max: MAX_FINGERPRINT_MAP_ENTRIES,
            })
        );
    }
}
