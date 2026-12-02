//! Paginated polling and durable `Implementer` ledger admission.

/// Poll up to `max_pages` cursor-paginated pages from Linear and classify all observed issues.
///
/// Duplicate issues seen across pages retain the record with the highest `updatedAt` timestamp.
/// Exceeding `max_pages` while `hasNextPage` is still `true`, cursor cycles, or exceeding
/// `MAX_POLL_RECORDS` fails closed instead of silently truncating.
pub fn poll_linear_issues(
    policy: &crate::policy::LinearIntakePolicy,
    transport: &mut impl super::LinearPollTransport,
    max_pages: u32,
    sequence_override: Option<u64>,
) -> kiln_provider_api::PortResult<Vec<super::LinearIssueAdmission>> {
    validate_poll_bounds(policy, max_pages)?;
    let mut records: std::collections::BTreeMap<String, (u64, super::LinearIssue)> =
        std::collections::BTreeMap::new();
    let mut seen_cursors: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut cursor: Option<String> = None;

    for page_index in 1..=max_pages {
        let request = super::LinearPollRequest {
            team_key: policy.team_key.clone(),
            team_id: policy.team_id.clone(),
            state_types: policy.state_types.clone(),
            first: super::MAX_POLL_PAGE_SIZE,
            after: cursor.clone(),
        };
        let page = transport.fetch_issues_page(&request)?;
        merge_linear_page(&mut records, page.issues)?;
        if !page.has_next_page {
            break;
        }
        cursor = Some(advance_cursor(
            page.end_cursor,
            &mut seen_cursors,
            page_index,
            max_pages,
            "Linear",
        )?);
    }

    let mut ordered: Vec<(u64, super::LinearIssue)> = records.into_values().collect();
    ordered.sort_by(|(left_ms, left), (right_ms, right)| {
        left_ms
            .cmp(right_ms)
            .then_with(|| left.identifier.cmp(&right.identifier))
    });
    let mut admissions = Vec::with_capacity(ordered.len());
    for (_, issue) in &ordered {
        admissions.push(super::classify_and_project(
            policy,
            issue,
            sequence_override,
        )?);
    }
    Ok(admissions)
}

fn merge_linear_page(
    records: &mut std::collections::BTreeMap<String, (u64, super::LinearIssue)>,
    issues: Vec<super::LinearIssue>,
) -> kiln_provider_api::PortResult<()> {
    if issues.len() > usize::from(super::MAX_POLL_PAGE_SIZE) {
        return Err(crate::domain(
            "linear_page_bound",
            "poll.records",
            "Linear page exceeds its requested size",
        ));
    }
    for issue in issues {
        let updated_ms = super::verify::validate_issue(&issue)?;
        if records
            .get(&issue.identifier)
            .is_some_and(|(existing_ms, _)| *existing_ms >= updated_ms)
        {
            continue;
        }
        if records.len() >= super::MAX_POLL_RECORDS && !records.contains_key(&issue.identifier) {
            return Err(crate::domain(
                "linear_poll_record_bound",
                "poll.records",
                "Linear poll exceeded maximum record bound",
            ));
        }
        records.insert(issue.identifier.clone(), (updated_ms, issue));
    }
    Ok(())
}

/// Admit a slice of [`super::LinearIssueAdmission`] values into the durable [`kiln_implementer::Implementer`] ledger.
pub fn admit_linear_into_implementer(
    admissions: &[super::LinearIssueAdmission],
    implementer: &mut kiln_implementer::Implementer,
) -> kiln_provider_api::PortResult<super::LinearPollSummary> {
    let mut summary = super::LinearPollSummary {
        admitted: 0,
        duplicate: 0,
        superseded: 0,
        stale: 0,
        closed: 0,
        unselected: 0,
    };
    for admission in admissions {
        match admission {
            super::LinearIssueAdmission::Work(work) => match implementer.admit(work, None) {
                Ok(kiln_core::implementation::AdmissionDecision::Admitted { .. }) => {
                    summary.admitted += 1;
                }
                Ok(kiln_core::implementation::AdmissionDecision::Duplicate { .. }) => {
                    summary.duplicate += 1;
                }
                Ok(kiln_core::implementation::AdmissionDecision::Superseded { .. }) => {
                    summary.superseded += 1;
                }
                Ok(kiln_core::implementation::AdmissionDecision::Stale { .. }) => {
                    summary.stale += 1
                }
                Err(error) => {
                    return Err(crate::infrastructure(
                        "linear_ledger_admit",
                        &format!("Linear work could not be admitted into ledger: {error}"),
                    ));
                }
            },
            super::LinearIssueAdmission::Closed { .. } => summary.closed += 1,
            super::LinearIssueAdmission::Unselected { .. } => summary.unselected += 1,
        }
    }
    Ok(summary)
}

/// Poll Linear issues via `transport` and admit them into the durable [`kiln_implementer::Implementer`] ledger.
pub fn poll_into_implementer(
    policy: &crate::policy::LinearIntakePolicy,
    transport: &mut impl super::LinearPollTransport,
    max_pages: u32,
    sequence_override: Option<u64>,
    implementer: &mut kiln_implementer::Implementer,
) -> kiln_provider_api::PortResult<super::LinearPollSummary> {
    let admissions = poll_linear_issues(policy, transport, max_pages, sequence_override)?;
    admit_linear_into_implementer(&admissions, implementer)
}

