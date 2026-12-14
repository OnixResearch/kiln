//! Thin imperative executor for Linear live claim mirroring.

/// Execute one [`super::LinearClaimMirrorEvent`] through the provider-neutral [`kiln_provider_api::issue_tracker::IssueTrackerPort`].
///
/// Enforces capability guards before any external effects and uses the same pure
/// [`super::plan_claim_mirror`] planner as [`LinearClaimMirror`].
pub fn mirror_claim_via_port(
    config: &super::LinearMirrorConfig,
    event: &super::LinearClaimMirrorEvent,
    port: &mut (impl kiln_provider_api::issue_tracker::IssueTrackerPort + ?Sized),
) -> kiln_provider_api::PortResult<super::LinearMirrorOutcome> {
    let Some(plan) = super::plan_claim_mirror(config, event)? else {
        return Ok(super::LinearMirrorOutcome::Skipped);
    };
    let issue_ref = kiln_types::ExternalRef::new("linear", "issue", &plan.issue_identifier)
        .map_err(|_| {
            crate::domain(
                "linear_mirror_identifier",
                "issue_identifier",
                "Linear issue identifier could not be encoded as ExternalRef",
            )
        })?;
    let mut is_state_updated = false;
    if let Some(target_state) = plan.target_state {
        let transition = kiln_provider_api::issue_tracker::IssueStateTransition {
            target_state,
            add_labels: plan.attach_label_id.into_iter().collect(),
        };
        let receipt = kiln_provider_api::issue_tracker::checked_transition_issue(
            port,
            &issue_ref,
            &transition,
        )?;
        is_state_updated = receipt.state_updated;
    }
    let comment_receipt = kiln_provider_api::issue_tracker::checked_post_comment(
        port,
        &issue_ref,
        &kiln_provider_api::issue_tracker::IssueComment {
            body: plan.comment_body,
        },
    )?;
    Ok(super::LinearMirrorOutcome::Mirrored {
        issue_id: plan.issue_identifier,
        state_updated: is_state_updated,
        comment_id: comment_receipt.comment_id,
    })
}

/// Transport port for executing raw Linear GraphQL POST calls.
pub trait LinearMirrorTransport: Send + Sync {
    fn post_graphql(&self, payload: &serde_json::Value) -> kiln_provider_api::PortResult<Vec<u8>>;
}

/// Thin imperative executor for Linear live claim mirroring.
pub struct LinearClaimMirror {
    config: super::LinearMirrorConfig,
    transport: Box<dyn LinearMirrorTransport>,
    /// Bounded in-memory deduplication of `(issue_identifier -> (fence, expires_ms))`
    /// to prevent identical-TTL renewal spam across callers.
    last_renew_ttl: std::sync::Mutex<std::collections::BTreeMap<String, (u64, u64)>>,
}

impl std::fmt::Debug for LinearClaimMirror {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LinearClaimMirror")
            .field("enabled", &self.config.enabled)
            .field("endpoint", &self.config.effective_endpoint())
            .finish_non_exhaustive()
    }
}

impl LinearClaimMirror {
    /// Construct a mirror from a validated [`super::LinearMirrorConfig`] using the live HTTP client.
    pub fn from_config(config: super::LinearMirrorConfig) -> kiln_provider_api::PortResult<Self> {
        config.validate()?;
        let secret_path = config.secret_file.as_ref().ok_or_else(|| {
            crate::domain(
                "linear_mirror_secret_file",
                "linear_mirror.secret_file",
                "Linear mirror secret_file is required",
            )
        })?;
        let secret = crate::secret::ResolvedSecret::load_from_file(secret_path)?;
        let client = crate::http::LinearGraphQlClient::new(
            secret,
            config.effective_endpoint(),
            config.timeout_ms,
        )?;
        Ok(Self::with_transport(config, Box::new(client)))
    }

    /// Construct a mirror with an injected transport (used by unit and integration tests).
    #[must_use]
    pub fn with_transport(
        config: super::LinearMirrorConfig,
        transport: Box<dyn LinearMirrorTransport>,
    ) -> Self {
        Self {
            config,
            transport,
            last_renew_ttl: std::sync::Mutex::new(std::collections::BTreeMap::new()),
        }
    }

