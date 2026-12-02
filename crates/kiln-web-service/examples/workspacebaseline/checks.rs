pub(super) struct OutcomeLog {
    items: Vec<super::types::CheckRecord>,
}

impl OutcomeLog {
    pub(super) fn push(&mut self, check: &'static str, is_passed: bool, detail: String) {
        self.items.push(super::types::CheckRecord {
            check,
            result: if is_passed {
                super::types::Outcome::Passed { detail }
            } else {
                super::types::Outcome::Failed { detail }
            },
        });
    }
}

/// Every contract check, in a fixed order. Edits made by the isolation check
/// are what the reopening check later expects to find.
pub(super) fn evaluate_all(
    corpus: &super::types::Corpus,
    views: &[super::types::View],
    repository: &git2::Repository,
    fresh_store: &std::path::Path,
) -> super::types::Result<Vec<super::types::CheckRecord>> {
    let mut log = OutcomeLog {
        items: Vec::with_capacity(9),
    };
    verify_reproducible_and_isolated(views, &mut log)?;
    verify_modes_and_origins(views, &mut log)?;
    super::verify::check_exclusions_and_shared(corpus, views, &mut log)?;
    super::verify::check_tamper_and_reopen(views, repository, fresh_store, &mut log)?;
    Ok(log.items)
}

fn verify_reproducible_and_isolated(
    views: &[super::types::View],
    log: &mut OutcomeLog,
) -> super::types::Result {
    let projections = views.len();
    let reproducible = views
        .iter()
        .map(
            |view| Ok(super::fsops::snapshot(&view.input)? == super::fsops::snapshot(&view.fresh)?),
        )
        .collect::<super::types::Result<Vec<bool>>>()?;
    log.push(
        "reproducible_input",
        reproducible.iter().all(|is_same| *is_same),
        format!(
            "{projections} projections materialized into two stores with byte- and mode-identical inputs"
        ),
    );

    let mut is_isolated = true;
    for view in views {
        let [first, second, ..] = view.overlays.as_slice() else {
            return Err("every projection needs two attempt overlays".into());
        };
        let input_before = super::fsops::snapshot(&view.input)?;
        let second_before = super::fsops::snapshot(&second.path)?;
        let entry = view
            .plan
            .entries()
            .first()
            .ok_or("a projection has no entries")?;
        std::fs::write(
            first.path.join(&entry.destination),
            b"edited by the first attempt\n",
        )?;
        std::fs::write(first.path.join("created-by-first-attempt"), b"new\n")?;
        is_isolated &= super::fsops::snapshot(&view.input)? == input_before
            && super::fsops::snapshot(&second.path)? == second_before
            && std::fs::read(first.path.join(&entry.destination))?
                == b"edited by the first attempt\n";
    }
    log.push(
        "independent_attempts",
        is_isolated,
        format!(
            "edits in the first attempt's overlay left the second attempt's overlay and the shared input unchanged in {projections} projections"
        ),
    );
    log.push(
        "verified_input_reuse",
        views.iter().all(|view| view.reused == view.input),
        "a second preparation re-verified and reused the published input of every projection"
            .into(),
    );
    Ok(())
}

fn verify_modes_and_origins(
    views: &[super::types::View],
    log: &mut OutcomeLog,
) -> super::types::Result {
    verify_modes(views, log)?;
    verify_origins(views, log)
}

fn verify_modes(views: &[super::types::View], log: &mut OutcomeLog) -> super::types::Result {
    let (mut executable, mut other, mut is_modes_ok) = (0_usize, 0_usize, true);
    for view in views {
        let second = view
            .overlays
            .get(1)
            .ok_or("a projection lacks a second overlay")?;
        for entry in view.plan.entries() {
            let (sealed, writable) = if entry.executable {
                executable += 1;
                (
                    super::types::SEALED_EXECUTABLE,
                    super::types::WRITABLE_EXECUTABLE,
                )
            } else {
                other += 1;
                (super::types::SEALED_FILE, super::types::WRITABLE_FILE)
            };
            is_modes_ok &= super::fsops::mode(&view.input.join(&entry.destination))? == sealed
                && super::fsops::mode(&second.path.join(&entry.destination))? == writable;
        }
    }
    log.push(
        "executable_modes",
        is_modes_ok && executable > 0,
        format!(
            "{executable} executable and {other} other entries keep sealed 0555/0444 input modes and 0755/0644 overlay modes"
        ),
    );
    Ok(())
}

fn verify_origins(views: &[super::types::View], log: &mut OutcomeLog) -> super::types::Result {
    let mut origins: std::collections::BTreeMap<
        String,
        std::collections::BTreeMap<kiln_core::types::ContentId, Vec<u8>>,
    > = std::collections::BTreeMap::new();
    for view in views {
        for entry in &view.complete.manifest().entries {
            if let kiln_core::projection::EntryOrigin::Native {
                object,
                origin_identity,
                ..
            } = &entry.origin
            {
                let bytes = std::fs::read(view.input.join(&entry.destination))?;
                origins
                    .entry(object.native_id.as_str().to_owned())
                    .or_default()
                    .insert(origin_identity.clone(), bytes);
            }
        }
    }
    let shared_bytes: Vec<&std::collections::BTreeMap<kiln_core::types::ContentId, Vec<u8>>> =
        origins
            .values()
            .filter(|by_origin| by_origin.len() > 1)
            .collect();
    let is_distinct = shared_bytes.iter().all(|by_origin| {
        let mut contents = by_origin.values();
        let first = contents.next();
        contents.all(|bytes| Some(bytes) == first)
    });
    let origin_count: usize = shared_bytes.iter().map(|by_origin| by_origin.len()).sum();
    log.push(
        "distinct_origins",
        is_distinct && !shared_bytes.is_empty(),
        format!(
            "objects with equal bytes at several origins: {}; distinct origin identities: {origin_count}; materialized bytes identical",
            shared_bytes.len()
        ),
    );
    Ok(())
}
