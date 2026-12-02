fn create_annotated_tag(
    profile: &kiln_web_service::profile::ServiceProfile,
    revision: &str,
) -> crate::support::TestResult {
    let repository_path = profile
        .projects
        .first()
        .ok_or_else(|| "fixture project missing".to_owned())?
        .repository_path
        .clone();
    let repo = git2::Repository::open(&repository_path).map_err(crate::support::err)?;
    let commit = repo
        .revparse_single(revision)
        .map_err(crate::support::err)?
        .peel_to_commit()
        .map_err(crate::support::err)?;
    let signature =
        git2::Signature::now("test", "test@example.invalid").map_err(crate::support::err)?;
    repo.tag(
        "v1.0.0",
        commit.as_object(),
        &signature,
        "test annotated tag",
        false,
    )
    .map_err(crate::support::err)?;
    Ok(())
}

#[test]
fn signed_tag_push_dispatches_a_tag_bound_run() -> crate::support::TestResult {
    let (root, mut profile, revision) = crate::support::env::fixture()?;
    let tag = "refs/tags/v1.0.0";
    create_annotated_tag(&profile, &revision)?;
    profile
        .projects
        .first_mut()
        .ok_or_else(|| "fixture project missing".to_owned())?
        .admitted_references
        .push(tag.into());
    let automation = super::a::tag_automation(root.path(), tag)?;
    let backend = super::super::common::ops::new_backend();
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    engine
        .configure_automation(automation)
        .map_err(crate::support::err)?;
    let body = serde_json::to_vec(&serde_json::json!({
        "repository": super::super::common::helpers::repository(),
        "ref": tag,
        "after": revision,
        "deleted": false,
    }))
    .map_err(crate::support::err)?;
    let headers = super::super::common::helpers::signed(
        "00000000-0000-4000-8000-000000000041",
        "push",
        &body,
    )?;
    let response = engine
        .automation_trigger("github", &headers, &body)
        .map_err(crate::support::err)?;
    assert_eq!(response.status, 202);
    assert_eq!(backend.lock().dispatches, 1);
    Ok(())
}

#[test]
fn branch_push_does_not_dispatch_a_tag_bound_trigger() -> crate::support::TestResult {
    let tag = "refs/tags/v1.0.0";
    let (root, mut profile, revision) = crate::support::env::fixture()?;
    profile
        .projects
        .first_mut()
        .ok_or_else(|| "fixture project missing".to_owned())?
        .admitted_references
        .push(tag.into());
    let automation = super::a::tag_automation(root.path(), tag)?;
    let backend = super::super::common::ops::new_backend();
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    engine
        .configure_automation(automation)
        .map_err(crate::support::err)?;
    let response = super::super::common::ops::trigger_push(
        &mut engine,
        "00000000-0000-4000-8000-000000000043",
        &revision,
    )?;
    assert_eq!(response.status, 403);
    assert_eq!(backend.lock().dispatches, 0);
    Ok(())
}

fn trigger_pr_opened(
    engine: &mut kiln_web_service::engine::Engine,
    delivery: &str,
    number: u64,
    sha: &str,
) -> crate::support::TestResult<String> {
    let repo = super::super::common::helpers::repository();
    let body = serde_json::to_vec(&serde_json::json!({
        "action": "opened",
        "repository": repo,
        "number": number,
        "pull_request": {
            "number": number,
            "state": "open",
            "head": {"ref": "main", "sha": sha, "repo": repo},
            "base": {"ref": "main", "sha": sha, "repo": repo}
        }
    }))
    .map_err(crate::support::err)?;
    let headers = super::super::common::helpers::signed(delivery, "pull_request", &body)?;
    let response = engine
        .automation_trigger("github", &headers, &body)
        .map_err(crate::support::err)?;
    assert_eq!(response.status, 202);
    super::super::common::helpers::run_id(&response)
}

#[test]
fn pull_request_supersession_is_scoped_to_one_pull_request() -> crate::support::TestResult {
    let (root, profile, revision) = crate::support::env::fixture()?;
    let mut automation = super::super::common::helpers::policy(root.path())?;
    if let Some(trigger) = automation.triggers.first_mut() {
        trigger.supersede_queued = true;
    }
    let backend = super::super::common::ops::new_backend();
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    engine
        .configure_automation(automation)
        .map_err(crate::support::err)?;
    let first_id = trigger_pr_opened(
        &mut engine,
        "00000000-0000-4000-8000-000000000021",
        7,
        &revision,
    )?;
    let next = super::super::common::helpers::advance(&profile, "second")?;
    let second_id = trigger_pr_opened(
        &mut engine,
        "00000000-0000-4000-8000-000000000022",
        8,
        &next,
    )?;
    let first_run = super::super::common::ops::get_run(&mut engine, &first_id)?;
    // r[verify kiln.web.supersede.identity.scenario.pull_request]
    assert_ne!(
        super::super::common::helpers::at(&first_run, "/outcome"),
        serde_json::json!("Cancelled")
    );
    let second_run = super::super::common::ops::get_run(&mut engine, &second_id)?;
    assert_eq!(
        super::super::common::helpers::at(&second_run, "/phase"),
        serde_json::json!("queued")
    );
    assert_eq!(backend.lock().controls, 0);
    assert_eq!(backend.lock().dispatches, 1);
    Ok(())
}
