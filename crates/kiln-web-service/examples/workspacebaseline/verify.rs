use std::os::unix::fs::PermissionsExt;

pub(super) fn check_exclusions_and_shared(
    corpus: &super::types::Corpus,
    views: &[super::types::View],
    log: &mut super::checks::OutcomeLog,
) -> super::types::Result {
    check_exclusions(corpus, views, log)?;
    check_shared(corpus, views, log)
}

fn check_exclusions(
    corpus: &super::types::Corpus,
    views: &[super::types::View],
    log: &mut super::checks::OutcomeLog,
) -> super::types::Result {
    let mut is_exact = true;
    let mut excluded = 0_usize;
    for view in views {
        let manifest = view.complete.manifest();
        let destinations: Vec<String> = manifest
            .entries
            .iter()
            .map(|entry| entry.destination.clone())
            .collect();
        let found: Vec<String> = super::fsops::snapshot(&view.fresh)?
            .into_iter()
            .map(|(name, _, _)| name)
            .collect();
        is_exact &= found == destinations;
        let origins: std::collections::BTreeSet<&str> = manifest
            .entries
            .iter()
            .filter_map(|entry| match &entry.origin {
                kiln_review_core::projection::EntryOrigin::Native { path, .. } => Some(path.as_str()),
                kiln_review_core::projection::EntryOrigin::Generated { .. } => None,
            })
            .collect();
        let definition = corpus
            .projections
            .iter()
            .find(|definition| definition.id == view.id)
            .ok_or("a view has no definition")?;
        excluded +=
            corpus
                .files
                .iter()
                .filter(|file| {
                    definition.mounts.iter().any(|mount| {
                        std::path::Path::new(&file.path).starts_with(&mount.source_prefix)
                    }) && !origins.contains(file.path.as_str())
                })
                .count();
    }
    log.push(
        "excluded_entry_absent",
        is_exact && excluded > 0,
        format!(
            "excluded corpus files absent: {excluded}; every input holds exactly its manifest entries"
        ),
    );
    Ok(())
}

fn check_shared(
    corpus: &super::types::Corpus,
    views: &[super::types::View],
    log: &mut super::checks::OutcomeLog,
) -> super::types::Result {
    let projections = views.len();
    let common = common_entries(views);
    let mut is_identical = true;
    for destination in common.keys() {
        let mut contents = views
            .iter()
            .map(|view| std::fs::read(view.input.join(destination)))
            .collect::<std::io::Result<Vec<_>>>()?
            .into_iter();
        let first = contents.next();
        is_identical &= contents.all(|bytes| Some(bytes) == first);
    }
    let names: std::collections::BTreeSet<&str> = corpus
        .dependencies
        .iter()
        .map(|dependency| dependency.name.as_str())
        .collect();
    let is_bound = views.iter().all(|view| {
        view.complete.manifest().dependencies.iter().all(|binding| {
            names.contains(binding.name.as_str())
                && matches!(
                    binding.status,
                    kiln_review_core::projection::DependencyStatus::Present { .. }
                )
        })
    });
    log.push(
        "shared_dependency",
        is_identical && is_bound && !common.is_empty(),
        format!(
            "{} shared entries and the declared dependencies are bound in all {projections} projections with identical bytes",
            common.len()
        ),
    );
    Ok(())
}

fn common_entries(
    views: &[super::types::View],
) -> std::collections::BTreeMap<String, kiln_types::ContentId> {
    let mut common: Option<std::collections::BTreeMap<String, kiln_types::ContentId>> = None;
    for view in views {
        let entries: std::collections::BTreeMap<String, kiln_types::ContentId> = view
            .complete
            .manifest()
            .entries
            .iter()
            .filter_map(|entry| match &entry.origin {
                kiln_review_core::projection::EntryOrigin::Native {
                    origin_identity, ..
                } => Some((entry.destination.clone(), origin_identity.clone())),
                kiln_review_core::projection::EntryOrigin::Generated { .. } => None,
            })
            .collect();
        common = Some(match common {
            None => entries,
            Some(shared) => shared
                .into_iter()
                .filter(|(destination, origin)| entries.get(destination) == Some(origin))
                .collect(),
        });
    }
    common.unwrap_or_default()
}

pub(super) fn check_tamper_and_reopen(
    views: &[super::types::View],
    repository: &git2::Repository,
    fresh_store: &std::path::Path,
    log: &mut super::checks::OutcomeLog,
) -> super::types::Result {
    let first_view = views.first().ok_or("the corpus has no projection")?;
    let tampered = first_view
        .plan
        .entries()
        .first()
        .ok_or("a projection has no entries")?;
    let path = first_view.fresh.join(&tampered.destination);
    let sealed = super::fsops::mode(&path)?;
    std::fs::set_permissions(
        &path,
        std::fs::Permissions::from_mode(super::types::WRITABLE_FILE),
    )?;
    std::fs::write(&path, b"damaged after publication\n")?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(sealed))?;
    let (mut local_auth, profile, current) = super::corpus::baseline_auth(&first_view.plan)?;
    let mut auth = kiln_web_service::worker::source_auth::SourceAuthorization {
        authority: &mut local_auth,
        profile: kiln_web_service::worker::source_auth::RequestProfile::Static(&profile),
        current: &current,
        now_unix_s: 1,
    };
    log.push(
        "damaged_input_refused",
        kiln_web_service::worker::materialize::prepare_input(
            fresh_store,
            &first_view.plan,
            repository,
            &mut auth,
        )
        .is_err(),
        "a published input whose file changed after publication was refused on reuse".into(),
    );

    let first_overlay = first_view
        .overlays
        .first()
        .ok_or("a projection has no overlay")?;
    let resumed = kiln_web_service::worker::materialize::prepare_overlay(
        &super::fsops::store_of(&first_view.input)?,
        &first_view.plan,
        &first_overlay.pin,
        &mut auth,
    )?;
    let is_kept = std::fs::read(resumed.join("created-by-first-attempt")).is_ok();
    let mut forged = first_overlay.pin.clone();
    forged.manifest = super::fsops::digest(b"another manifest")?;
    let is_refused = kiln_web_service::worker::materialize::prepare_overlay(
        &super::fsops::store_of(&first_view.input)?,
        &first_view.plan,
        &forged,
        &mut auth,
    )
    .is_err();
    log.push(
        "exact_pin_reopen",
        resumed == first_overlay.path && is_kept && is_refused,
        format!(
            "{}'s overlay reopened with its edits under the exact pin, and a pin naming another manifest was refused",
            first_overlay.label
        ),
    );
    Ok(())
}
