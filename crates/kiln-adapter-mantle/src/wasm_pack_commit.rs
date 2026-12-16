//! Zero-syscall WASM Operation-Pack commit execution contract
//! (`mantle.vcs.wasm-pack-recipe.v1`) and cross-architecture (`x86_64` vs
//! `aarch64`) replay parity verification.
//!
//! All WASM Operation Packs MUST be pinned by canonical `b3:<64 lowercase hex>`
//! content digests, declare the `lattice:operation-pack/operation@1.0.0`
//! interface, enforce zero syscalls, and forbid all ambient host imports.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use kiln_types::push_framed_bytes;
use serde::{Deserialize, Serialize};

use crate::commit_derivation::{BLAKE3_HEX_LEN, MAX_DERIVATION_PARENTS, is_canonical_blake3_hex};

/// Canonical schema version for zero-syscall WASM Operation-Pack commit recipes.
pub const WASM_PACK_COMMIT_SCHEMA: &str = "mantle.vcs.wasm-pack-recipe.v1";
/// Canonical WIT interface for pure zero-syscall WASM Operation Packs.
pub const WASM_PACK_OPERATION_INTERFACE: &str = "lattice:operation-pack/operation@1.0.0";
/// Domain tag separating WASM pack recipe digests.
pub const WASM_PACK_RECIPE_DOMAIN: &str = "mantle.vcs.wasm-pack-recipe.digest.v1";
/// Domain tag separating cross-architecture parity proof digests.
pub const WASM_PACK_PARITY_PROOF_DOMAIN: &str = "mantle.vcs.wasm-pack-parity.v1";
/// Required prefix for content-addressed locked BLAKE3 WASM pack references.
pub const LOCKED_B3_PREFIX: &str = "b3:";
/// Maximum number of host attestations evaluated in one cross-arch replay check.
pub const MAX_WASM_PACK_ATTESTATIONS: usize = 64;
/// Maximum UTF-8 byte length for a host identifier or import name.
pub const MAX_IDENTIFIER_BYTES: usize = 256;

/// Returns `true` iff `value` is a locked `b3:<64 lowercase hex>` BLAKE3 reference.
#[must_use]
pub fn is_locked_b3_ref(value: &str) -> bool {
    value
        .strip_prefix(LOCKED_B3_PREFIX)
        .is_some_and(is_canonical_blake3_hex)
}

/// First-class deterministic WASM Operation-Pack commit transforms.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WasmPackKind {
    /// Equality-saturation AST rewrite executed inside a locked `onix_egglog` WASM pack.
    EgglogRewrite,
    /// Algebraic Pijul residual application packaged as a locked WASM pack.
    PijulResidual,
    /// Repo-pinned Cairn specification/obligation verifier packaged as a locked WASM pack.
    CairnCheck,
}

impl WasmPackKind {
    /// Canonical snake_case tag hashed into the recipe digest.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::EgglogRewrite => "egglog_rewrite",
            Self::PijulResidual => "pijul_residual",
            Self::CairnCheck => "cairn_check",
        }
    }
}

/// Target host architecture for cross-architecture WASM replay parity verification.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WasmPackArch {
    X86_64Linux,
    Aarch64Linux,
    X86_64Darwin,
    Aarch64Darwin,
}

impl WasmPackArch {
    /// Canonical Nix/fleet system tuple string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::X86_64Linux => "x86_64-linux",
            Self::Aarch64Linux => "aarch64-linux",
            Self::X86_64Darwin => "x86_64-darwin",
            Self::Aarch64Darwin => "aarch64-darwin",
        }
    }

    /// Returns `true` if this architecture belongs to the `x86_64` family.
    #[must_use]
    pub const fn is_x86_64(self) -> bool {
        match self {
            Self::X86_64Linux | Self::X86_64Darwin => true,
            Self::Aarch64Linux | Self::Aarch64Darwin => false,
        }
    }

    /// Returns `true` if this architecture belongs to the `aarch64` family.
    #[must_use]
    pub const fn is_aarch64(self) -> bool {
        match self {
            Self::Aarch64Linux | Self::Aarch64Darwin => true,
            Self::X86_64Linux | Self::X86_64Darwin => false,
        }
    }
}

