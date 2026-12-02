mod seedrunbooks;

#[test]
fn on_disk_seed_bundles_pass_blake3_verification_and_reject_drift_or_symlinks()
-> seedrunbooks::TestResult {
    seedrunbooks::cases::bundles::run_archive_verification()
}

#[test]
fn preview_path_enforces_rbac_zero_side_effects_claim_overlap_and_bundle_drift()
-> seedrunbooks::TestResult {
    seedrunbooks::cases::preview::run_dry_run_checks()
}

#[test]
fn security_audit_executes_read_only_script_retains_provenance_receipt_and_surfaces_in_rollup()
-> seedrunbooks::TestResult {
    seedrunbooks::cases::audit::run_readonly_rollup()
}

#[test]
fn mutating_seed_runbooks_enforce_approval_gate_publisher_boundary_and_surface_rollup()
-> seedrunbooks::TestResult {
    seedrunbooks::extra::mutating::run_write_approval_and_rollup()
}

#[test]
fn license_ci_scaffold_refuses_dangling_license_and_symlinked_workflow_dir()
-> seedrunbooks::TestResult {
    seedrunbooks::extra::symlinks::run_scaffold_link_refusals()
}

#[test]
fn seed_scripts_refuse_symlinked_default_and_explicit_receipt_paths() -> seedrunbooks::TestResult {
    seedrunbooks::extra::receipts::run_output_symlink_refusals()
}

#[test]
fn release_cut_and_license_scaffold_report_unavailable_when_git_or_cargo_missing()
-> seedrunbooks::TestResult {
    seedrunbooks::extra::missing::run_absent_tools_unavailable()
}

#[test]
fn manifest_parser_rejects_excessive_nesting_depth_without_stack_overflow()
-> seedrunbooks::TestResult {
    seedrunbooks::cases::bundles::run_manifest_nesting_depth()
}

#[test]
fn preview_single_target_enforces_scope_path_containment() -> seedrunbooks::TestResult {
    seedrunbooks::cases::scope::run_path_containment()
}

#[test]
fn rerun_refuses_drifted_or_missing_on_disk_bundle_when_runbooks_dir_configured()
-> seedrunbooks::TestResult {
    seedrunbooks::cases::scope::run_rerun_bundle_drift()
}

#[test]
fn live_serve_preview_enforces_rbac_grants_and_zero_mutations() -> seedrunbooks::TestResult {
    seedrunbooks::cases::live::run_serve_preview()
}
