//! Tagged Git object identity admission checks.

#![allow(
    unknown_lints,
    missing_const_fn,
    no_unwrap,
    numeric_units,
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "git object identity fixtures bind exact fixed-length hex values and unwrap admitted fixtures"
)]

// r[verify onix.differential_harness.git_object_identity.tagged]
// r[verify onix.differential_harness.git_object_identity.selection]
// r[verify onix.differential_harness.git_object_identity.compatibility]
// r[verify onix.differential_harness.git_object_identity.digest_boundary]

const SHA1_REVISION: &str = "f7d782a3be46d6bb4b9792fe69a61db389ba1769";
const SHA1_OTHER: &str = "21cf28432798952d942bacc6bcee3a328faa3638";
const SHA256_REVISION: &str = "92cdb0c5293447964be053214fac403b49193ac3ec07c902576346ebaa205535";
const UPPERCASE_SHA1: &str = "F7D782A3BE46D6BB4B9792FE69A61DB389BA1769";
const ABBREVIATED_SHA1: &str = "f7d782a3";

#[test]
fn full_sha1_object_is_admitted_canonically() {
    let object = differential_execution_core::admit_git_object_id(
        differential_execution_core::GitObjectFormat::Sha1,
        SHA1_REVISION,
    )
    .expect("full lowercase sha1 must admit");
    assert_eq!(
        object.format(),
        differential_execution_core::GitObjectFormat::Sha1
    );
    assert_eq!(object.to_hex(), SHA1_REVISION);
    assert_eq!(object.as_bytes().len(), 20);
    debug_assert_eq!(object.format().hex_character_count(), 40);
}

#[test]
fn full_sha256_object_is_admitted_canonically() {
    let object = differential_execution_core::admit_git_object_id(
        differential_execution_core::GitObjectFormat::Sha256,
        SHA256_REVISION,
    )
    .expect("full lowercase sha256 must admit");
    assert_eq!(
        object.format(),
        differential_execution_core::GitObjectFormat::Sha256
    );
    assert_eq!(object.to_hex(), SHA256_REVISION);
    assert_eq!(object.as_bytes().len(), 32);
    debug_assert_eq!(object.format().hex_character_count(), 64);
}

#[test]
fn legacy_full_revision_adapter_retains_sha1_meaning() {
    let object = differential_execution_core::admit_legacy_sha1_revision(SHA1_REVISION)
        .expect("legacy full revision must retain sha1 meaning");
    assert_eq!(
        object.format(),
        differential_execution_core::GitObjectFormat::Sha1
    );
    assert_eq!(
        differential_execution_core::validate_source_selection(
            differential_execution_core::SourceSelection {
                cargo_revision: SHA1_REVISION,
                nix_revision: SHA1_REVISION,
            },
        ),
        Ok(())
    );
    assert_eq!(
        differential_execution_core::validate_source_selection(
            differential_execution_core::SourceSelection {
                cargo_revision: SHA1_REVISION,
                nix_revision: SHA1_OTHER,
            },
        ),
        Err(differential_execution_core::SourceSelectionError::RevisionMismatch)
    );
}

#[test]
fn wrong_length_uppercase_and_abbreviated_values_fail_closed() {
    assert_eq!(
        differential_execution_core::admit_git_object_id(
            differential_execution_core::GitObjectFormat::Sha1,
            ABBREVIATED_SHA1
        ),
        Err(differential_execution_core::GitObjectIdError::InvalidLength)
    );
    assert_eq!(
        differential_execution_core::admit_git_object_id(
            differential_execution_core::GitObjectFormat::Sha1,
            SHA256_REVISION
        ),
        Err(differential_execution_core::GitObjectIdError::InvalidLength)
    );
    assert_eq!(
        differential_execution_core::admit_git_object_id(
            differential_execution_core::GitObjectFormat::Sha1,
            UPPERCASE_SHA1
        ),
        Err(differential_execution_core::GitObjectIdError::NotLowercaseHex)
    );
    assert_eq!(
        differential_execution_core::admit_git_object_id(
            differential_execution_core::GitObjectFormat::Sha1,
            "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"
        ),
        Err(differential_execution_core::GitObjectIdError::NotLowercaseHex)
    );
}

#[test]
fn unknown_format_and_null_object_fail_closed() {
    assert_eq!(
        differential_execution_core::classify_format("md5"),
        Err(differential_execution_core::GitObjectIdError::UnknownFormat)
    );
    let null_sha1 = "0".repeat(40);
    assert_eq!(
        differential_execution_core::admit_git_object_id(
            differential_execution_core::GitObjectFormat::Sha1,
            &null_sha1
        ),
        Err(differential_execution_core::GitObjectIdError::NullObjectId)
    );
    let null_sha256 = "0".repeat(64);
    assert_eq!(
        differential_execution_core::admit_git_object_id(
            differential_execution_core::GitObjectFormat::Sha256,
            &null_sha256
        ),
        Err(differential_execution_core::GitObjectIdError::NullObjectId)
    );
}