/// Fail-closed validation errors for `mantle.vcs.wasm-pack-recipe.v1` recipes
/// and cross-architecture replay attestations.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WasmPackCommitError {
    InvalidSchemaVersion {
        actual: String,
    },
    InvalidOperationInterface {
        actual: String,
    },
    UnlockedPackRef {
        pack_ref: String,
    },
    AmbientHostImportForbidden {
        import_name: String,
    },
    ZeroSyscallNotEnforced,
    InvalidDigest {
        field: String,
    },
    TooManyParents {
        count: usize,
        max: usize,
    },
    UnsortedOrDuplicateParents,
    TooManyAttestations {
        count: usize,
        max: usize,
    },
    InvalidHostId,
    DuplicateHostAttestation {
        host_id: String,
    },
    RecipeDigestMismatch {
        expected: String,
        actual: String,
    },
    PackRefMismatch {
        expected: String,
        actual: String,
    },
    ExpectedOutputTreeMismatch {
        expected: String,
        actual: String,
    },
    EncodingFailed,
}

impl fmt::Display for WasmPackCommitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSchemaVersion { actual } => write!(
                f,
                "invalid schema_version '{actual}'; expected '{WASM_PACK_COMMIT_SCHEMA}'"
            ),
            Self::InvalidOperationInterface { actual } => write!(
                f,
                "invalid operation_interface '{actual}'; expected '{WASM_PACK_OPERATION_INTERFACE}'"
            ),
            Self::UnlockedPackRef { pack_ref } => write!(
                f,
                "WASM pack ref '{pack_ref}' is not a locked b3:<64 lowercase hex> reference"
            ),
            Self::AmbientHostImportForbidden { import_name } => write!(
                f,
                "ambient host import '{import_name}' is forbidden in zero-syscall WASM packs"
            ),
            Self::ZeroSyscallNotEnforced => {
                write!(f, "zero_syscall_enforced must be true for WASM pack commits")
            }
            Self::InvalidDigest { field } => write!(
                f,
                "field '{field}' must be a canonical lowercase {BLAKE3_HEX_LEN}-hex BLAKE3 digest"
            ),
            Self::TooManyParents { count, max } => {
                write!(f, "parent_tree_ids count {count} exceeds bound {max}")
            }
            Self::UnsortedOrDuplicateParents => {
                write!(f, "parent_tree_ids must be strictly ascending and unique")
            }
            Self::TooManyAttestations { count, max } => {
                write!(f, "attestation count {count} exceeds bound {max}")
            }
            Self::InvalidHostId => write!(f, "host_id must be non-empty, ASCII, and bounded"),
            Self::DuplicateHostAttestation { host_id } => {
                write!(f, "duplicate attestation submitted for host '{host_id}'")
            }
            Self::RecipeDigestMismatch { expected, actual } => write!(
                f,
                "attestation recipe_digest '{actual}' does not match recipe '{expected}'"
            ),
            Self::PackRefMismatch { expected, actual } => write!(
                f,
                "attestation pack_ref '{actual}' does not match recipe '{expected}'"
            ),
            Self::ExpectedOutputTreeMismatch { expected, actual } => write!(
                f,
                "observed output_tree_id '{actual}' does not match expected '{expected}'"
            ),
            Self::EncodingFailed => write!(f, "failed to encode canonical WASM pack recipe framing"),
        }
    }
}

impl std::error::Error for WasmPackCommitError {}

