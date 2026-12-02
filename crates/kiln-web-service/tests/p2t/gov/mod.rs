mod one;
mod three;
mod two;

#[test]
fn admission_plan_feedback_and_lifecycle_governance() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let db_path = root.path().join("impl.sqlite");
    let state = super::prep::populate_store(&db_path)?;
    let live = super::spawn::launch_service(root.path(), "live", Some(&db_path), false)?;

    one::verify_admission_section(root.path(), &live, &state)?;
    two::verify_plan_review_section(&db_path, &live, &state)?;
    three::verify_lifecycle_section(root.path(), &db_path, &live, &state)?;
    Ok(())
}
