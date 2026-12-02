pub(super) fn tag_automation(
    root: &std::path::Path,
    tag: &str,
) -> crate::support::TestResult<kiln_web_service::automation::AutomationProfile> {
    let mut automation = super::super::common::helpers::policy(root)?;
    let trigger = automation
        .triggers
        .first_mut()
        .ok_or_else(|| "fixture trigger missing".to_owned())?;
    trigger.reference = tag.into();
    trigger.push = true;
    trigger.pull_request = false;
    trigger.pull_request_base = None;
    trigger.filter.tags = vec!["v*".into()];
    Ok(automation)
}

#[test]
fn tag_trigger_filter_namespaces_and_schedule_references_are_rejected() -> crate::support::TestResult
{
    let (root, profile, _) = crate::support::env::fixture()?;
    let backend = super::super::common::ops::new_backend();
    let mut engine = crate::support::env::open(profile, backend)?;
    crate::support::client::enroll(&mut engine)?;
    let mut branch_filter = super::super::common::helpers::policy(root.path())?;
    let trigger = branch_filter
        .triggers
        .first_mut()
        .ok_or_else(|| "fixture trigger missing".to_owned())?;
    trigger.reference = "refs/tags/v1".into();
    trigger.push = true;
    trigger.pull_request = false;
    trigger.pull_request_base = None;
    trigger.filter.branches = vec!["main".into()];
    assert!(engine.configure_automation(branch_filter).is_err());
    let mut tag_filter = super::super::common::helpers::policy(root.path())?;
    let trigger = tag_filter
        .triggers
        .first_mut()
        .ok_or_else(|| "fixture trigger missing".to_owned())?;
    trigger.reference = "refs/tags/v1".into();
    trigger.push = true;
    trigger.pull_request = true;
    trigger.filter.tags = vec!["v*".into()];
    assert!(engine.configure_automation(tag_filter).is_err());
    let mut mismatched_tag = super::super::common::helpers::policy(root.path())?;
    let trigger = mismatched_tag
        .triggers
        .first_mut()
        .ok_or_else(|| "fixture trigger missing".to_owned())?;
    trigger.reference = "refs/tags/v1".into();
    trigger.push = true;
    trigger.pull_request = false;
    trigger.pull_request_base = None;
    trigger.filter.tags = vec!["v2*".into()];
    assert!(engine.configure_automation(mismatched_tag).is_err());
    let mut schedule = super::super::common::helpers::policy(root.path())?;
    schedule
        .schedules
        .first_mut()
        .ok_or_else(|| "fixture schedule missing".to_owned())?
        .reference = "refs/tags/v1".into();
    assert!(engine.configure_automation(schedule).is_err());
    Ok(())
}

#[test]
fn deleted_tag_push_never_dispatches() -> crate::support::TestResult {
    let tag = "refs/tags/v1.0.0";
    let (root, mut profile, _) = crate::support::env::fixture()?;
    profile
        .projects
        .first_mut()
        .ok_or_else(|| "fixture project missing".to_owned())?
        .admitted_references
        .push(tag.into());
    let automation = tag_automation(root.path(), tag)?;
    let backend = super::super::common::ops::new_backend();
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    engine
        .configure_automation(automation)
        .map_err(crate::support::err)?;
    let body = serde_json::to_vec(&serde_json::json!({
        "repository": super::super::common::helpers::repository(),
        "ref": tag,
        "after": "0".repeat(40),
        "deleted": true,
    }))
    .map_err(crate::support::err)?;
    let headers = super::super::common::helpers::signed(
        "00000000-0000-4000-8000-000000000042",
        "push",
        &body,
    )?;
    let response = engine
        .automation_trigger("github", &headers, &body)
        .map_err(crate::support::err)?;
    assert_eq!(response.status, 202);
    assert_eq!(backend.lock().dispatches, 0);
    Ok(())
}