/// Canonical `mantle.vcs.wasm-pack-recipe.v1` zero-syscall commit recipe.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WasmPackCommitRecipeV1 {
    pub schema_version: String,
    pub operation_interface: String,
    pub pack_kind: WasmPackKind,
    /// Locked content-addressed WASM Operation-Pack reference (`b3:<64 hex>`).
    pub pack_ref: String,
    /// Sorted unique parent `tree_id` digests (canonical lowercase 64-hex BLAKE3).
    pub parent_tree_ids: Vec<String>,
    /// Canonical lowercase 64-hex BLAKE3 digest of pure serialised operation inputs.
    pub inputs_digest: String,
    /// Host imports requested by the WASM module; MUST be empty for zero-syscall purity.
    pub declared_imports: Vec<String>,
    /// Explicitly attests that the runtime enforces a zero-syscall sandbox.
    pub zero_syscall_enforced: bool,
    /// Optional pinned output `tree_id` for verification against replay results.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_output_tree_id: Option<String>,
}

impl WasmPackCommitRecipeV1 {
    /// Fail-closed validation of schema, locked `b3:` reference, zero-syscall purity,
    /// import-free guarantee, and canonical parent/input digests.
    // r[impl derive.w4.wasm_commits]
    // r[impl derive.w4.wasm_egglog_pijul]
    pub fn validate(&self) -> Result<(), WasmPackCommitError> {
        if self.schema_version != WASM_PACK_COMMIT_SCHEMA {
            return Err(WasmPackCommitError::InvalidSchemaVersion {
                actual: self.schema_version.clone(),
            });
        }
        if self.operation_interface != WASM_PACK_OPERATION_INTERFACE {
            return Err(WasmPackCommitError::InvalidOperationInterface {
                actual: self.operation_interface.clone(),
            });
        }
        if !is_locked_b3_ref(&self.pack_ref) {
            return Err(WasmPackCommitError::UnlockedPackRef {
                pack_ref: self.pack_ref.clone(),
            });
        }
        if !self.zero_syscall_enforced {
            return Err(WasmPackCommitError::ZeroSyscallNotEnforced);
        }
        if let Some(import_name) = self.declared_imports.first() {
            return Err(WasmPackCommitError::AmbientHostImportForbidden {
                import_name: import_name.clone(),
            });
        }
        validate_parent_tree_ids(&self.parent_tree_ids)?;
        validate_digest(&self.inputs_digest, "inputs_digest")?;
        if let Some(expected) = &self.expected_output_tree_id {
            validate_digest(expected, "expected_output_tree_id")?;
        }
        Ok(())
    }

    /// Computes the deterministic domain-separated BLAKE3 digest of this validated recipe.
    // r[impl derive.w4.wasm_commits]
    pub fn compute_recipe_digest(&self) -> Result<String, WasmPackCommitError> {
        self.validate()?;
        let parent_count = u32::try_from(self.parent_tree_ids.len())
            .map_err(|_| WasmPackCommitError::EncodingFailed)?;
        let mut framed = Vec::new();
        push_framed_bytes(&mut framed, WASM_PACK_RECIPE_DOMAIN.as_bytes(), "domain")
            .map_err(|_| WasmPackCommitError::EncodingFailed)?;
        push_framed_bytes(&mut framed, self.schema_version.as_bytes(), "schema")
            .map_err(|_| WasmPackCommitError::EncodingFailed)?;
        push_framed_bytes(
            &mut framed,
            self.operation_interface.as_bytes(),
            "operation_interface",
        )
        .map_err(|_| WasmPackCommitError::EncodingFailed)?;
        push_framed_bytes(&mut framed, self.pack_kind.as_str().as_bytes(), "pack_kind")
            .map_err(|_| WasmPackCommitError::EncodingFailed)?;
        push_framed_bytes(&mut framed, self.pack_ref.as_bytes(), "pack_ref")
            .map_err(|_| WasmPackCommitError::EncodingFailed)?;
        framed.extend_from_slice(&parent_count.to_le_bytes());
        for parent in &self.parent_tree_ids {
            push_framed_bytes(&mut framed, parent.as_bytes(), "parent_tree_id")
                .map_err(|_| WasmPackCommitError::EncodingFailed)?;
        }
        push_framed_bytes(&mut framed, self.inputs_digest.as_bytes(), "inputs_digest")
            .map_err(|_| WasmPackCommitError::EncodingFailed)?;
        framed.push(u8::from(self.zero_syscall_enforced));
        if let Some(expected) = &self.expected_output_tree_id {
            framed.push(1);
            push_framed_bytes(&mut framed, expected.as_bytes(), "expected_output_tree_id")
                .map_err(|_| WasmPackCommitError::EncodingFailed)?;
        } else {
            framed.push(0);
        }
        Ok(blake3::hash(&framed).to_hex().to_string())
    }
}

