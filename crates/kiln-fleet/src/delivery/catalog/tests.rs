//! Unit tests for dynamic project validation, merging, and atomic overlay persistence.

#[test]
fn validate_repo_name_normalizes_and_rejects_traversal() {
    assert_eq!(
        super::validate_repo_name("OnixResearch/Kiln"),
        Ok("onixresearch/kiln".to_owned())
    );
    assert_eq!(
        super::validate_repo_name("brittonr/0x1de"),
        Ok("brittonr/0x1de".to_owned())
    );
    for bad in [
        "",
        "kiln",
        "a/b/c",
        "../kiln",
        "onix/..",
        "onix/.hidden",
        "onix/kiln.",
        "onix/ki ln",
        "onix/kiln\n",
        "onix\\kiln",
        &"a/".repeat(70),
    ] {
        assert!(
            super::validate_repo_name(bad).is_err(),
            "expected failure for {bad:?}"
        );
    }
}

#[test]
fn validate_slug_and_checkout_enforce_bounds() {
    assert_eq!(
        super::validate_project_slug(None, "onixresearch/kiln"),
        Ok("kiln".to_owned())
    );
    assert_eq!(
        super::validate_project_slug(Some("my-slug_1"), "onixresearch/kiln"),
        Ok("my-slug_1".to_owned())
    );
    assert!(super::validate_project_slug(Some(""), "onixresearch/kiln").is_err());
    assert!(super::validate_project_slug(Some("../bad"), "onixresearch/kiln").is_err());
    assert!(super::validate_project_slug(Some("a/b"), "onixresearch/kiln").is_err());

    assert_eq!(super::validate_checkout_path(None), Ok(None));
    assert_eq!(
        super::validate_checkout_path(Some(std::path::Path::new("/srv/repos/kiln"))),
        Ok(Some(std::path::PathBuf::from("/srv/repos/kiln")))
    );
    assert!(super::validate_checkout_path(Some(std::path::Path::new("relative/kiln"))).is_err());
    assert!(super::validate_checkout_path(Some(std::path::Path::new("/srv/../kiln"))).is_err());
    assert!(super::validate_checkout_path(Some(std::path::Path::new("/srv/\0kiln"))).is_err());
}

#[test]
fn merge_projects_and_effective_enrollment_handle_add_update_and_remove() -> Result<(), String> {
    let baseline = super::StaticProjectBaseline {
        enrollment_repos: std::collections::BTreeSet::from(["Onix/Kiln".to_owned()]),
        inventory_checkouts: std::collections::BTreeMap::from([(
            "onix/kiln".to_owned(),
            std::path::PathBuf::from("/srv/kiln"),
        )]),
        cairn_roots: std::collections::BTreeMap::from([(
            "onix/cairn".to_owned(),
            std::path::PathBuf::from("/srv/cairn"),
        )]),
    };
    let mut overlay = super::ProjectsOverlay::default();
    overlay.entries.insert(
        "onix/noble".to_owned(),
        super::DynamicProjectEntry {
            repository: "onix/noble".to_owned(),
            project: "noble".to_owned(),
            checkout: Some(std::path::PathBuf::from("/srv/noble")),
            mode: super::ProjectMode::Dispatchable,
            added_at_ms: 42,
        },
    );
    overlay.removed.insert("onix/cairn".to_owned());

    let merged = super::merge_projects(&baseline, &overlay, |path| {
        path == std::path::Path::new("/srv/noble")
    });
    assert_eq!(merged.len(), 2);
    let kiln = merged
        .iter()
        .find(|item| item.repository == "onix/kiln")
        .ok_or_else(|| "expected onix/kiln".to_owned())?;
    assert_eq!(kiln.mode, super::ProjectMode::Dispatchable);
    assert_eq!(kiln.source, super::ProjectSource::Static);
    assert!(!kiln.cairn_detected);

    let noble = merged
        .iter()
        .find(|item| item.repository == "onix/noble")
        .ok_or_else(|| "expected onix/noble".to_owned())?;
    assert_eq!(noble.mode, super::ProjectMode::Dispatchable);
    assert_eq!(noble.source, super::ProjectSource::Dynamic);
    assert!(noble.cairn_detected);

    let base_enrollment = kiln_impl_core::Enrollment {
        repositories: baseline.enrollment_repos,
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };
    let effective = super::build_effective_enrollment(&base_enrollment, &overlay, &merged);
    assert!(effective.repositories.contains("Onix/Kiln"));
    assert!(effective.repositories.contains("onix/kiln"));
    assert!(effective.repositories.contains("onix/noble"));
    assert!(!effective.repositories.contains("onix/cairn"));
    Ok(())
}

#[test]
fn overlay_atomic_roundtrip_and_symlink_rejection() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let overlay_path = dir.path().join("projects-overlay.json");

    let mut overlay = super::ProjectsOverlay::default();
    overlay.entries.insert(
        "onix/demo".to_owned(),
        super::DynamicProjectEntry {
            repository: "onix/demo".to_owned(),
            project: "demo".to_owned(),
            checkout: Some(dir.path().to_path_buf()),
            mode: super::ProjectMode::Observed,
            added_at_ms: 100,
        },
    );
    super::disk::persist_overlay_atomic(&overlay_path, &overlay, 1)?;
    let loaded = super::disk::load_overlay_if_present(&overlay_path)?;
    assert_eq!(loaded, overlay);

    #[cfg(unix)]
    {
        let link_path = dir.path().join("symlink-overlay.json");
        std::os::unix::fs::symlink(&overlay_path, &link_path).map_err(|e| e.to_string())?;
        assert!(super::disk::load_overlay_if_present(&link_path).is_err());
    }
    Ok(())
}
