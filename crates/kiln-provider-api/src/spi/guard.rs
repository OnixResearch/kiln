/// Pre-effect capability and bound guard for [`crate::spi::tickets::IssueTrackerPort::list_issues`].
pub fn admit_issue_query(
    capabilities: &crate::spi::tickets::IssueTrackerCapabilities,
    query: &crate::spi::tickets::IssueQuery,
) -> crate::PortResult<()> {
    if query.limit == 0 || query.limit > crate::spi::tickets::MAX_ISSUE_QUERY_LIMIT {
        return Err(refusal(
            "issue_tracker_query_limit",
            "query.limit",
            "issue query limit must be in 1..=100",
        ));
    }
    if let Some(cursor) = &query.cursor {
        if !capabilities.supports_cursor_pagination {
            return Err(refusal(
                "issue_tracker_unsupported_capability",
                "capabilities.supports_cursor_pagination",
                "provider does not support cursor pagination",
            ));
        }
        if cursor.is_empty()
            || cursor.len() > crate::spi::tickets::MAX_ISSUE_CURSOR_BYTES
            || cursor.chars().any(char::is_control)
        {
            return Err(refusal(
                "issue_tracker_cursor",
                "query.cursor",
                "issue query cursor is empty, oversized, or malformed",
            ));
        }
    }
    if !query.labels.is_empty() && !capabilities.supports_labels {
        return Err(refusal(
            "issue_tracker_unsupported_capability",
            "capabilities.supports_labels",
            "provider does not support label filtering",
        ));
    }
    if query.labels.len() > crate::spi::tickets::MAX_ISSUE_FILTER_ITEMS
        || query.state_kinds.len() > crate::spi::tickets::MAX_ISSUE_FILTER_ITEMS
        || query.labels.iter().any(|tag| !is_valid_tag(tag))
        || query.state_kinds.iter().any(|tag| !is_valid_tag(tag))
        || query
            .scope_key
            .as_deref()
            .is_some_and(|tag| !is_valid_tag(tag))
        || query
            .scope_id
            .as_deref()
            .is_some_and(|tag| !is_valid_tag(tag))
    {
        return Err(refusal(
            "issue_tracker_query_filter",
            "query",
            "issue query filter is malformed or exceeds its bound",
        ));
    }
    Ok(())
}

/// Pre-effect capability and bound guard for [`crate::spi::tickets::IssueTrackerPort::transition_issue`].
pub fn admit_issue_transition(
    capabilities: &crate::spi::tickets::IssueTrackerCapabilities,
    issue_id: &kiln_core::types::ExternalRef,
    transition: &crate::spi::tickets::IssueStateTransition,
) -> crate::PortResult<()> {
    if !capabilities.supports_state_transitions {
        return Err(refusal(
            "issue_tracker_unsupported_capability",
            "capabilities.supports_state_transitions",
            "provider does not support workflow state transitions",
        ));
    }
    if !transition.add_labels.is_empty() && !capabilities.supports_labels {
        return Err(refusal(
            "issue_tracker_unsupported_capability",
            "capabilities.supports_labels",
            "provider does not support issue labels",
        ));
    }
    issue_id.validate()?;
    if !is_valid_tag(&transition.target_state) {
        return Err(refusal(
            "issue_tracker_transition_state",
            "transition.target_state",
            "target workflow state is empty, oversized, or malformed",
        ));
    }
    if transition.add_labels.len() > crate::spi::tickets::MAX_ISSUE_FILTER_ITEMS
        || transition.add_labels.iter().any(|tag| !is_valid_tag(tag))
    {
        return Err(refusal(
            "issue_tracker_transition_labels",
            "transition.add_labels",
            "transition labels are malformed or exceed bound",
        ));
    }
    Ok(())
}

/// Pre-effect capability and bound guard for [`crate::spi::tickets::IssueTrackerPort::post_comment`].
pub fn admit_issue_comment(
    capabilities: &crate::spi::tickets::IssueTrackerCapabilities,
    issue_id: &kiln_core::types::ExternalRef,
    comment: &crate::spi::tickets::IssueComment,
) -> crate::PortResult<()> {
    if !capabilities.supports_comments {
        return Err(refusal(
            "issue_tracker_unsupported_capability",
            "capabilities.supports_comments",
            "provider does not support issue comments",
        ));
    }
    issue_id.validate()?;
    if comment.body.trim().is_empty()
        || comment.body.len() > crate::spi::tickets::MAX_ISSUE_COMMENT_BYTES
        || comment.body.contains('\0')
    {
        return Err(refusal(
            "issue_tracker_comment_body",
            "comment.body",
            "issue comment body is empty, oversized, or contains NUL",
        ));
    }
    Ok(())
}

/// Guarded helper enforcing [`admit_issue_query`] before calling `port.list_issues`.
pub fn checked_list_issues(
    port: &mut (impl crate::spi::tickets::IssueTrackerPort + ?Sized),
    query: &crate::spi::tickets::IssueQuery,
) -> crate::PortResult<crate::spi::tickets::IssuePage> {
    admit_issue_query(&port.capabilities(), query)?;
    port.list_issues(query)
}

