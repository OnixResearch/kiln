struct Stores<'a> {
    repository: &'a git2::Repository,
    store: &'a std::path::Path,
    fresh_store: &'a std::path::Path,
    attempts: &'a [(String, kiln_types::ContentId)],
}

fn default_profile() -> kiln_review_core::projection::materialization::MaterializerProfile {
    kiln_review_core::projection::materialization::MaterializerProfile {
        schema: kiln_review_core::projection::materialization::MATERIALIZER_PROFILE_SCHEMA.into(),
        kind: kiln_review_core::projection::materialization::MaterializerKind::EagerLocalDirectory,
        materializer: kiln_review_core::projection::ComponentVersion {
            name: "kiln-eager-local".into(),
            version: "1".into(),
        },
        platform: kiln_review_core::projection::TargetProfile::POSIX,
    }
}

pub(super) fn run_baseline(
    corpus: &super::types::Corpus,
    bytes: &[u8],
    scratch: &std::path::Path,
) -> super::types::Result<super::types::Receipt> {
    let source = scratch.join("source.git");
    let repository = git2::Repository::init_bare(&source)?;
    let (revision, tree, objects) = super::corpus::commit(&repository, corpus)?;
    let admitted =
        kiln_review_core::projection::admit_repositories(&[super::corpus::enrollment(&source)?], &[])
            .map_err(super::fsops::diagnostics)?
            .pop()
            .ok_or("the corpus repository was not admitted")?;
    let facts = super::corpus::facts(corpus, admitted.identity(), &revision, &tree, &objects)?;
    let profile = default_profile();
    let store = super::fsops::private(scratch.join("store"))?;
    let fresh_store = super::fsops::private(scratch.join("fresh-store"))?;
    let attempts = corpus
        .attempts
        .iter()
        .map(|label| Ok((label.clone(), super::fsops::digest(label.as_bytes())?)))
        .collect::<super::types::Result<Vec<_>>>()?;
    let stores = Stores {
        repository: &repository,
        store: &store,
        fresh_store: &fresh_store,
        attempts: &attempts,
    };
    let mut views = Vec::with_capacity(corpus.projections.len());
    for definition in &corpus.projections {
        let complete = kiln_review_core::projection::resolve(
            &kiln_review_core::projection::admit_definition(definition)
                .map_err(super::fsops::diagnostics)?,
            &admitted,
            &facts,
        )
        .map_err(super::fsops::diagnostics)?
        .require_complete(kiln_review_core::projection::ProjectionOperation::Build)
        .map_err(|incomplete| super::fsops::diagnostics(incomplete.diagnostics))?;
        let planned = kiln_review_core::projection::materialization::plan(&complete, &profile)
            .map_err(super::fsops::diagnostics)?;
        views.push(materialize(
            definition.id.clone(),
            complete,
            planned,
            &stores,
        )?);
    }
    let checks = super::checks::evaluate_all(corpus, &views, &repository, &fresh_store)?;
    let projections = views
        .iter()
        .map(record)
        .collect::<super::types::Result<Vec<_>>>()?;
    Ok(super::types::Receipt {
        schema: super::types::RECEIPT_SCHEMA,
        corpus: super::fsops::digest(bytes)?,
        materializer_profile: profile.identity(),
        revision: revision.to_string(),
        projections,
        checks,
        timings: views.into_iter().map(|view| view.timing).collect(),
        non_claims: super::types::NON_CLAIMS,
    })
}

fn prepare_overlays(
    planned: &kiln_review_core::projection::materialization::MaterializationPlan,
    stores: &Stores<'_>,
    auth: &mut kiln_web_service::worker::source_auth::SourceAuthorization<'_>,
) -> super::types::Result<(Vec<super::types::Overlay>, u64)> {
    let mut overlays = Vec::with_capacity(stores.attempts.len());
    let mut overlays_us = 0_u64;
    for (label, attempt) in stores.attempts {
        let pin = planned
            .pin(attempt, super::types::FENCE)
            .map_err(super::fsops::diagnostic)?;
        let started_ms = kiln_web_service::host::mono_ms();
        let path = kiln_web_service::worker::materialize::prepare_overlay(
            stores.store,
            planned,
            &pin,
            auth,
        )?;
        overlays_us = overlays_us.saturating_add(
            kiln_web_service::host::mono_ms()
                .saturating_sub(started_ms)
                .saturating_mul(1_000),
        );
        overlays.push(super::types::Overlay {
            label: label.clone(),
            pin,
            path,
        });
    }
    Ok((overlays, overlays_us))
}

fn materialize(
    id: String,
    complete: kiln_review_core::projection::CompleteProjection,
    planned: kiln_review_core::projection::materialization::MaterializationPlan,
    stores: &Stores<'_>,
) -> super::types::Result<super::types::View> {
    let (mut local_auth, profile, current) = super::corpus::baseline_auth(&planned)?;
    let mut auth = kiln_web_service::worker::source_auth::SourceAuthorization {
        authority: &mut local_auth,
        profile: kiln_web_service::worker::source_auth::RequestProfile::Static(&profile),
        current: &current,
        now_unix_s: 1,
    };
    let started_ms = kiln_web_service::host::mono_ms();
    let input = kiln_web_service::worker::materialize::prepare_input(
        stores.store,
        &planned,
        stores.repository,
        &mut auth,
    )?;
    let input_cold_us = kiln_web_service::host::mono_ms()
        .saturating_sub(started_ms)
        .saturating_mul(1_000);
    let started_ms = kiln_web_service::host::mono_ms();
    let reused = kiln_web_service::worker::materialize::prepare_input(
        stores.store,
        &planned,
        stores.repository,
        &mut auth,
    )?;
    let input_reuse_us = kiln_web_service::host::mono_ms()
        .saturating_sub(started_ms)
        .saturating_mul(1_000);
    let fresh = kiln_web_service::worker::materialize::prepare_input(
        stores.fresh_store,
        &planned,
        stores.repository,
        &mut auth,
    )?;
    let (overlays, overlays_us) = prepare_overlays(&planned, stores, &mut auth)?;
    Ok(super::types::View {
        timing: super::types::Timing {
            projection: id.clone(),
            input_cold_us,
            input_reuse_us,
            overlays_us,
        },
        id,
        complete,
        plan: planned,
        input,
        reused,
        fresh,
        overlays,
    })
}

fn record(view: &super::types::View) -> super::types::Result<super::types::ProjectionRecord> {
    let manifest = view.complete.manifest();
    let entries = manifest
        .entries
        .iter()
        .filter_map(|entry| match &entry.origin {
            kiln_review_core::projection::EntryOrigin::Native {
                object,
                origin_identity,
                ..
            } => Some(super::types::EntryRecord {
                destination: entry.destination.clone(),
                executable: entry.kind == kiln_review_core::projection::EntryKind::Executable,
                origin: origin_identity.clone(),
                object: object.native_id.as_str().to_owned(),
            }),
            kiln_review_core::projection::EntryOrigin::Generated { .. } => None,
        })
        .collect();
    Ok(super::types::ProjectionRecord {
        id: view.id.clone(),
        manifest: manifest.identity.clone(),
        input: view.plan.input_identity().clone(),
        dependencies: manifest
            .dependencies
            .iter()
            .map(|binding| binding.name.clone())
            .collect(),
        entries,
        overlays: view
            .overlays
            .iter()
            .map(|overlay| super::types::OverlayRecord {
                attempt: overlay.label.clone(),
                overlay: overlay.pin.overlay.clone(),
            })
            .collect(),
    })
}