#[test]
fn selection_compares_format_and_bytes() {
    let sha1 = differential_execution_core::admit_git_object_id(
        differential_execution_core::GitObjectFormat::Sha1,
        SHA1_REVISION,
    )
    .expect("sha1 admits");
    let sha256 = differential_execution_core::admit_git_object_id(
        differential_execution_core::GitObjectFormat::Sha256,
        SHA256_REVISION,
    )
    .expect("sha256 admits");
    assert_ne!(sha1, sha256);
    assert_ne!(sha1.format(), sha256.format());
    assert_eq!(
        differential_execution_core::source_selection_by_git_object_ids(
            differential_execution_core::SourceSelection {
                cargo_revision: SHA256_REVISION,
                nix_revision: SHA256_REVISION,
            },
            sha256,
            sha256,
        ),
        Ok(())
    );
    assert_eq!(
        differential_execution_core::source_selection_by_git_object_ids(
            differential_execution_core::SourceSelection {
                cargo_revision: SHA256_REVISION,
                nix_revision: SHA256_REVISION,
            },
            sha256,
            sha1,
        ),
        Err(differential_execution_core::SourceSelectionError::FormatMismatch)
    );
    // Equal text under different format tags must fail closed.
    let prefix_as_sha1 = differential_execution_core::admit_git_object_id(
        differential_execution_core::GitObjectFormat::Sha1,
        &SHA256_REVISION[..40],
    )
    .expect("40-char prefix admits as sha1");
    assert_eq!(
        differential_execution_core::source_selection_by_git_object_ids(
            differential_execution_core::SourceSelection {
                cargo_revision: &SHA256_REVISION[..40],
                nix_revision: &SHA256_REVISION[..40],
            },
            prefix_as_sha1,
            sha256,
        ),
        Err(differential_execution_core::SourceSelectionError::FormatMismatch)
    );
}

#[test]
fn git_and_blake3_domains_stay_separate() {
    // A Git SHA-1 object ID is not accepted as a BLAKE3 content identity.
    assert!(differential_execution_core::Identity::from_hex(SHA1_REVISION).is_err());
    let binding = differential_execution_core::SourceBinding {
        git: differential_execution_core::admit_git_object_id(
            differential_execution_core::GitObjectFormat::Sha1,
            SHA1_REVISION,
        )
        .expect("sha1 admits"),
        blake3: differential_execution_core::Identity::derive(
            b"differential-execution-harness.source-evidence",
            &[b"worker", SHA1_REVISION.as_bytes()],
        )
        .expect("blake3 derives"),
    };
    assert_ne!(binding.git.to_hex(), binding.blake3.to_hex());
    assert_eq!(binding.git.to_hex().len(), 40);
    assert_eq!(binding.blake3.to_hex().len(), 64);
    debug_assert_eq!(binding.git.format().label(), "sha1");
}

#[test]
fn capability_admission_does_not_claim_unsupported_formats() {
    let caps = [differential_execution_core::GitObjectFormat::Sha1];
    assert!(differential_execution_core::git_format_supported(
        &caps,
        differential_execution_core::GitObjectFormat::Sha1
    ));
    assert!(!differential_execution_core::git_format_supported(
        &caps,
        differential_execution_core::GitObjectFormat::Sha256
    ));
    // Admission itself does not require acquisition capability.
    let sha256 = differential_execution_core::admit_git_object_id(
        differential_execution_core::GitObjectFormat::Sha256,
        SHA256_REVISION,
    )
    .expect("admission is independent of adapter capability");
    let is_supported = differential_execution_core::git_format_supported(&[], sha256.format());
    assert!(!is_supported);
    debug_assert!(sha256.as_bytes().len() > 20);
}

#[test]
fn classify_and_label_round_trip() {
    assert_eq!(
        differential_execution_core::classify_format("sha1"),
        Ok(differential_execution_core::GitObjectFormat::Sha1)
    );
    assert_eq!(
        differential_execution_core::classify_format("sha256"),
        Ok(differential_execution_core::GitObjectFormat::Sha256)
    );
    assert_eq!(
        differential_execution_core::classify_format("blake3"),
        Err(differential_execution_core::GitObjectIdError::UnknownFormat)
    );
    assert_eq!(
        differential_execution_core::GitObjectFormat::Sha1.label(),
        "sha1"
    );
    assert_eq!(
        differential_execution_core::GitObjectFormat::Sha256.label(),
        "sha256"
    );
}
