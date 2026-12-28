//! Automated Rust-to-model correspondence verifier for `verification/vermilion/*.lean`.
//!
//! Ensures the machine-checked Lean 4 models stay synchronized with
//! `kiln-fleet-core` constants, enum variants, and proof completeness (zero
//! `sorry` / `axiom` declarations), failing closed on any drift.
// r[impl kiln.eco.assurance.vermilion]
// r[impl kiln.eco.assurance.vermilion.claims]
// r[impl kiln.eco.assurance.vermilion.fdb_finalizers]
// r[impl kiln.eco.assurance.vermilion.drift]

use std::path::{Path, PathBuf};

use kiln_fleet_core::finalizers::{FinalizerKey, MAX_FINALIZER_ATTEMPTS};
use kiln_fleet_core::watch::MAX_WATCH_RING_EVENTS;

/// Structured drift report returned when Lean 4 model specs diverge from `kiln-fleet-core`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VermilionDriftError {
    pub file: String,
    pub detail: String,
}

/// Verify both Lean 4 proof sources in memory against `kiln-fleet-core` constants,
/// enum variants, and theorem anchors, rejecting any `sorry` or `axiom` cheat.
///
/// # Errors
/// Returns [`VermilionDriftError`] on any constant mismatch, missing enum variant,
/// missing theorem, or incomplete proof token.
pub fn verify_vermilion_sources(
    claims_lean: &str,
    fdb_finalizers_lean: &str,
) -> Result<(), VermilionDriftError> {
    check_no_unproved_tokens("ClaimExclusivity.lean", claims_lean)?;
    check_no_unproved_tokens("FdbAndFinalizers.lean", fdb_finalizers_lean)?;

    let expected_watch_const =
        format!("def MAX_WATCH_RING_EVENTS : Nat := {MAX_WATCH_RING_EVENTS}");
    require_snippet("ClaimExclusivity.lean", claims_lean, &expected_watch_const)?;
    for required in [
        "inductive ClaimState where",
        "| Open",
        "| Released",
        "| Expired",
        "theorem acquire_preserves_exclusivity",
        "theorem renew_strictly_increases_fence",
        "theorem stale_fence_renew_leaves_state_unchanged",
        "theorem release_strictly_increases_fence",
        "theorem watch_append_strictly_increases_rv_and_bounded",
    ] {
        require_snippet("ClaimExclusivity.lean", claims_lean, required)?;
    }

    let expected_fin_const =
        format!("def MAX_FINALIZER_ATTEMPTS : Nat := {MAX_FINALIZER_ATTEMPTS}");
    require_snippet(
        "FdbAndFinalizers.lean",
        fdb_finalizers_lean,
        &expected_fin_const,
    )?;

    // Verify every canonical `FinalizerKey::ALL` Rust variant is modeled in Lean.
    assert_eq!(FinalizerKey::ALL.len(), 5);
    for required in [
        "inductive FinalizerKey where",
        "| WorktreePruned",
        "| ClaimReleased",
        "| HerdrPaneClosed",
        "| GuestStopped",
        "| ArtifactFlushed",
        "inductive TargetOutcome where",
        "| Succeeded",
        "| Failed",
        "| Cancelled",
        "inductive AttemptLifecyclePhase where",
        "| Running",
        "| Terminating",
        "| FinalizerStuck",
        "| Terminal",
        "theorem admit_disruption_preserves_quorum",
        "theorem step_finalizers_preserves_safety",
    ] {
        require_snippet("FdbAndFinalizers.lean", fdb_finalizers_lean, required)?;
    }

    Ok(())
}

/// Load `verification/vermilion/{ClaimExclusivity,FdbAndFinalizers}.lean` relative to
/// the workspace root and verify Rust-to-model correspondence.
///
/// # Errors
/// Returns [`VermilionDriftError`] if files are unreadable or drifted from `kiln-fleet-core`.
pub fn verify_vermilion_workspace(workspace_root: &Path) -> Result<(), VermilionDriftError> {
    let claims_path = workspace_root.join("verification/vermilion/ClaimExclusivity.lean");
    let fdb_path = workspace_root.join("verification/vermilion/FdbAndFinalizers.lean");
    let claims_src = std::fs::read_to_string(&claims_path).map_err(|err| VermilionDriftError {
        file: claims_path.display().to_string(),
        detail: format!("failed to read Lean spec: {err}"),
    })?;
    let fdb_src = std::fs::read_to_string(&fdb_path).map_err(|err| VermilionDriftError {
        file: fdb_path.display().to_string(),
        detail: format!("failed to read Lean spec: {err}"),
    })?;
    verify_vermilion_sources(&claims_src, &fdb_src)
}

