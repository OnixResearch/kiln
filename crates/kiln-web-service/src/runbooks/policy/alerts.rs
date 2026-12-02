//! Validation of runbook grants, webhook notification profiles, and service bindings.

const MAX_NOTIFICATION_TIMEOUT_MS: u64 = 30_000;
const MAX_RESOLVER_CANDIDATES: usize = 16;

pub(super) fn verify_grants(
    grants: &[super::super::spec::RunbookGrant],
    runbook_ids: &std::collections::BTreeSet<&str>,
) -> Result<(), String> {
    if grants.len() > super::super::spec::MAX_GRANTS {
        return Err("runbook registry grants exceed bound".into());
    }
    let mut principals = std::collections::BTreeSet::new();
    for grant in grants {
        if !super::syntax::valid_principal(&grant.principal)
            || !principals.insert(grant.principal.as_str())
        {
            return Err("runbook grant principal invalid or duplicated".into());
        }
        if grant.runbooks.is_empty()
            || grant.runbooks.len() > super::super::spec::MAX_GRANT_RUNBOOKS
        {
            return Err("runbook grant runbooks outside bounds".into());
        }
        if grant.not_after_ms == Some(0) {
            return Err("runbook grant not_after_ms must be positive".into());
        }
        let mut granted = std::collections::BTreeSet::new();
        for id in &grant.runbooks {
            if !runbook_ids.contains(id.as_str()) || !granted.insert(id.as_str()) {
                return Err("runbook grant references unknown or duplicate runbook".into());
            }
        }
    }
    Ok(())
}

pub(super) fn verify_notifications(
    notifications: &[super::super::spec::RunbookNotificationProfile],
    runbook_ids: &std::collections::BTreeSet<&str>,
) -> Result<(), String> {
    if notifications.len() > super::super::spec::MAX_NOTIFICATIONS {
        return Err("runbook registry notifications exceed bound".into());
    }
    let mut notification_ids = std::collections::BTreeSet::new();
    for notification in notifications {
        if !crate::profile::identifier(&notification.id)
            || !notification_ids.insert(notification.id.as_str())
        {
            return Err("runbook notification id invalid or duplicated".into());
        }
        verify_notification_scopes(&notification.runbooks, runbook_ids)?;
        verify_notification_destination(notification)?;
        verify_notification_bounds(notification)?;
    }
    Ok(())
}

fn verify_notification_scopes(
    runbooks: &[String],
    runbook_ids: &std::collections::BTreeSet<&str>,
) -> Result<(), String> {
    if runbooks.len() > super::super::spec::MAX_RUNBOOKS {
        return Err("runbook notification runbooks exceed bound".into());
    }
    let mut scoped = std::collections::BTreeSet::new();
    for runbook_id in runbooks {
        if !super::syntax::valid_runbook_id(runbook_id)
            || !runbook_ids.contains(runbook_id.as_str())
            || !scoped.insert(runbook_id.as_str())
        {
            return Err("runbook notification references unknown or duplicate runbook".into());
        }
    }
    Ok(())
}

fn verify_notification_destination(
    notification: &super::super::spec::RunbookNotificationProfile,
) -> Result<(), String> {
    let profile = notification.to_automation_profile();
    let webhook = profile.webhook()?;
    kiln_adapter_webhook::admit_addresses(&webhook, &notification.addresses)
        .map_err(|_| "runbook notification network addresses denied")?;
    let canonical: Vec<_> = notification
        .addresses
        .iter()
        .map(|address| match address {
            std::net::IpAddr::V6(v6) => v6
                .to_ipv4_mapped()
                .map(std::net::IpAddr::V4)
                .unwrap_or(*address),
            std::net::IpAddr::V4(_) => *address,
        })
        .collect();
    kiln_adapter_webhook::admit_addresses(&webhook, &canonical)
        .map_err(|_| "runbook notification mapped network addresses denied")?;
    let url = reqwest::Url::parse(&format!(
        "https://{}:{}{}",
        notification.host, notification.port, notification.path
    ))
    .map_err(|_| "runbook notification URL invalid")?;
    if url.host_str() != Some(notification.host.as_str())
        || url.path() != notification.path
        || url.query().is_some()
        || url.fragment().is_some()
        || notification
            .host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| !notification.addresses.contains(&ip))
    {
        return Err("runbook notification destination is not an exact registered authority".into());
    }
    Ok(())
}

fn verify_notification_bounds(
    notification: &super::super::spec::RunbookNotificationProfile,
) -> Result<(), String> {
    let has_invalid_limits = notification.timeout_ms == 0
        || notification.timeout_ms > MAX_NOTIFICATION_TIMEOUT_MS
        || notification.max_request_bytes == 0
        || notification.max_request_bytes > super::super::spec::MAX_PROFILE_BYTES
        || notification.max_response_bytes == 0
        || notification.max_response_bytes > super::super::spec::MAX_PROFILE_BYTES
        || notification.max_resolver_candidates == 0
        || notification.max_resolver_candidates > MAX_RESOLVER_CANDIDATES;
    let has_invalid_authority = notification.host.contains([':', '?', '#', '\\'])
        || notification.path.contains(['?', '#', '\\'])
        || notification.path.starts_with("//")
        || !notification
            .host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
        || notification
            .path
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte == b' ')
        || notification
            .bearer_secret_file
            .as_ref()
            .is_some_and(|path| !crate::cfgmodel::absolute(path))
        || notification
            .ca_certificate_file
            .as_ref()
            .is_some_and(|path| !crate::cfgmodel::absolute(path));
    if has_invalid_limits || has_invalid_authority {
        return Err("runbook notification authority invalid".into());
    }
    Ok(())
}

pub(super) fn verify_service_target(
    runbook: &super::super::spec::RunbookDefinition,
    target: &super::super::spec::RunbookTarget,
    service: &crate::profile::ServiceProfile,
) -> Result<(), String> {
    let project = service
        .projects
        .iter()
        .find(|candidate| candidate.id == target.project_id)
        .ok_or_else(|| {
            format!(
                "runbook {} targets unknown project {}",
                runbook.id, target.project_id
            )
        })?;
    for reference in &target.references {
        if reference != &project.reference
            && !project
                .admitted_references
                .iter()
                .any(|admitted| admitted == reference)
        {
            return Err(format!(
                "runbook {} target reference {} is not admitted on project {}",
                runbook.id, reference, project.id
            ));
        }
    }
    if runbook.lattice.nodes != project.workflow.nodes
        || runbook.lattice.edges != project.workflow.edges
    {
        return Err(format!(
            "runbook {} lattice workflow graph does not match project {}",
            runbook.id, project.id
        ));
    }
    verify_service_write_scopes(runbook, target)
}

fn verify_service_write_scopes(
    runbook: &super::super::spec::RunbookDefinition,
    target: &super::super::spec::RunbookTarget,
) -> Result<(), String> {
    if runbook.mode != super::super::RunbookMode::Mutating || !target.repository.contains('/') {
        return Ok(());
    }
    let Some(fanout) = &runbook.fanout else {
        return Ok(());
    };
    for scope_path in &fanout.write_scopes {
        kiln_core::fleet::parse_scope(&target.repository, scope_path).map_err(|_| {
            format!(
                "runbook {} write_scope {scope_path} invalid for {}",
                runbook.id, target.repository
            )
        })?;
    }
    Ok(())
}
