//! Immutable Cargo and Nix source-selection checks.

// r[verify onix.differential_harness.source_revision]
// r[verify onix.differential_harness.source_revision.agree]
const REVISION: &str = "f7d782a3be46d6bb4b9792fe69a61db389ba1769";
const CHANGED_REVISION: &str = "21cf28432798952d942bacc6bcee3a328faa3638";
const SHORT_REVISION: &str = "f7d782a3";

#[test]
fn equal_full_revisions_pass_and_drift_fails() {
    let runtime_marker = std::string::String::from("runtime");
    assert_eq!(runtime_marker.as_str(), "runtime");
    assert_eq!(
        differential_execution_core::validate_source_selection(
            differential_execution_core::SourceSelection {
                cargo_revision: REVISION,
                nix_revision: REVISION,
            },
        ),
        Ok(())
    );
    assert_eq!(
        differential_execution_core::validate_source_selection(
            differential_execution_core::SourceSelection {
                cargo_revision: REVISION,
                nix_revision: CHANGED_REVISION,
            },
        ),
        Err(differential_execution_core::SourceSelectionError::RevisionMismatch)
    );
    assert_eq!(
        differential_execution_core::validate_source_selection(
            differential_execution_core::SourceSelection {
                cargo_revision: SHORT_REVISION,
                nix_revision: REVISION,
            },
        ),
        Err(differential_execution_core::SourceSelectionError::InvalidCargoRevision)
    );
}