/// Poll issues through the provider-neutral [`kiln_provider_api::issue_tracker::IssueTrackerPort`]
/// and classify/project them according to `policy`.
pub fn poll_via_issue_tracker(
    policy: &crate::policy::LinearIntakePolicy,
    tracker: &mut (impl kiln_provider_api::issue_tracker::IssueTrackerPort + ?Sized),
    max_pages: u32,
    sequence_override: Option<u64>,
) -> kiln_provider_api::PortResult<Vec<super::LinearIssueAdmission>> {
    validate_poll_bounds(policy, max_pages)?;
    let mut records: std::collections::BTreeMap<
        String,
        kiln_provider_api::issue_tracker::TrackedIssue,
    > = std::collections::BTreeMap::new();
    let mut seen_cursors: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut cursor: Option<String> = None;

    for page_index in 1..=max_pages {
        let query = kiln_provider_api::issue_tracker::IssueQuery {
            scope_key: policy.team_key.clone(),
            scope_id: policy.team_id.clone(),
            state_kinds: policy.state_types.clone(),
            labels: std::collections::BTreeSet::new(),
            cursor: cursor.clone(),
            limit: u16::from(super::MAX_POLL_PAGE_SIZE),
        };
        let page = kiln_provider_api::issue_tracker::checked_list_issues(tracker, &query)?;
        merge_tracked_page(&mut records, page.issues)?;
        if !page.has_next_page {
            break;
        }
        cursor = Some(advance_cursor(
            page.next_cursor,
            &mut seen_cursors,
            page_index,
            max_pages,
            "issue tracker",
        )?);
    }

    let mut ordered: Vec<kiln_provider_api::issue_tracker::TrackedIssue> =
        records.into_values().collect();
    ordered.sort_by(|left, right| {
        left.updated_at_ms
            .cmp(&right.updated_at_ms)
            .then_with(|| left.native_id.cmp(&right.native_id))
    });
    let mut admissions = Vec::with_capacity(ordered.len());
    for issue in &ordered {
        admissions.push(super::classify_and_project_tracked(
            policy,
            issue,
            sequence_override,
        )?);
    }
    Ok(admissions)
}

fn merge_tracked_page(
    records: &mut std::collections::BTreeMap<
        String,
        kiln_provider_api::issue_tracker::TrackedIssue,
    >,
    issues: Vec<kiln_provider_api::issue_tracker::TrackedIssue>,
) -> kiln_provider_api::PortResult<()> {
    if issues.len() > usize::from(super::MAX_POLL_PAGE_SIZE) {
        return Err(crate::domain(
            "linear_page_bound",
            "poll.records",
            "issue tracker page exceeds its requested size",
        ));
    }
    for issue in issues {
        super::verify::validate_tracked_issue(&issue)?;
        if records
            .get(&issue.native_id)
            .is_some_and(|existing| existing.updated_at_ms >= issue.updated_at_ms)
        {
            continue;
        }
        if records.len() >= super::MAX_POLL_RECORDS && !records.contains_key(&issue.native_id) {
            return Err(crate::domain(
                "linear_poll_record_bound",
                "poll.records",
                "issue tracker poll exceeded maximum record bound",
            ));
        }
        records.insert(issue.native_id.clone(), issue);
    }
    Ok(())
}

/// Poll issues via [`kiln_provider_api::issue_tracker::IssueTrackerPort`] and admit them into the durable [`kiln_implementer::Implementer`] ledger.
pub fn poll_tracker_into_implementer(
    policy: &crate::policy::LinearIntakePolicy,
    tracker: &mut (impl kiln_provider_api::issue_tracker::IssueTrackerPort + ?Sized),
    max_pages: u32,
    sequence_override: Option<u64>,
    implementer: &mut kiln_implementer::Implementer,
) -> kiln_provider_api::PortResult<super::LinearPollSummary> {
    let admissions = poll_via_issue_tracker(policy, tracker, max_pages, sequence_override)?;
    admit_linear_into_implementer(&admissions, implementer)
}

fn validate_poll_bounds(
    policy: &crate::policy::LinearIntakePolicy,
    max_pages: u32,
) -> kiln_provider_api::PortResult<()> {
    if max_pages == 0 || max_pages > super::MAX_POLL_PAGES {
        return Err(crate::domain(
            "linear_poll_page_bound",
            "poll.max_pages",
            "Linear polling max_pages must be in 1..=20",
        ));
    }
    policy.validate()
}

fn advance_cursor(
    next_cursor: Option<String>,
    seen_cursors: &mut std::collections::BTreeSet<String>,
    pages_fetched: u32,
    max_pages: u32,
    source_label: &str,
) -> kiln_provider_api::PortResult<String> {
    let cursor = next_cursor.ok_or_else(|| {
        crate::domain(
            "linear_cursor_missing",
            "poll.cursor",
            &format!("{source_label} page reported hasNextPage without cursor"),
        )
    })?;
    if !seen_cursors.insert(cursor.clone()) {
        return Err(crate::domain(
            "linear_cursor_cycle",
            "poll.cursor",
            &format!("{source_label} pagination cursor repeated without making progress"),
        ));
    }
    if pages_fetched >= max_pages {
        return Err(crate::domain(
            "linear_poll_page_bound",
            "poll.max_pages",
            &format!("{source_label} poll exceeded max_pages with more pages remaining"),
        ));
    }
    Ok(cursor)
}
