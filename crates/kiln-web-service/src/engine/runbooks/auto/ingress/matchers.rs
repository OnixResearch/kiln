// r[impl kiln.monorepo.dispatch]
/// Pure selection of the other registrations one authenticated repository
/// event applies to: enabled for this event kind, same provider repository,
/// matching reference, a project on the same canonical repository, and at
/// most one registration (the first in policy order) per project.
pub(super) fn sibling_triggers(
    profile: &crate::automation::AutomationProfile,
    settings: &std::collections::BTreeMap<String, crate::automation::RegistrationState>,
    projects: &[crate::profile::ProjectProfile],
    registration: &crate::automation::TriggerProfile,
    selector: &kiln_adapter_github::events::EventSelector,
) -> Result<Vec<crate::automation::TriggerProfile>, String> {
    let project_of = |id: &str| {
        projects
            .iter()
            .find(|p| p.id == id)
            .ok_or("automation project missing")
    };
    let repository = project_of(&registration.project_id)?.repository_key();
    let mut seen = std::collections::BTreeSet::from([registration.project_id.as_str()]);
    let mut siblings = Vec::with_capacity(profile.triggers.len());
    for trigger in &profile.triggers {
        let Some(state) = settings.get(&super::super::key("trigger", &trigger.id)) else {
            continue;
        };
        let is_matching = crate::automod::filters::selects(trigger, state, selector);
        if state.enabled
            && is_matching
            && trigger.repository == registration.repository
            && project_of(&trigger.project_id)?.repository_key() == repository
            && seen.insert(trigger.project_id.as_str())
        {
            siblings.push(trigger.clone());
        }
    }
    Ok(siblings)
}

/// A pull request's exact base: the merge base of its head and the admitted
/// base branch. Unknown bases are `None` and fall back to every project.
pub(super) fn pull_request_base(
    repository: &git2::Repository,
    head: &str,
    base_reference: &str,
) -> Option<String> {
    let head = git2::Oid::from_str(head).ok()?;
    let base = repository
        .find_reference(&format!("refs/heads/{base_reference}"))
        .and_then(|reference| reference.peel_to_commit())
        .ok()?;
    repository
        .merge_base(head, base.id())
        .ok()
        .map(|oid| oid.to_string())
}