/// Execution attestation emitted by one fleet host running a locked WASM Operation Pack.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WasmPackExecutionAttestation {
    pub host_id: String,
    pub arch: WasmPackArch,
    pub recipe_digest: String,
    pub pack_ref: String,
    pub output_tree_id: String,
    pub execution_receipt_digest: String,
}

impl WasmPackExecutionAttestation {
    fn validate(&self) -> Result<(), WasmPackCommitError> {
        if self.host_id.is_empty()
            || self.host_id.len() > MAX_IDENTIFIER_BYTES
            || !self
                .host_id
                .bytes()
                .all(|byte| byte.is_ascii_graphic() && !byte.is_ascii_whitespace())
        {
            return Err(WasmPackCommitError::InvalidHostId);
        }
        if !is_locked_b3_ref(&self.pack_ref) {
            return Err(WasmPackCommitError::UnlockedPackRef {
                pack_ref: self.pack_ref.clone(),
            });
        }
        validate_digest(&self.recipe_digest, "attestation.recipe_digest")?;
        validate_digest(&self.output_tree_id, "attestation.output_tree_id")?;
        validate_digest(
            &self.execution_receipt_digest,
            "attestation.execution_receipt_digest",
        )?;
        Ok(())
    }
}

/// Closed-world verdict of cross-architecture (`x86_64` vs `aarch64`) WASM
/// Operation-Pack replay verification.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CrossArchReplayVerdict {
    /// At least one `x86_64` host and one `aarch64` host produced byte-identical
    /// `output_tree_id` digests for the validated zero-syscall WASM pack recipe.
    VerifiedCrossArchParity {
        recipe_digest: String,
        agreed_output_tree_id: String,
        architectures: Vec<WasmPackArch>,
        hosts: Vec<String>,
        parity_proof_digest: String,
    },
    /// Two or more hosts produced different `output_tree_id` digests for the same recipe.
    OutputDivergence {
        recipe_digest: String,
        observed_outputs_by_host: BTreeMap<String, String>,
    },
    /// Attestations agreed but did not cover both `x86_64` and `aarch64`.
    InsufficientArchCoverage {
        recipe_digest: String,
        observed_architectures: Vec<WasmPackArch>,
    },
    /// Recipe itself failed zero-syscall, locked `b3:`, or import-free validation.
    RejectedRecipe { reason: WasmPackCommitError },
    /// An individual host attestation failed validation or recipe binding.
    RejectedAttestation {
        host_id: String,
        reason: WasmPackCommitError,
    },
}

impl CrossArchReplayVerdict {
    /// Returns `true` iff cross-architecture byte-identical parity was proven.
    #[must_use]
    pub const fn is_verified(&self) -> bool {
        match self {
            Self::VerifiedCrossArchParity { .. } => true,
            Self::OutputDivergence { .. }
            | Self::InsufficientArchCoverage { .. }
            | Self::RejectedRecipe { .. }
            | Self::RejectedAttestation { .. } => false,
        }
    }
}

