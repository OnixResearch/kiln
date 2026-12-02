mod check;
mod diff;
mod ingest;

pub(crate) fn summary(run: &crate::engine::model::RunRecord) -> serde_json::Value {
    check::build_summary(run)
}

pub(crate) fn validate(run: &crate::engine::model::RunRecord) -> Result<(), String> {
    check::validate_run(run)
}

pub(crate) fn verify_retained(
    run: &crate::engine::model::RunRecord,
    directory: &std::path::Path,
) -> Result<(), String> {
    check::verify_retained_files(run, directory)
}
