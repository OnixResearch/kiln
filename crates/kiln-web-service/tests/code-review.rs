//! Real disposable Git + SQLite integration; no network, installed keys or real refs.
// r[verify kiln.review.workflow]
// r[verify kiln.review.authority]

mod codereview;

#[test]
fn process_writer() -> codereview::env::TestResult {
    let marker_path = std::path::Path::new(".kiln-review-process-fixture.json");
    if !marker_path.exists() {
        return Ok(());
    }
    let marker: serde_json::Value = serde_json::from_slice(&std::fs::read(marker_path)?)?;
    let directory = std::path::PathBuf::from(codereview::rpc::text(&marker, "/directory")?);
    let slot = codereview::rpc::text(&marker, "/slot")?;
    let profile = kiln_web_service::code_review::Profile::load(&directory.join("profile.json"))?;
    let request: serde_json::Value = serde_json::from_slice(&std::fs::read(
        directory.join(format!("request-{slot}.json")),
    )?)?;
    let workspace = kiln_web_service::code_review::Workspace::new(Some(profile))?;
    let response = codereview::rpc::post(&workspace, &request, codereview::env::ALICE, &[])?;
    let payload = serde_json::json!({
        "status": response.status,
        "body": codereview::rpc::value(&response)?
    });
    std::fs::write(
        directory.join(format!("result-{slot}.json")),
        serde_json::to_vec(&payload)?,
    )?;
    Ok(())
}
