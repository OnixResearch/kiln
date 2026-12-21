//! Full Cairn Lifecycle Management (`/v1/cairn/*`).
//!
//! Pure functional core for `change_id` / artifact validation, `.cairn/`
//! markdown & task checklist parsing, stage classification, acyclic dependency
//! graph checks, and structural gate validation, paired with a thin filesystem /
//! subprocess shell strictly confined to resolved enrolled project checkouts.

mod guards;
mod markdown;
mod model;
mod ops;
mod rules;
mod storage;

#[cfg(test)]
mod tests;

pub use self::guards::{
    validate_artifact_content, validate_change_id, validate_change_request, validate_domain,
};
pub use self::markdown::{
    classify_stage, extract_summary, parse_task_items, render_native_proposal,
};
pub use self::model::{
    CairnArtifactKind, CairnChangeDetail, CairnChangeSummary, CairnDependAction, CairnError,
    CairnStage, CairnValidationResult, MAX_CAIRN_ARTIFACT_BYTES, MAX_CAIRN_CHANGE_ID_BYTES,
    MAX_CAIRN_CHANGES_SCAN, MAX_CAIRN_DEPS, MAX_CAIRN_DOMAIN_BYTES, MAX_CAIRN_REQUEST_BYTES,
    MAX_CAIRN_SPECS_SCAN, MAX_CAIRN_SUMMARY_BYTES, TaskItem,
};
pub use self::ops::init::create_change;
pub use self::ops::mutate::{
    archive_change, update_artifact, update_artifact_cas, update_dependency,
};
pub use self::ops::query::{
    get_detail, list_changes, validate_change, validate_change_with_projects,
};
pub use self::rules::{
    EMBEDDED_DEFAULT_CAIRN_POLICY_JSON, format_archive_date_utc, has_dependency_cycle,
    load_effective_cairn_policy, parse_dependencies, strip_archive_date_prefix,
    validate_change_gates, validate_change_with_cairn_core,
};
