fn check_tamper_and_missing(
    copy_root: &std::path::Path,
    reg: &kiln_web_service::runbooks::RunbookRegistry,
) -> super::super::TestResult {
    let audit = reg.find("security-audit").ok_or("missing security-audit")?;
    let audit_script = copy_root.join(
        "packs/kiln-seed-runbooks/workflow-templates/security-audit/assets/run-security-audit.nu",
    );
    let mut content = std::fs::read(&audit_script)?;
    content.extend_from_slice(b"\n# tamper\n");
    std::fs::write(&audit_script, &content)?;
    assert!(matches!(
        kiln_web_service::runbooks::bundle::verify_bundle_at(
            copy_root,
            "security-audit",
            &audit.lattice.bundle_identity
        ),
        Err(kiln_web_service::runbooks::bundle::BundleVerifyError::Drift(_))
    ));

    let flake_dir = copy_root.join("packs/kiln-seed-runbooks/workflow-templates/flake-update");
    std::fs::write(flake_dir.join("undeclared.txt"), b"rogue")?;
    let flake = reg.find("flake-update").ok_or("missing flake-update")?;
    assert!(matches!(
        kiln_web_service::runbooks::bundle::verify_bundle_at(
            copy_root,
            "flake-update",
            &flake.lattice.bundle_identity
        ),
        Err(kiln_web_service::runbooks::bundle::BundleVerifyError::Drift(_))
    ));

    let release_assets =
        copy_root.join("packs/kiln-seed-runbooks/workflow-templates/release-cut/assets");
    std::os::unix::fs::symlink("/etc/passwd", release_assets.join("evil-link"))?;
    let release = reg.find("release-cut").ok_or("missing release-cut")?;
    assert!(matches!(
        kiln_web_service::runbooks::bundle::verify_bundle_at(
            copy_root,
            "release-cut",
            &release.lattice.bundle_identity
        ),
        Err(kiln_web_service::runbooks::bundle::BundleVerifyError::Drift(_))
    ));

    assert!(matches!(
        kiln_web_service::runbooks::bundle::verify_bundle_at(
            copy_root,
            "missing-bundle",
            &"a".repeat(64)
        ),
        Err(kiln_web_service::runbooks::bundle::BundleVerifyError::Missing(_))
    ));
    Ok(())
}

pub fn run_archive_verification() -> super::super::TestResult {
    let reg = super::super::catalog::load_registry_or_export()?;
    assert_eq!(reg.runbooks.len(), 4);

    let audit = reg.find("security-audit").ok_or("missing security-audit")?;
    assert_eq!(
        audit.mode,
        kiln_web_service::runbooks::RunbookMode::ReadOnly
    );
    assert_eq!(
        audit.approval_gate,
        kiln_web_service::runbooks::ApprovalGate::None
    );
    assert!(
        audit
            .fanout
            .as_ref()
            .is_some_and(|f| f.write_scopes.is_empty())
    );

    for mut_id in ["flake-update", "license-ci-scaffold", "release-cut"] {
        let rb = reg.find(mut_id).ok_or("missing mutating runbook")?;
        assert_eq!(rb.mode, kiln_web_service::runbooks::RunbookMode::Mutating);
        assert_eq!(
            rb.approval_gate,
            kiln_web_service::runbooks::ApprovalGate::KilnPublication
        );
    }

    let rb_root = super::super::catalog_dir()?;
    kiln_web_service::runbooks::bundle::verify_registry_bundles(&rb_root, &reg)
        .map_err(|err| format!("verify registry bundles: {err:?}"))?;

    let wt_root = rb_root
        .join("packs")
        .join("kiln-seed-runbooks")
        .join("workflow-templates");
    for rb in &reg.runbooks {
        let verified = kiln_web_service::runbooks::bundle::verify_bundle_at(
            &wt_root,
            rb.lattice.bundle_id.as_deref().unwrap_or(&rb.id),
            &rb.lattice.bundle_identity,
        )
        .map_err(|err| format!("verify bundle: {err:?}"))?;
        assert_eq!(verified.bundle_identity, rb.lattice.bundle_identity);
    }

    let tmp = tempfile::tempdir()?;
    let copy_root = tmp.path().join("runbooks");
    super::super::setup::copy_dir_all(&rb_root, &copy_root)?;
    kiln_web_service::runbooks::bundle::verify_registry_bundles(&copy_root, &reg)
        .map_err(|err| format!("verify copied bundles: {err:?}"))?;
    check_tamper_and_missing(&copy_root, &reg)
}

pub fn run_manifest_nesting_depth() -> super::super::TestResult {
    let tmp = tempfile::tempdir()?;
    let expected = "a".repeat(64);

    let deep_array_dir = tmp.path().join("deep-array");
    std::fs::create_dir_all(&deep_array_dir)?;
    std::fs::write(
        deep_array_dir.join("manifest.ncl"),
        format!("{}{}", "[".repeat(65), "]".repeat(65)),
    )?;
    let res_arr =
        kiln_web_service::runbooks::bundle::verify_bundle_at(tmp.path(), "deep-array", &expected);
    assert!(
        matches!(
            res_arr,
            Err(kiln_web_service::runbooks::bundle::BundleVerifyError::Drift(ref msg))
                if msg.contains("bundle manifest invalid")
        ),
        "unexpected result: {res_arr:?}"
    );

    let deep_record_dir = tmp.path().join("deep-record");
    std::fs::create_dir_all(&deep_record_dir)?;
    std::fs::write(
        deep_record_dir.join("manifest.ncl"),
        format!("{}1{}", "{ a = ".repeat(65), " }".repeat(65)),
    )?;
    let res_rec =
        kiln_web_service::runbooks::bundle::verify_bundle_at(tmp.path(), "deep-record", &expected);
    assert!(
        matches!(
            res_rec,
            Err(kiln_web_service::runbooks::bundle::BundleVerifyError::Drift(ref msg))
                if msg.contains("bundle manifest invalid")
        ),
        "unexpected result: {res_rec:?}"
    );

    let huge_array_dir = tmp.path().join("huge-array");
    std::fs::create_dir_all(&huge_array_dir)?;
    std::fs::write(
        huge_array_dir.join("manifest.ncl"),
        format!("{}{}", "[".repeat(10_000), "]".repeat(10_000)),
    )?;
    let res_huge =
        kiln_web_service::runbooks::bundle::verify_bundle_at(tmp.path(), "huge-array", &expected);
    assert!(
        matches!(
            res_huge,
            Err(kiln_web_service::runbooks::bundle::BundleVerifyError::Drift(_))
        ),
        "unexpected result: {res_huge:?}"
    );
    Ok(())
}
