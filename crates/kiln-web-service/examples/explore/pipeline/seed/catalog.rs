//! Exploration catalog items and named cases for seeded CI runs and worker observations.

fn named_cases(
    failure_id: &str,
    partial_id: &str,
    expired_target: &str,
) -> [crate::app::cases::Example; 3] {
    let seed_bytes = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/examples/explore/pipeline/seed/mod.rs"
    ))
    .to_vec();
    let hb_bytes = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/examples/explore/pipeline/hb.rs"
    ))
    .to_vec();
    [
        crate::app::cases::Example::named(
            crate::app::cases::NamedEntry {
                case_id: "case.run.failed".into(),
                recipe: ("explore.case.run.failed".into(), "v1".into()),
                presentation: crate::app::cases::default_presentation(),
                interaction: crate::app::cases::full_interaction(),
                subjects: vec![("run".into(), failure_id.to_owned())],
                seeder_source: seed_bytes.clone(),
            },
            "Run state: failed",
            format!("/?page=runs&run={failure_id}"),
            "Inspect the failed synthetic run using its actual seeded runtime ID. Restart creates a new ID for the same logical case.",
        ),
        crate::app::cases::Example::named(
            crate::app::cases::NamedEntry {
                case_id: "case.run.partial-retry".into(),
                recipe: ("explore.case.run.partial-retry".into(), "v1".into()),
                presentation: crate::app::cases::default_presentation(),
                interaction: crate::app::cases::full_interaction(),
                subjects: vec![
                    ("run".into(), partial_id.to_owned()),
                    ("previous_run".into(), failure_id.to_owned()),
                ],
                seeder_source: seed_bytes,
            },
            "Run state: successful partial retry",
            format!("/?page=runs&run={partial_id}&other={failure_id}"),
            "Inspect the successful retry of a failed run using actual seeded runtime IDs.",
        ),
        crate::app::cases::Example::named(
            crate::app::cases::NamedEntry {
                case_id: "case.worker.expired-observation".into(),
                recipe: (
                    "explore.case.worker.expired-observation".into(),
                    "v1".into(),
                ),
                presentation: crate::app::cases::default_presentation(),
                interaction: crate::app::cases::full_interaction(),
                subjects: vec![("worker".into(), expired_target.to_owned())],
                seeder_source: hb_bytes,
            },
            "Worker observation: expired report",
            format!("/?page=workers&worker={expired_target}"),
            "Inspect the exact release target whose only heartbeat expired; expired observations never establish current capacity.",
        ),
    ]
}

fn tab_examples(failure_id: &str, success: &str) -> Vec<crate::app::cases::Example> {
    let tabs = [
        (
            "pipeline",
            "Pipeline graph and node details",
            "Select a node; inspect edges, progress, controls and recorded resource telemetry.",
        ),
        (
            "logs",
            "Logs: stdout/stderr, search and failure navigation",
            "Switch node/stream, search text and download retained logs. Every line is labeled synthetic.",
        ),
        (
            "artifacts",
            "Artifacts and authenticated byte downloads",
            "Download release-notes.txt or the original reports; bytes and BLAKE3 are retained locally.",
        ),
        (
            "tests",
            "Tests and coverage reports",
            "Inspect passed/failed/skipped cases, failure detail and LCOV coverage. Compare with the passing baseline.",
        ),
        (
            "reviews",
            "Run review, gate and provenance evidence",
            "Read retained native documents and their non-claims. A report grants no merge/release authority.",
        ),
        (
            "compare",
            "Compare runs: regression and source changes",
            "Compare with an exact passing run, inspect test changes, source and recorded timings.",
        ),
        (
            "activity",
            "Run activity and canonical events",
            "Inspect the command/event sequence for this exact run.",
        ),
        (
            "evidence",
            "Exact source, execution and evidence",
            "Inspect the bound source, candidate, workflow and artifact identities.",
        ),
    ];
    tabs.into_iter()
        .map(|(tab, label, note)| {
            crate::app::cases::Example::new(
                label,
                format!("/?page=runs&run={failure_id}&view={tab}&other={success}"),
                note,
            )
        })
        .collect()
}

pub(crate) fn build_examples(
    runs: &std::collections::BTreeMap<String, String>,
    expired_target: &str,
) -> crate::app::Result<Vec<crate::app::cases::Example>> {
    let failure_id = runs.get("failure").ok_or("Failure scenario missing")?;
    let partial_id = runs.get("partial").ok_or("Partial scenario missing")?;
    let success = runs.get("success").ok_or("Success scenario missing")?;
    let mut examples = vec![
        crate::app::cases::Example::new(
            "Overview: failure first, health and retained activity",
            "/?page=overview",
            "Start with the failed project, then inspect active/queued work and target capacity. All execution is simulated.",
        ),
        crate::app::cases::Example::new(
            "CI projects and source-bound start",
            "/?page=projects",
            "Browse the admitted projects, choose a source revision and start an in-process simulated run. The sandbox begins unenrolled.",
        ),
        crate::app::cases::Example::new(
            "CI project history, streak and duration trend",
            "/?page=project&project=checks",
            "Inspect exact retained revisions and compare a failing run with its passing baseline.",
        ),
        crate::app::cases::Example::new(
            "Workers: busy, available, unknown and unenrolled",
            "/?page=workers",
            "Inspect configured simulated targets, project slots, exact current-run links and latest execution. Slots are not a physical machine census.",
        ),
    ];
    examples.extend(named_cases(failure_id, partial_id, expired_target));
    examples.extend(tab_examples(failure_id, success));
    examples.push(crate::app::cases::Example::new(
        "Automation: signed intake, interval/calendar schedules and withheld notifications",
        "/?page=automation",
        "Inspect the locally signed synthetic pull-request intake, edit admitted registrations, or enable a schedule. Execution stays in-process; notification reservations are intentionally never delivered.",
    ));
    examples.extend(runs.iter().map(|(name, id)| {
        crate::app::cases::Example::new(
            format!("Run state: {name}"),
            format!("/?page=runs&run={id}"),
            "Inspect this named synthetic scenario. Finished runs remain retained; running/queued/unknown stay explicit until local controls change them.",
        )
    }));
    Ok(examples)
}
