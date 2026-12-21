//! Shared fixtures and compile-time invariants for Cairn unit tests.

mod alpha;
mod beta;
mod delta;
mod eps;
mod gamma;
mod zeta;

pub(super) fn test_project(checkout: &std::path::Path) -> crate::projects::ProjectRecord {
    crate::projects::ProjectRecord {
        repository: "onixresearch/kiln".to_owned(),
        project: "kiln".to_owned(),
        checkout: Some(checkout.to_path_buf()),
        mode: crate::projects::ProjectMode::Dispatchable,
        source: crate::projects::ProjectSource::Dynamic,
        enabled: true,
        cairn_detected: true,
        added_at_ms: 1,
    }
}

pub(super) fn detail_with_deps(
    change_id: &str,
    depends_on: Vec<String>,
) -> super::CairnChangeDetail {
    let req_id = super::markdown::native_requirement_id(change_id, Some("core"));
    let proposal = super::markdown::render_native_proposal(
        change_id,
        "Deliver validated core behavior",
        Some("core"),
    );
    let design = super::markdown::render_native_design(change_id, &req_id);
    let tasks = super::markdown::render_native_tasks(change_id, &req_id);
    let spec = super::markdown::render_native_spec(
        change_id,
        "Deliver validated core behavior",
        "core",
        &req_id,
    );
    let task_items = super::parse_task_items(&tasks);
    super::CairnChangeDetail {
        repository: "onixresearch/kiln".to_owned(),
        change_id: change_id.to_owned(),
        stage: super::CairnStage::Ready,
        archived: false,
        tasks_complete: false,
        proposal,
        design,
        tasks,
        task_items,
        depends_on,
        external_depends_on: Vec::new(),
        specs: vec!["specs/core/spec.md".to_owned()],
        metadata_json: Some(super::markdown::render_native_metadata()),
        delta_spec_docs: vec![("specs/core/spec.md".to_owned(), spec)],
        proposal_blake3: String::new(),
        design_blake3: String::new(),
        tasks_blake3: String::new(),
        content_blake3: String::new(),
    }
}

const fn const_bytes_eq(mut a: &[u8], mut b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    while let ([ha, ra @ ..], [hb, rb @ ..]) = (a, b) {
        if *ha != *hb {
            return false;
        }
        a = ra;
        b = rb;
    }
    true
}

const fn const_ends_with(mut haystack: &[u8], suffix: &[u8]) -> bool {
    if haystack.len() < suffix.len() {
        return false;
    }
    let mut skip = haystack.len() - suffix.len();
    while skip > 0 {
        if let [_, rest @ ..] = haystack {
            haystack = rest;
            skip -= 1;
        } else {
            return false;
        }
    }
    const_bytes_eq(haystack, suffix)
}

// Compile-time invariants for Cairn bounds and artifact filenames.
const _: () = {
    assert!(super::MAX_CAIRN_CHANGE_ID_BYTES == 96);
    assert!(super::MAX_CAIRN_ARTIFACT_BYTES == 256 * 1_024);
    assert!(super::MAX_CAIRN_ARTIFACT_BYTES >= super::MAX_CAIRN_REQUEST_BYTES);
    assert!(super::MAX_CAIRN_REQUEST_BYTES > 0);
    assert!(super::MAX_CAIRN_DOMAIN_BYTES > 0);
    assert!(super::MAX_CAIRN_SUMMARY_BYTES > 0);
    assert!(super::MAX_CAIRN_CHANGES_SCAN > 0);
    assert!(super::MAX_CAIRN_SPECS_SCAN > 0);
    assert!(super::MAX_CAIRN_DEPS > 0);
    assert!(super::model::CAIRN_EXEC_TIMEOUT_MS > 0);
    assert!(super::model::CAIRN_EXEC_MAX_OUTPUT_BYTES > 0);
    assert!(super::model::MS_PER_DAY == 86_400_000);

    let proposal = super::CairnArtifactKind::Proposal.filename().as_bytes();
    let design = super::CairnArtifactKind::Design.filename().as_bytes();
    let tasks = super::CairnArtifactKind::Tasks.filename().as_bytes();
    assert!(const_ends_with(proposal, b".md"));
    assert!(const_ends_with(design, b".md"));
    assert!(const_ends_with(tasks, b".md"));
    assert!(!const_bytes_eq(proposal, design));
    assert!(!const_bytes_eq(proposal, tasks));
    assert!(!const_bytes_eq(design, tasks));
};
