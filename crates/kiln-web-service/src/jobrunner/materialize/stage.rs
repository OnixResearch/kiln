fn input_authority_request(
    plan: &kiln_review_core::projection::materialization::MaterializationPlan,
) -> kiln_review_core::projection::authority::SourceAuthorityRequest {
    kiln_review_core::projection::authority::SourceAuthorityRequest {
        operation: kiln_review_core::projection::authority::SourceViewOperation::PrepareWorkspace,
        repository: plan.repository().clone(),
        snapshot: kiln_review_core::projection::authority::SnapshotRule::Exact {
            revision: plan.source().clone(),
        },
        view_binding: plan.manifest().clone(),
        scope: kiln_review_core::projection::authority::OriginScope::Components {
            path: kiln_review_core::projection::authority::PathScope::root(),
        },
        request_digest: *blake3::hash(plan.input_identity().as_str().as_bytes()).as_bytes(),
        attempt: None,
    }
}

fn overlay_authority_request(
    pin: &kiln_review_core::projection::materialization::WorkspacePin,
) -> kiln_review_core::projection::authority::SourceAuthorityRequest {
    kiln_review_core::projection::authority::SourceAuthorityRequest {
        operation: kiln_review_core::projection::authority::SourceViewOperation::PrepareWorkspace,
        repository: pin.repository.clone(),
        snapshot: kiln_review_core::projection::authority::SnapshotRule::Exact {
            revision: pin.source.clone(),
        },
        view_binding: pin.manifest.clone(),
        scope: kiln_review_core::projection::authority::OriginScope::Components {
            path: kiln_review_core::projection::authority::PathScope::root(),
        },
        request_digest: *blake3::hash(pin.overlay.as_str().as_bytes()).as_bytes(),
        attempt: Some(kiln_review_core::projection::authority::AttemptFence {
            attempt: pin.attempt.clone(),
            fence: pin.fence,
        }),
    }
}

// r[impl kiln.source.projection.materialization.scenario.repeat]
// r[impl kiln.source.projection.materialization.scenario.refused]
/// Publish, or reuse after re-verification, the immutable input of `plan`
/// under the private `store`, reading blobs from `repository`, after
/// admitting and revalidating `PrepareWorkspace` via `auth`.
pub fn prepare_input(
    store: &std::path::Path,
    plan: &kiln_review_core::projection::materialization::MaterializationPlan,
    repository: &git2::Repository,
    auth: &mut crate::worker::source_auth::SourceAuthorization<'_>,
) -> Result<std::path::PathBuf, String> {
    let request = input_authority_request(plan);
    auth.authorize(&request)?;
    crate::worker::files::owned_directory(store)?;
    let inputs = super::record::private_child(store, super::record::INPUTS)?;
    let name = plan.input_identity().as_str();
    let published = inputs.join(name);
    let binding_path = inputs.join(format!("{name}.json"));
    let expected = super::record::Binding::input(plan);
    if super::record::is_bound(&published, &binding_path, &expected, "input")? {
        super::fsops::verify_input(&published, plan)?;
        return Ok(published);
    }
    let preparing = super::record::preparing_directory(&inputs, name, auth.now_unix_s)?;
    let written = super::fsops::write_entries(&preparing, plan.entries(), |entry| {
        super::fsops::blob(repository, entry)
    })
    .and_then(|()| super::fsops::seal(&preparing, plan.entries()));
    if let Err(error) = written {
        return Err(super::fsops::discard_with_error(&preparing, error));
    }
    super::record::publish(&preparing, &published, &binding_path, &expected)?;
    Ok(published)
}

// r[impl kiln.source.projection.materialization.scenario.isolated]
// r[impl kiln.source.projection.materialization.scenario.pinned]
/// Prepare, or resume, the private writable overlay that `pin` names over the
/// published input of `plan`, after admitting and revalidating attempt-bound
/// `PrepareWorkspace` via `auth`. The pin must be exactly the one `plan`
/// derives for its attempt and fence, and an existing overlay is resumed only
/// when its binding records that same pin.
pub fn prepare_overlay(
    store: &std::path::Path,
    plan: &kiln_review_core::projection::materialization::MaterializationPlan,
    pin: &kiln_review_core::projection::materialization::WorkspacePin,
    auth: &mut crate::worker::source_auth::SourceAuthorization<'_>,
) -> Result<std::path::PathBuf, String> {
    let request = overlay_authority_request(pin);
    auth.authorize(&request)?;
    crate::worker::files::owned_directory(store)?;
    let derived = plan
        .pin(&pin.attempt, pin.fence)
        .map_err(|error| format!("{}: {}", error.code, error.message))?;
    if &derived != pin {
        return Err(
            "the dispatch pin differs from the materialization plan; prepare a new overlay generation"
                .into(),
        );
    }
    let input = store
        .join(super::record::INPUTS)
        .join(plan.input_identity().as_str());
    let input_binding = store
        .join(super::record::INPUTS)
        .join(format!("{}.json", plan.input_identity().as_str()));
    if !super::record::is_bound(
        &input,
        &input_binding,
        &super::record::Binding::input(plan),
        "input",
    )? {
        return Err("the overlay's input has not been published".into());
    }
    let overlays = super::record::private_child(store, super::record::OVERLAYS)?;
    let name = pin.overlay.as_str();
    let published = overlays.join(name);
    let binding_path = overlays.join(format!("{name}.json"));
    let mut expected = super::record::Binding::input(plan);
    expected.overlay = Some(pin.clone());
    // The attempt resumes its own overlay, edits included.
    if super::record::is_bound(&published, &binding_path, &expected, "overlay")? {
        return Ok(published);
    }
    let preparing = super::record::preparing_directory(&overlays, name, auth.now_unix_s)?;
    let written = super::fsops::write_entries(&preparing, plan.entries(), |entry| {
        super::fsops::read_file(&input.join(super::fsops::relative(&entry.destination)?))
    });
    if let Err(error) = written {
        return Err(super::fsops::discard_with_error(&preparing, error));
    }
    super::record::publish(&preparing, &published, &binding_path, &expected)?;
    Ok(published)
}