/// Verifies a `mantle.vcs.wasm-pack-recipe.v1` commit across host attestations,
/// proving zero-syscall locked `b3:` validity and byte-identical `x86_64`/`aarch64`
/// output-digest parity.
// r[impl derive.w4.wasm_commits]
// r[impl derive.w4.wasm_egglog_pijul]
#[must_use]
pub fn verify_wasm_pack_commit_replay(
    recipe: &WasmPackCommitRecipeV1,
    attestations: &[WasmPackExecutionAttestation],
) -> CrossArchReplayVerdict {
    let recipe_digest = match recipe.compute_recipe_digest() {
        Ok(digest) => digest,
        Err(reason) => return CrossArchReplayVerdict::RejectedRecipe { reason },
    };

    if attestations.len() > MAX_WASM_PACK_ATTESTATIONS {
        return CrossArchReplayVerdict::RejectedRecipe {
            reason: WasmPackCommitError::TooManyAttestations {
                count: attestations.len(),
                max: MAX_WASM_PACK_ATTESTATIONS,
            },
        };
    }

    let mut seen_hosts: BTreeSet<String> = BTreeSet::new();
    let mut observed_outputs_by_host: BTreeMap<String, String> = BTreeMap::new();
    let mut distinct_outputs: BTreeSet<String> = BTreeSet::new();
    let mut observed_archs: BTreeSet<WasmPackArch> = BTreeSet::new();
    let mut canonical_attestations: BTreeMap<String, &WasmPackExecutionAttestation> =
        BTreeMap::new();

    for attestation in attestations {
        if let Err(reason) = attestation.validate() {
            return CrossArchReplayVerdict::RejectedAttestation {
                host_id: attestation.host_id.clone(),
                reason,
            };
        }
        if !seen_hosts.insert(attestation.host_id.clone()) {
            return CrossArchReplayVerdict::RejectedAttestation {
                host_id: attestation.host_id.clone(),
                reason: WasmPackCommitError::DuplicateHostAttestation {
                    host_id: attestation.host_id.clone(),
                },
            };
        }
        if attestation.recipe_digest != recipe_digest {
            return CrossArchReplayVerdict::RejectedAttestation {
                host_id: attestation.host_id.clone(),
                reason: WasmPackCommitError::RecipeDigestMismatch {
                    expected: recipe_digest,
                    actual: attestation.recipe_digest.clone(),
                },
            };
        }
        if attestation.pack_ref != recipe.pack_ref {
            return CrossArchReplayVerdict::RejectedAttestation {
                host_id: attestation.host_id.clone(),
                reason: WasmPackCommitError::PackRefMismatch {
                    expected: recipe.pack_ref.clone(),
                    actual: attestation.pack_ref.clone(),
                },
            };
        }
        if let Some(expected_out) = &recipe.expected_output_tree_id
            && &attestation.output_tree_id != expected_out
        {
            return CrossArchReplayVerdict::RejectedAttestation {
                host_id: attestation.host_id.clone(),
                reason: WasmPackCommitError::ExpectedOutputTreeMismatch {
                    expected: expected_out.clone(),
                    actual: attestation.output_tree_id.clone(),
                },
            };
        }

        observed_outputs_by_host.insert(
            attestation.host_id.clone(),
            attestation.output_tree_id.clone(),
        );
        distinct_outputs.insert(attestation.output_tree_id.clone());
        observed_archs.insert(attestation.arch);
        canonical_attestations.insert(attestation.host_id.clone(), attestation);
    }

    if distinct_outputs.len() > 1 {
        return CrossArchReplayVerdict::OutputDivergence {
            recipe_digest,
            observed_outputs_by_host,
        };
    }

    let has_x86_64 = observed_archs.iter().copied().any(WasmPackArch::is_x86_64);
    let has_aarch64 = observed_archs.iter().copied().any(WasmPackArch::is_aarch64);
    if !has_x86_64 || !has_aarch64 {
        return CrossArchReplayVerdict::InsufficientArchCoverage {
            recipe_digest,
            observed_architectures: observed_archs.into_iter().collect(),
        };
    }

    let Some(agreed_output_tree_id) = distinct_outputs.into_iter().next() else {
        return CrossArchReplayVerdict::InsufficientArchCoverage {
            recipe_digest,
            observed_architectures: observed_archs.into_iter().collect(),
        };
    };

    let parity_proof_digest = compute_parity_proof_digest(
        &recipe_digest,
        &recipe.pack_ref,
        &agreed_output_tree_id,
        &canonical_attestations,
    );

    CrossArchReplayVerdict::VerifiedCrossArchParity {
        recipe_digest,
        agreed_output_tree_id,
        architectures: observed_archs.into_iter().collect(),
        hosts: canonical_attestations.into_keys().collect(),
        parity_proof_digest,
    }
}