/// Guarded helper enforcing [`admit_issue_transition`] before calling `port.transition_issue`.
pub fn checked_transition_issue(
    port: &mut (impl crate::spi::tickets::IssueTrackerPort + ?Sized),
    issue_id: &kiln_core::types::ExternalRef,
    transition: &crate::spi::tickets::IssueStateTransition,
) -> crate::PortResult<crate::spi::tickets::IssueTransitionReceipt> {
    admit_issue_transition(&port.capabilities(), issue_id, transition)?;
    port.transition_issue(issue_id, transition)
}

/// Guarded helper enforcing [`admit_issue_comment`] before calling `port.post_comment`.
pub fn checked_post_comment(
    port: &mut (impl crate::spi::tickets::IssueTrackerPort + ?Sized),
    issue_id: &kiln_core::types::ExternalRef,
    comment: &crate::spi::tickets::IssueComment,
) -> crate::PortResult<crate::spi::tickets::IssueCommentReceipt> {
    admit_issue_comment(&port.capabilities(), issue_id, comment)?;
    port.post_comment(issue_id, comment)
}

fn is_valid_tag(value: &str) -> bool {
    !value.trim().is_empty()
        && value.len() <= crate::spi::tickets::MAX_ISSUE_TAG_BYTES
        && !value.chars().any(char::is_control)
}

fn refusal(code: &str, field: &str, message: &str) -> crate::PortFailure {
    crate::PortFailure::Domain(kiln_core::types::Diagnostic::new(code, field, message))
}

#[cfg(test)]
mod tests {
    struct ReadOnlyMock {
        calls: usize,
    }

    impl crate::spi::tickets::IssueTrackerPort for ReadOnlyMock {
        fn capabilities(&self) -> crate::spi::tickets::IssueTrackerCapabilities {
            crate::spi::tickets::IssueTrackerCapabilities {
                supports_state_transitions: false,
                supports_comments: false,
                supports_labels: false,
                supports_dependencies: false,
                supports_cursor_pagination: false,
            }
        }

        fn list_issues(
            &mut self,
            _query: &crate::spi::tickets::IssueQuery,
        ) -> crate::PortResult<crate::spi::tickets::IssuePage> {
            self.calls += 1;
            Ok(crate::spi::tickets::IssuePage {
                issues: Vec::new(),
                has_next_page: false,
                next_cursor: None,
            })
        }

        fn transition_issue(
            &mut self,
            issue_id: &kiln_core::types::ExternalRef,
            _transition: &crate::spi::tickets::IssueStateTransition,
        ) -> crate::PortResult<crate::spi::tickets::IssueTransitionReceipt> {
            self.calls += 1;
            Ok(crate::spi::tickets::IssueTransitionReceipt {
                issue_ref: issue_id.clone(),
                state_updated: true,
            })
        }

        fn post_comment(
            &mut self,
            issue_id: &kiln_core::types::ExternalRef,
            _comment: &crate::spi::tickets::IssueComment,
        ) -> crate::PortResult<crate::spi::tickets::IssueCommentReceipt> {
            self.calls += 1;
            Ok(crate::spi::tickets::IssueCommentReceipt {
                issue_ref: issue_id.clone(),
                comment_id: "c1".to_owned(),
            })
        }
    }

    fn base_query(limit: u16) -> crate::spi::tickets::IssueQuery {
        crate::spi::tickets::IssueQuery {
            scope_key: None,
            scope_id: None,
            state_kinds: std::collections::BTreeSet::new(),
            labels: std::collections::BTreeSet::new(),
            cursor: None,
            limit,
        }
    }

    #[test]
    fn unsupported_capabilities_fail_closed_before_external_effects() {
        let mut mock = ReadOnlyMock { calls: 0 };
        let issue_ref = kiln_core::types::ExternalRef::new("tracker", "issue", "PROJ-1")
            .unwrap_or_else(|_| unreachable!());

        let mut cursor_query = base_query(10);
        cursor_query.cursor = Some("cur-1".to_owned());
        assert!(matches!(
            super::checked_list_issues(&mut mock, &cursor_query),
            Err(crate::PortFailure::Domain(diag)) if diag.code == "issue_tracker_unsupported_capability"
        ));

        let mut label_query = base_query(10);
        label_query.labels = std::collections::BTreeSet::from(["bug".to_owned()]);
        assert!(super::checked_list_issues(&mut mock, &label_query).is_err());

        let transition = crate::spi::tickets::IssueStateTransition {
            target_state: "In Progress".to_owned(),
            add_labels: Vec::new(),
        };
        assert!(super::checked_transition_issue(&mut mock, &issue_ref, &transition).is_err());

        let comment = crate::spi::tickets::IssueComment {
            body: "CLAIM holder=a".to_owned(),
        };
        assert!(super::checked_post_comment(&mut mock, &issue_ref, &comment).is_err());

        assert_eq!(mock.calls, 0);

        let plain = base_query(25);
        assert!(super::checked_list_issues(&mut mock, &plain).is_ok());
        assert_eq!(mock.calls, 1);
    }
}