fn check_no_unproved_tokens(file: &str, src: &str) -> Result<(), VermilionDriftError> {
    for (idx, line) in src.lines().enumerate() {
        let code = line.split("--").next().unwrap_or("");
        for token in code.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
            if token == "sorry" || token == "axiom" || token == "admit" {
                return Err(VermilionDriftError {
                    file: file.to_owned(),
                    detail: format!(
                        "unproved token `{token}` found at line {}",
                        idx.saturating_add(1)
                    ),
                });
            }
        }
    }
    Ok(())
}

fn require_snippet(file: &str, src: &str, snippet: &str) -> Result<(), VermilionDriftError> {
    if !src.contains(snippet) {
        return Err(VermilionDriftError {
            file: file.to_owned(),
            detail: format!("missing expected Rust-correspondence anchor: `{snippet}`"),
        });
    }
    Ok(())
}

/// Discover the workspace root at runtime by walking upward from the current
/// working directory until `verification/vermilion/ClaimExclusivity.lean` is
/// located (zero compile-time host-path leaks).
#[must_use]
pub fn default_workspace_root() -> PathBuf {
    if let Ok(mut dir) = std::env::current_dir() {
        for _ in 0..8 {
            if dir
                .join("verification/vermilion/ClaimExclusivity.lean")
                .is_file()
            {
                return dir;
            }
            if !dir.pop() {
                break;
            }
        }
    }
    PathBuf::from(".")
}

#[cfg(test)]
mod tests {
    use super::*;

    // r[verify kiln.eco.assurance.vermilion]
    // r[verify kiln.eco.assurance.vermilion.claims]
    // r[verify kiln.eco.assurance.vermilion.fdb_finalizers]
    #[test]
    fn vermilion_lean_specs_match_kiln_fleet_core_constants_and_enums() {
        let root = default_workspace_root();
        verify_vermilion_workspace(&root).unwrap_or_else(|err| unreachable!("{err:?}"));
    }

    // r[verify kiln.eco.assurance.vermilion.drift]
    #[test]
    fn vermilion_correspondence_fails_closed_on_constant_variant_or_sorry_drift() {
        let root = default_workspace_root();
        let claims_src =
            std::fs::read_to_string(root.join("verification/vermilion/ClaimExclusivity.lean"))
                .unwrap_or_else(|e| unreachable!("{e:?}"));
        let fdb_src =
            std::fs::read_to_string(root.join("verification/vermilion/FdbAndFinalizers.lean"))
                .unwrap_or_else(|e| unreachable!("{e:?}"));

        // Constant drift on MAX_WATCH_RING_EVENTS fails closed.
        let drifted_watch = claims_src.replace("4096", "2048");
        assert!(verify_vermilion_sources(&drifted_watch, &fdb_src).is_err());

        // Constant drift on MAX_FINALIZER_ATTEMPTS fails closed.
        let drifted_fin = fdb_src.replace(
            "def MAX_FINALIZER_ATTEMPTS : Nat := 3",
            "def MAX_FINALIZER_ATTEMPTS : Nat := 5",
        );
        assert!(verify_vermilion_sources(&claims_src, &drifted_fin).is_err());

        // Missing enum variant fails closed.
        let missing_variant = fdb_src.replace("| FinalizerStuck", "| StuckRemoved");
        assert!(verify_vermilion_sources(&claims_src, &missing_variant).is_err());

        // Injected `sorry` fails closed.
        let with_sorry = format!("{claims_src}\ntheorem cheat : True := by sorry\n");
        assert!(verify_vermilion_sources(&with_sorry, &fdb_src).is_err());
    }
}