fn compute_parity_proof_digest(
    recipe_digest: &str,
    pack_ref: &str,
    agreed_output_tree_id: &str,
    attestations: &BTreeMap<String, &WasmPackExecutionAttestation>,
) -> String {
    let mut hasher = blake3::Hasher::new();
    for field in [
        WASM_PACK_PARITY_PROOF_DOMAIN,
        recipe_digest,
        pack_ref,
        agreed_output_tree_id,
    ] {
        kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, field.as_bytes());
    }
    for (host_id, att) in attestations {
        kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, host_id.as_bytes());
        kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, att.arch.as_str().as_bytes());
        kiln_ci_core::preview::update_len_prefixed_le(
            &mut hasher,
            att.execution_receipt_digest.as_bytes(),
        );
    }
    hasher.finalize().to_hex().to_string()
}

fn validate_digest(value: &str, field: &'static str) -> Result<(), WasmPackCommitError> {
    if !is_canonical_blake3_hex(value) {
        return Err(WasmPackCommitError::InvalidDigest {
            field: field.to_owned(),
        });
    }
    Ok(())
}

fn validate_parent_tree_ids(parents: &[String]) -> Result<(), WasmPackCommitError> {
    if parents.len() > MAX_DERIVATION_PARENTS {
        return Err(WasmPackCommitError::TooManyParents {
            count: parents.len(),
            max: MAX_DERIVATION_PARENTS,
        });
    }
    let mut previous: Option<&str> = None;
    for parent in parents {
        validate_digest(parent, "parent_tree_ids")?;
        if let Some(prev) = previous
            && prev >= parent.as_str()
        {
            return Err(WasmPackCommitError::UnsortedOrDuplicateParents);
        }
        previous = Some(parent.as_str());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex64(ch: char) -> String {
        std::iter::repeat_n(ch, BLAKE3_HEX_LEN).collect()
    }

    fn b3_ref(ch: char) -> String {
        format!("{LOCKED_B3_PREFIX}{}", hex64(ch))
    }

    fn sample_recipe(kind: WasmPackKind) -> WasmPackCommitRecipeV1 {
        WasmPackCommitRecipeV1 {
            schema_version: WASM_PACK_COMMIT_SCHEMA.to_owned(),
            operation_interface: WASM_PACK_OPERATION_INTERFACE.to_owned(),
            pack_kind: kind,
            pack_ref: b3_ref('1'),
            parent_tree_ids: vec![hex64('a'), hex64('b')],
            inputs_digest: hex64('2'),
            declared_imports: Vec::new(),
            zero_syscall_enforced: true,
            expected_output_tree_id: Some(hex64('f')),
        }
    }

    fn make_attestation(
        host_id: &str,
        arch: WasmPackArch,
        recipe: &WasmPackCommitRecipeV1,
        output_tree_id: String,
        receipt_char: char,
    ) -> WasmPackExecutionAttestation {
        let recipe_digest = match recipe.compute_recipe_digest() {
            Ok(d) => d,
            Err(err) => {
                assert!(err.to_string().is_empty(), "unexpected recipe error: {err}");
                String::new()
            }
        };
        WasmPackExecutionAttestation {
            host_id: host_id.to_owned(),
            arch,
            recipe_digest,
            pack_ref: recipe.pack_ref.clone(),
            output_tree_id,
            execution_receipt_digest: hex64(receipt_char),
        }
    }

    #[test]
    fn verifies_x86_64_and_aarch64_parity_for_all_pack_kinds() {
        for kind in [
            WasmPackKind::EgglogRewrite,
            WasmPackKind::PijulResidual,
            WasmPackKind::CairnCheck,
        ] {
            let recipe = sample_recipe(kind);
            let att_x86 = make_attestation(
                "aspen3",
                WasmPackArch::X86_64Linux,
                &recipe,
                hex64('f'),
                '7',
            );
            let att_arm = make_attestation(
                "britton-mac-pro",
                WasmPackArch::Aarch64Linux,
                &recipe,
                hex64('f'),
                '8',
            );

            let verdict_ab = verify_wasm_pack_commit_replay(&recipe, &[att_x86.clone(), att_arm.clone()]);
            let verdict_ba = verify_wasm_pack_commit_replay(&recipe, &[att_arm, att_x86]);

            assert!(verdict_ab.is_verified());
            assert_eq!(verdict_ab, verdict_ba);
            if let CrossArchReplayVerdict::VerifiedCrossArchParity {
                agreed_output_tree_id,
                architectures,
                hosts,
                parity_proof_digest,
                ..
            } = verdict_ab
            {
                assert_eq!(agreed_output_tree_id, hex64('f'));
                assert_eq!(
                    architectures,
                    vec![WasmPackArch::X86_64Linux, WasmPackArch::Aarch64Linux]
                );
                assert_eq!(hosts, vec!["aspen3".to_owned(), "britton-mac-pro".to_owned()]);
                assert!(is_canonical_blake3_hex(&parity_proof_digest));
            }
        }
    }

    #[test]
    fn fails_closed_on_unlocked_pack_ref() {
        for bad_ref in [
            hex64('1'),
            format!("b3:{}", hex64('A')),
            "b3:deadbeef".to_owned(),
            "oci://ghcr.io/onix/egglog:latest".to_owned(),
            "/nix/store/abc-egglog.wasm".to_owned(),
        ] {
            let mut recipe = sample_recipe(WasmPackKind::EgglogRewrite);
            recipe.pack_ref = bad_ref.clone();
            let verdict = verify_wasm_pack_commit_replay(&recipe, &[]);
            assert_eq!(
                verdict,
                CrossArchReplayVerdict::RejectedRecipe {
                    reason: WasmPackCommitError::UnlockedPackRef { pack_ref: bad_ref }
                }
            );
        }
    }

    #[test]
    fn fails_closed_on_ambient_host_imports_and_unisolated_syscalls() {
        let mut with_import = sample_recipe(WasmPackKind::PijulResidual);
        with_import
            .declared_imports
            .push("wasi:filesystem/types@0.2.0".to_owned());
        assert_eq!(
            verify_wasm_pack_commit_replay(&with_import, &[]),
            CrossArchReplayVerdict::RejectedRecipe {
                reason: WasmPackCommitError::AmbientHostImportForbidden {
                    import_name: "wasi:filesystem/types@0.2.0".to_owned(),
                }
            }
        );

        let mut with_syscalls = sample_recipe(WasmPackKind::CairnCheck);
        with_syscalls.zero_syscall_enforced = false;
        assert_eq!(
            verify_wasm_pack_commit_replay(&with_syscalls, &[]),
            CrossArchReplayVerdict::RejectedRecipe {
                reason: WasmPackCommitError::ZeroSyscallNotEnforced,
            }
        );
    }

    #[test]
    fn detects_cross_arch_output_divergence_and_insufficient_arch_coverage() {
        let mut recipe = sample_recipe(WasmPackKind::EgglogRewrite);
        recipe.expected_output_tree_id = None;

        let att_x86 = make_attestation(
            "aspen3",
            WasmPackArch::X86_64Linux,
            &recipe,
            hex64('d'),
            '3',
        );
        let att_arm_divergent = make_attestation(
            "britton-mac-pro",
            WasmPackArch::Aarch64Linux,
            &recipe,
            hex64('e'),
            '4',
        );
        let divergent = verify_wasm_pack_commit_replay(&recipe, &[att_x86.clone(), att_arm_divergent]);
        assert!(!divergent.is_verified());
        assert!(matches!(
            divergent,
            CrossArchReplayVerdict::OutputDivergence { .. }
        ));

        let att_x86_second = make_attestation(
            "britton-desktop",
            WasmPackArch::X86_64Linux,
            &recipe,
            hex64('d'),
            '5',
        );
        let single_arch = verify_wasm_pack_commit_replay(&recipe, &[att_x86, att_x86_second]);
        assert!(!single_arch.is_verified());
        assert!(matches!(
            single_arch,
            CrossArchReplayVerdict::InsufficientArchCoverage { .. }
        ));
    }
}
