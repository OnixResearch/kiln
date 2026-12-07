use std::os::unix::fs::DirBuilderExt as _;

const MAX_CREATION_PROBES: usize = 4_096;

// r[impl kiln.source.projection.route.scenario.derived]
/// Make a prepared overlay ready for its route after admitting and revalidating
/// `PrepareWorkspace` and write-path (`ModifySource`/`CreateSource`) authority
/// via `auth`. Returns the overlay root.
pub fn prepare_route(
    store: &std::path::Path,
    plan: &kiln_review_core::projection::materialization::MaterializationPlan,
    route: &kiln_review_core::projection::materialization::ProjectedWorkspaceRoute,
    auth: &mut crate::worker::source_auth::SourceAuthorization<'_>,
) -> Result<std::path::PathBuf, String> {
    route.verify().map_err(|diagnostics| {
        diagnostics
            .into_iter()
            .map(|diagnostic| format!("{}: {}", diagnostic.code, diagnostic.message))
            .collect::<Vec<_>>()
            .join("; ")
    })?;
    if route.store() != store.to_str() {
        return Err("the route names another materialization store".into());
    }
    let request_digest = *blake3::hash(route.identity.as_str().as_bytes()).as_bytes();
    authorize_route_operation(
        route,
        kiln_review_core::projection::authority::SourceViewOperation::PrepareWorkspace,
        kiln_review_core::projection::authority::PathScope::root(),
        request_digest,
        auth,
    )?;
    for write in &route.write_paths {
        authorize_write_entries(route, write, request_digest, auth)?;
        authorize_creation_probes(route, write, request_digest, auth)?;
    }
    let overlays = store.join(super::record::OVERLAYS);
    let overlay = overlays.join(route.pin.overlay.as_str());
    let mut expected = super::record::Binding::input(plan);
    expected.overlay = Some(route.pin.clone());
    let binding = overlays.join(format!("{}.json", route.pin.overlay.as_str()));
    if !super::record::is_bound(&overlay, &binding, &expected, "overlay")? {
        return Err("the route's overlay has not been prepared".into());
    }
    ensure_write_paths(&overlay, &route.write_paths)?;
    Ok(overlay)
}

fn authorize_route_operation(
    route: &kiln_review_core::projection::materialization::ProjectedWorkspaceRoute,
    operation: kiln_review_core::projection::authority::SourceViewOperation,
    scope_path: kiln_review_core::projection::authority::PathScope,
    request_digest: [u8; 32],
    auth: &mut crate::worker::source_auth::SourceAuthorization<'_>,
) -> Result<(), String> {
    let request = kiln_review_core::projection::authority::SourceAuthorityRequest {
        operation,
        repository: route.pin.repository.clone(),
        snapshot: kiln_review_core::projection::authority::SnapshotRule::Exact {
            revision: route.pin.source.clone(),
        },
        view_binding: route.pin.manifest.clone(),
        scope: kiln_review_core::projection::authority::OriginScope::Components { path: scope_path },
        request_digest,
        attempt: Some(kiln_review_core::projection::authority::AttemptFence {
            attempt: route.pin.attempt.clone(),
            fence: route.pin.fence,
        }),
    };
    auth.authorize(&request).map(|_| ())
}

fn authorize_write_entries(
    route: &kiln_review_core::projection::materialization::ProjectedWorkspaceRoute,
    write: &str,
    request_digest: [u8; 32],
    auth: &mut crate::worker::source_auth::SourceAuthorization<'_>,
) -> Result<(), String> {
    let prefix = format!("{write}/");
    for entry in &route.manifest.entries {
        if (entry.destination == write || entry.destination.starts_with(&prefix))
            && let kiln_review_core::projection::EntryOrigin::Native { path: origin, .. } = &entry.origin
        {
            let scope_path = kiln_review_core::projection::authority::PathScope::from_path(origin, false)
                .ok_or_else(|| format!("{origin}: unsafe origin path in route manifest"))?;
            authorize_route_operation(
                route,
                kiln_review_core::projection::authority::SourceViewOperation::ModifySource,
                scope_path,
                request_digest,
                auth,
            )?;
        }
    }
    Ok(())
}

fn authorize_creation_probes(
    route: &kiln_review_core::projection::materialization::ProjectedWorkspaceRoute,
    write: &str,
    request_digest: [u8; 32],
    auth: &mut crate::worker::source_auth::SourceAuthorization<'_>,
) -> Result<(), String> {
    let prefix = format!("{write}/");
    let has_creation_destination = route.definition.creation_destinations.iter().any(|cd| {
        cd == write
            || write.starts_with(&format!("{cd}/"))
            || cd.starts_with(&prefix)
            || cd.is_empty()
    });
    if !has_creation_destination {
        return Ok(());
    }
    let probes = mapped_creation_probes(route, write);
    if probes.is_empty() {
        return Err(format!(
            "{write}: creation destination has no matching mount in route"
        ));
    }
    for source_create_path in probes {
        let scope_path =
            kiln_review_core::projection::authority::PathScope::from_path(&source_create_path, false)
                .ok_or_else(|| format!("{write}: unsafe creation destination in route"))?;
        authorize_route_operation(
            route,
            kiln_review_core::projection::authority::SourceViewOperation::CreateSource,
            scope_path,
            request_digest,
            auth,
        )?;
    }
    Ok(())
}

fn ensure_write_paths(overlay: &std::path::Path, write_paths: &[String]) -> Result<(), String> {
    for write in write_paths {
        let mut path = overlay.to_path_buf();
        for component in super::fsops::relative(write)?.components() {
            path.push(component);
            match std::fs::symlink_metadata(&path) {
                Ok(metadata) if metadata.is_dir() || metadata.is_file() => {}
                Ok(_) => return Err(format!("{write}: a route path crosses a link")),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    std::fs::DirBuilder::new()
                        .mode(super::fsops::WRITABLE_DIRECTORY)
                        .create(&path)
                        .map_err(|error| error.to_string())?;
                }
                Err(error) => return Err(error.to_string()),
            }
        }
    }
    Ok(())
}

pub(super) fn mapped_creation_probes(
    route: &kiln_review_core::projection::materialization::ProjectedWorkspaceRoute,
    write: &str,
) -> Vec<String> {
    let mut probes = std::collections::BTreeSet::new();
    for entry in &route.definition.mounts {
        if let Some(probe) = resolve_probe(entry, write)
            && probes.len() < MAX_CREATION_PROBES
        {
            probes.insert(probe);
        }
    }
    probes.into_iter().collect()
}

fn resolve_probe(entry: &kiln_review_core::projection::Mount, write: &str) -> Option<String> {
    let rest = if entry.destination_prefix.is_empty() {
        Some(write)
    } else if write == entry.destination_prefix {
        Some("")
    } else {
        write
            .strip_prefix(entry.destination_prefix.as_str())
            .and_then(|tail| tail.strip_prefix('/'))
    };
    if let Some(rest) = rest {
        let mapped = match (entry.source_prefix.is_empty(), rest.is_empty()) {
            (true, _) => rest.to_string(),
            (false, true) => entry.source_prefix.clone(),
            (false, false) => format!("{}/{rest}", entry.source_prefix),
        };
        return Some(if mapped.is_empty() {
            "_route_create".to_string()
        } else {
            format!("{mapped}/_route_create")
        });
    }
    if entry
        .destination_prefix
        .strip_prefix(write)
        .is_some_and(|tail| tail.starts_with('/'))
    {
        return Some(if entry.source_prefix.is_empty() {
            "_route_create".to_string()
        } else {
            format!("{}/_route_create", entry.source_prefix)
        });
    }
    None
}