    #[must_use]
    pub fn config(&self) -> &super::LinearMirrorConfig {
        &self.config
    }

    /// Execute one mirror event against Linear.
    ///
    /// Callers must invoke this ONLY after Kiln SQLite commits the authoritative
    /// transition and treat any `Err` as non-fatal (log & continue).
    pub fn mirror_event(
        &self,
        event: &super::LinearClaimMirrorEvent,
    ) -> kiln_provider_api::PortResult<super::LinearMirrorOutcome> {
        let Some(plan) = super::plan_claim_mirror(&self.config, event)? else {
            return Ok(super::LinearMirrorOutcome::Skipped);
        };
        if self.is_duplicate_renew(event) {
            return Ok(super::LinearMirrorOutcome::Skipped);
        }

        let lookup_bytes = self
            .transport
            .post_graphql(&super::build_issue_lookup_request(&plan.issue_identifier))?;
        let lookup = super::parse_issue_lookup_response(&lookup_bytes)?;

        let is_state_updated = self.apply_issue_update(&lookup, &plan)?;
        let comment_payload = super::build_comment_create_request(&lookup.id, &plan.comment_body);
        let comment_bytes = self.transport.post_graphql(&comment_payload)?;
        let comment_id = super::parse_comment_create_response(&comment_bytes)?;

        self.record_renew_dedup(event);
        Ok(super::LinearMirrorOutcome::Mirrored {
            issue_id: lookup.id,
            state_updated: is_state_updated,
            comment_id,
        })
    }

    fn is_duplicate_renew(&self, event: &super::LinearClaimMirrorEvent) -> bool {
        if let super::LinearClaimMirrorEvent::Renew {
            issue_identifier,
            expires_ms,
            ..
        } = event
            && let Ok(guard) = self.last_renew_ttl.lock()
            && guard
                .get(issue_identifier)
                .is_some_and(|(_, last_exp)| *last_exp == *expires_ms)
        {
            return true;
        }
        false
    }

    fn apply_issue_update(
        &self,
        lookup: &super::LinearIssueLookup,
        plan: &super::LinearMirrorPlan,
    ) -> kiln_provider_api::PortResult<bool> {
        let resolved_state_id = match &plan.target_state {
            Some(configured) => Some(super::resolve_workflow_state_id(
                configured,
                &lookup.team_states,
            )?),
            None => None,
        };
        let next_label_ids = plan.attach_label_id.as_ref().map(|label_id| {
            let mut ids = lookup.label_ids.clone();
            if !ids.iter().any(|existing| existing == label_id) {
                ids.push(label_id.clone());
            }
            ids
        });
        if resolved_state_id.is_none() && next_label_ids.is_none() {
            return Ok(false);
        }
        let update_payload = super::build_issue_update_request(
            &lookup.id,
            resolved_state_id.as_deref(),
            next_label_ids.as_deref(),
        );
        let update_bytes = self.transport.post_graphql(&update_payload)?;
        super::parse_issue_update_response(&update_bytes)?;
        Ok(resolved_state_id.is_some())
    }

    fn record_renew_dedup(&self, event: &super::LinearClaimMirrorEvent) {
        let Ok(mut guard) = self.last_renew_ttl.lock() else {
            return;
        };
        match event {
            super::LinearClaimMirrorEvent::Grant {
                issue_identifier,
                fence,
                expires_ms,
                ..
            }
            | super::LinearClaimMirrorEvent::Renew {
                issue_identifier,
                fence,
                expires_ms,
                ..
            } => {
                if guard.len() >= super::MAX_DEDUP_ENTRIES
                    && !guard.contains_key(issue_identifier)
                    && let Some(first_key) = guard.keys().next().cloned()
                {
                    guard.remove(&first_key);
                }
                guard.insert(issue_identifier.clone(), (*fence, *expires_ms));
            }
            super::LinearClaimMirrorEvent::Release {
                issue_identifier, ..
            }
            | super::LinearClaimMirrorEvent::Handoff {
                issue_identifier, ..
            } => {
                guard.remove(issue_identifier);
            }
        }
    }
}
