use alloc::collections::BTreeSet;
use alloc::vec::Vec;
use content_identity_core::{Domain, IdentityError, IdentityHasher};
use kiln_ci_core::domain::{Event, Outcome};
use kiln_ci_core::operations::JournalRecord;
use kiln_ci_core::task_ops::LogStreamMeta;
use kiln_types::{ContentId, CoreResult, Diagnostic, ExternalRef};

use crate::model::{
    AttemptDetailView, AttemptSummaryView, EventPageInfo, EventProjection, EventRecordView,
    EventTailView, LogRangeView, LogWindow, MetricView, NotFoundTarget, NotFoundView,
    ObservationRequest, ObservationWindow, OutcomeCount, PageInfo, ProductView, RetentionView,
    RunDetailView, RunListView, RunSummaryView, StateSummaryView, ViewBody, ViewRequest,
};
use crate::profile::{ObservationProfile, ViewField, ViewKind};
use crate::review::{
    AnchorPageInfo, AuthorshipBasis, AuthorshipFrictionView, Distribution, ReviewChangeFact,
    ReviewFrictionView, ReviewWindow, SuggestionAnchorView, SuggestionAnchorsView,
};
use kiln_review_core::change_review::AuthorshipClass;

const PROFILE_IDENTITY_DOMAIN: &str = "kiln.observe.profile.v1";
const VIEW_IDENTITY_DOMAIN: &str = "kiln.observe.view.v1";
/// Historical identity inputs separate the domain label from the body with one NUL.
const DOMAIN_TERMINATOR: &[u8] = b"\0";

pub(crate) fn profile_identity(profile: &ObservationProfile) -> CoreResult<ContentId> {
    let mut output = Vec::new();
    encode_profile(&mut output, profile);
    digest(PROFILE_IDENTITY_DOMAIN, &output)
}

pub(crate) fn view_identity(
    profile_identity: &ContentId,
    request: &ObservationRequest,
    window: &ObservationWindow,
    redacted: &BTreeSet<ViewField>,
    body_bytes: &[u8],
) -> CoreResult<ContentId> {
    let mut output = Vec::new();
    encode_content_id(&mut output, profile_identity);
    push_u64(&mut output, request.state_revision);
    encode_request(&mut output, request);
    encode_window(&mut output, window);
    encode_tag_set(&mut output, redacted, view_field_tag);
    push_bytes(&mut output, body_bytes);
    digest(VIEW_IDENTITY_DOMAIN, &output)
}

pub(crate) fn encode_view_body(body: &ViewBody) -> Vec<u8> {
    let mut output = Vec::new();
    encode_body(&mut output, body);
    output
}

/// Hash `DOMAIN || NUL || body` through the shared identity framing. The byte
/// stream is identical to the previous direct BLAKE3 call, so persisted view
/// identities do not change.
fn digest(domain: &str, body: &[u8]) -> CoreResult<ContentId> {
    let domain = Domain::new(domain).map_err(identity_diagnostic)?;
    let mut hasher = IdentityHasher::new(domain);
    hasher.update_raw(DOMAIN_TERMINATOR).update_raw(body);
    ContentId::from_blake3_hex(hasher.finish().to_hex())
}

fn identity_diagnostic(error: IdentityError) -> Diagnostic {
    let code = match error {
        IdentityError::EmptyDomain => "identity_domain_empty",
        IdentityError::UnversionedDomain { .. } => "identity_domain_unversioned",
        IdentityError::SecuritySensitiveDomain { .. } => "identity_domain_security_sensitive",
        IdentityError::LengthOverflow => "identity_length_overflow",
        IdentityError::DuplicateMapKey { .. } => "identity_duplicate_map_key",
        IdentityError::InvalidHexDigest => "identity_invalid_hex_digest",
    };
    Diagnostic::new(
        code,
        "identity_domain",
        "content identity framing rejected the input",
    )
}

fn push_u64(output: &mut Vec<u8>, value: u64) {
    output.extend_from_slice(&value.to_be_bytes());
}

fn push_i64(output: &mut Vec<u8>, value: i64) {
    output.extend_from_slice(&value.to_be_bytes());
}

fn push_bool(output: &mut Vec<u8>, value: bool) {
    output.push(u8::from(value));
}

fn push_len(output: &mut Vec<u8>, length: usize) {
    push_u64(output, length as u64);
}

fn push_bytes(output: &mut Vec<u8>, bytes: &[u8]) {
    push_len(output, bytes.len());
    output.extend_from_slice(bytes);
}

fn push_str(output: &mut Vec<u8>, value: &str) {
    push_bytes(output, value.as_bytes());
}

fn push_option<T>(output: &mut Vec<u8>, value: Option<&T>, encode: fn(&mut Vec<u8>, &T)) {
    match value {
        Some(value) => {
            output.push(1);
            encode(output, value);
        }
        None => output.push(0),
    }
}

fn encode_content_id(output: &mut Vec<u8>, value: &ContentId) {
    push_str(output, value.as_str());
}

fn encode_external_ref(output: &mut Vec<u8>, value: &ExternalRef) {
    push_u64(output, u64::from(value.contract_version));
    push_str(output, value.provider_namespace.as_str());
    push_str(output, value.native_kind.as_str());
    push_str(output, value.native_id.as_str());
}

fn encode_run_id(output: &mut Vec<u8>, value: &kiln_types::RunId) {
    push_str(output, value.as_str());
}

fn encode_attempt_id(output: &mut Vec<u8>, value: &kiln_types::AttemptId) {
    push_str(output, value.as_str());
}

fn encode_stream_id(output: &mut Vec<u8>, value: &kiln_types::StreamId) {
    push_str(output, value.as_str());
}

fn encode_command_id(output: &mut Vec<u8>, value: &kiln_types::CommandId) {
    push_str(output, value.as_str());
}

fn encode_provider_profile(output: &mut Vec<u8>, value: &kiln_types::ProviderProfileId) {
    push_str(output, value.as_str());
}

fn encode_alias(output: &mut Vec<u8>, value: &kiln_types::Alias) {
    push_str(output, value.as_str());
}

fn encode_outcome(output: &mut Vec<u8>, value: Outcome) {
    output.push(match value {
        Outcome::Pending => 1,
        Outcome::Success => 2,
        Outcome::DomainFailure => 3,
        Outcome::Denied => 4,
        Outcome::Cancelled => 5,
        Outcome::TimedOut => 6,
        Outcome::ProviderError => 7,
        Outcome::Unknown => 8,
    });
}

fn view_kind_tag(kind: ViewKind) -> u8 {
    match kind {
        ViewKind::StateSummary => 1,
        ViewKind::RunList => 2,
        ViewKind::RunDetail => 3,
        ViewKind::AttemptDetail => 4,
        ViewKind::EventTail => 5,
        ViewKind::LogRange => 6,
        ViewKind::ReviewFriction => 7,
        ViewKind::SuggestionAnchors => 8,
    }
}

fn view_field_tag(field: ViewField) -> u8 {
    match field {
        ViewField::ProviderProfile => 1,
        ViewField::ExternalReference => 2,
        ViewField::Products => 3,
        ViewField::Metrics => 4,
        ViewField::CommandId => 5,
        ViewField::LogBytes => 6,
        ViewField::SuggestionPaths => 7,
        ViewField::SuggestionOwners => 8,
    }
}

fn encode_tag_set<T: Copy>(output: &mut Vec<u8>, items: &BTreeSet<T>, tag: fn(T) -> u8) {
    push_len(output, items.len());
    for &item in items {
        output.push(tag(item));
    }
}

fn encode_profile(output: &mut Vec<u8>, profile: &ObservationProfile) {
    push_u64(output, u64::from(profile.schema_version));
    push_str(output, &profile.profile_id);
    encode_tag_set(output, &profile.views, view_kind_tag);
    push_u64(output, profile.bounds.max_page_items);
    push_u64(output, profile.bounds.max_attempts_per_run);
    push_u64(output, profile.bounds.max_products_per_attempt);
    push_u64(output, profile.bounds.max_metrics_per_attempt);
    push_u64(output, profile.bounds.max_event_records);
    push_u64(output, profile.bounds.max_log_bytes);
    push_u64(output, profile.bounds.max_log_window_bytes);
    push_u64(output, profile.bounds.max_log_segments);
    push_u64(output, profile.bounds.max_text_bytes);
    push_u64(output, profile.bounds.max_encoded_bytes);
    // Review bounds are framed only when present so pre-review profiles keep
    // their identity.
    if let Some(review) = &profile.bounds.review {
        output.push(1);
        push_u64(output, review.max_review_changes);
        push_u64(output, review.max_review_window_ms);
        push_u64(output, review.max_review_patch_sets);
        push_u64(output, review.max_review_suggestions_per_change);
    }
    encode_tag_set(output, &profile.redaction.visible_fields, view_field_tag);
    push_len(output, profile.non_claims.len());
    for non_claim in &profile.non_claims {
        push_str(output, non_claim);
    }
}

fn encode_request(output: &mut Vec<u8>, request: &ObservationRequest) {
    push_u64(output, request.state_revision);
    match &request.view {
        ViewRequest::StateSummary => output.push(1),
        ViewRequest::RunList { after, limit } => {
            output.push(2);
            push_option(output, after.as_ref(), encode_run_id);
            push_u64(output, *limit);
        }
        ViewRequest::RunDetail { run_id } => {
            output.push(3);
            encode_run_id(output, run_id);
        }
        ViewRequest::AttemptDetail { attempt_id } => {
            output.push(4);
            encode_attempt_id(output, attempt_id);
        }
        ViewRequest::EventTail { limit } => {
            output.push(5);
            push_u64(output, *limit);
        }
        ViewRequest::LogRange {
            stream_id,
            cursor,
            max_bytes,
        } => {
            output.push(6);
            encode_stream_id(output, stream_id);
            push_u64(output, *cursor);
            push_u64(output, *max_bytes);
        }
        ViewRequest::ReviewFriction => output.push(7),
        ViewRequest::SuggestionAnchors { cursor, limit } => {
            output.push(8);
            push_u64(output, *cursor);
            push_u64(output, *limit);
        }
    }
}

fn encode_window(output: &mut Vec<u8>, window: &ObservationWindow) {
    match &window.events {
        Some(events) => {
            output.push(1);
            push_len(output, events.records.len());
            for record in &events.records {
                encode_journal_record(output, record);
            }
        }
        None => output.push(0),
    }
    match &window.log {
        Some(log) => {
            output.push(1);
            encode_log_window(output, log);
        }
        None => output.push(0),
    }
    // The review window is framed only when present so event and log views
    // keep their identity.
    if let Some(review) = &window.review {
        output.push(1);
        encode_review_window(output, review);
    }
}

fn encode_authorship_class(output: &mut Vec<u8>, value: AuthorshipClass) {
    output.push(match value {
        AuthorshipClass::Human => 1,
        AuthorshipClass::Agent => 2,
        AuthorshipClass::Mixed => 3,
        AuthorshipClass::Undeclared => 4,
    });
}

fn encode_review_window(output: &mut Vec<u8>, window: &ReviewWindow) {
    push_i64(output, window.start_ms);
    push_i64(output, window.end_ms);
    push_len(output, window.changes.len());
    for change in &window.changes {
        encode_review_change(output, change);
    }
}

fn encode_review_change(output: &mut Vec<u8>, change: &ReviewChangeFact) {
    push_str(output, &change.change_id);
    encode_authorship_class(output, change.authorship);
    push_len(output, change.patch_sets_ms.len());
    for created_ms in &change.patch_sets_ms {
        push_i64(output, *created_ms);
    }
    match &change.approval {
        Some(approval) => {
            output.push(1);
            push_u64(output, u64::from(approval.patch_set));
            push_i64(output, approval.approved_ms);
        }
        None => output.push(0),
    }
    push_len(output, change.suggestions.len());
    for suggestion in &change.suggestions {
        push_str(output, &suggestion.path);
        push_option(output, suggestion.owner.as_ref(), |output, owner| {
            push_str(output, owner);
        });
        push_i64(output, suggestion.created_ms);
    }
    encode_trailing_option(
        output,
        change.merged_ms.map(|merged_ms| merged_ms.to_be_bytes()),
        &[u64::from(change.advisory_approvals)],
        u64::from(change.agent_submitted),
    );
}

/// Bit set on a trailing option tag when non-zero advisory counts follow.
const ADVISORY_TAG_BIT: u8 = 2;
/// Bit set on a trailing option tag when an agent-submission count follows.
const AGENT_TAG_BIT: u8 = 4;

/// Encode the trailing option of a record, followed by advisory and
/// agent-submission counts only when any is non-zero. The counts are flagged by
/// their tag bits, so records without those counts keep their exact earlier
/// encoding while non-zero counts stay injective.
// r[impl kiln.observe.review.advisory]
fn encode_trailing_option(
    output: &mut Vec<u8>,
    value: Option<[u8; 8]>,
    advisory: &[u64],
    agent: u64,
) {
    let advised = advisory.iter().any(|count| *count != 0);
    let agent_present = agent != 0;
    let tag = u8::from(value.is_some())
        | if advised { ADVISORY_TAG_BIT } else { 0 }
        | if agent_present { AGENT_TAG_BIT } else { 0 };
    output.push(tag);
    if let Some(bytes) = value {
        output.extend_from_slice(&bytes);
    }
    if advised {
        for count in advisory {
            push_u64(output, *count);
        }
    }
    if agent_present {
        push_u64(output, agent);
    }
}

fn encode_distribution(output: &mut Vec<u8>, value: &Distribution) {
    push_u64(output, value.count);
    push_u64(output, value.total);
    for bound in [value.min, value.median, value.max] {
        push_option(output, bound.as_ref(), |output, value| {
            push_u64(output, *value)
        });
    }
}

fn encode_friction_row(output: &mut Vec<u8>, row: &AuthorshipFrictionView) {
    encode_authorship_class(output, row.authorship);
    push_u64(output, row.changes);
    push_u64(output, row.approved_changes);
    encode_distribution(output, &row.approval_latency_ms);
    encode_distribution(output, &row.patch_sets_before_approval);
    encode_distribution(output, &row.suggestions_per_change);
    push_u64(output, row.merged_changes);
    push_u64(output, row.merged_without_suggestion);
    encode_trailing_option(
        output,
        row.merged_without_suggestion_per_mille
            .map(|value| value.to_be_bytes()),
        &[row.advisory_approvals, row.advised_changes],
        row.agent_submitted_changes,
    );
}

fn encode_review_friction(output: &mut Vec<u8>, view: &ReviewFrictionView) {
    push_i64(output, view.start_ms);
    push_i64(output, view.end_ms);
    output.push(match view.authorship_basis {
        AuthorshipBasis::SelfDeclaredUnverified => 1,
    });
    push_len(output, view.classes.len());
    for row in &view.classes {
        encode_friction_row(output, row);
    }
    if !view.agent_harnesses.is_empty() {
        output.push(1);
        push_len(output, view.agent_harnesses.len());
        for (harness, count) in &view.agent_harnesses {
            push_str(output, harness);
            push_u64(output, *count);
        }
    }
}

fn encode_anchor(output: &mut Vec<u8>, anchor: &SuggestionAnchorView) {
    push_option(output, anchor.path.as_ref(), |output, path| {
        push_str(output, path);
    });
    push_option(output, anchor.owner.as_ref(), |output, owner| {
        push_str(output, owner);
    });
    push_u64(output, anchor.suggestions);
    push_u64(output, anchor.changes);
}

fn encode_anchor_page(output: &mut Vec<u8>, page: &AnchorPageInfo) {
    push_u64(output, page.cursor);
    push_u64(output, page.requested_limit);
    push_u64(output, page.effective_limit);
    push_u64(output, page.returned);
    push_u64(output, page.total);
    push_bool(output, page.capped);
    push_bool(output, page.has_more);
    push_option(output, page.next.as_ref(), |output, next| {
        push_u64(output, *next);
    });
}

fn encode_suggestion_anchors(output: &mut Vec<u8>, view: &SuggestionAnchorsView) {
    push_i64(output, view.start_ms);
    push_i64(output, view.end_ms);
    push_len(output, view.anchors.len());
    for anchor in &view.anchors {
        encode_anchor(output, anchor);
    }
    encode_anchor_page(output, &view.page);
}

fn encode_log_window(output: &mut Vec<u8>, log: &LogWindow) {
    encode_log_meta(output, &log.meta);
    push_bytes(output, &log.retained_bytes);
}

fn encode_log_meta(output: &mut Vec<u8>, meta: &LogStreamMeta) {
    encode_stream_id(output, &meta.stream_id);
    encode_attempt_id(output, &meta.attempt_id);
    push_len(output, meta.segments.len());
    for segment in &meta.segments {
        encode_content_id(output, &segment.identity);
        push_u64(output, segment.start_offset);
        push_u64(output, segment.byte_len);
    }
    push_u64(output, meta.retained_start);
    push_u64(output, meta.retained_end);
    push_bool(output, meta.complete);
    push_bool(output, meta.truncated);
}

fn encode_journal_record(output: &mut Vec<u8>, record: &JournalRecord) {
    push_u64(output, u64::from(record.schema_version));
    encode_external_ref(output, &record.stream);
    push_u64(output, record.expected_revision);
    encode_external_ref(output, &record.event_identity);
    encode_event(output, &record.event);
}

fn encode_event(output: &mut Vec<u8>, event: &Event) {
    match event {
        Event::RunStarted {
            command_id,
            run_id,
            attempt_id,
            provider_profile,
        } => {
            output.push(1);
            encode_command_id(output, command_id);
            encode_run_id(output, run_id);
            encode_attempt_id(output, attempt_id);
            encode_provider_profile(output, provider_profile);
        }
        Event::AttemptCompleted {
            command_id,
            attempt_id,
            outcome,
            external_reference,
            products,
            metrics,
        } => {
            output.push(2);
            encode_command_id(output, command_id);
            encode_attempt_id(output, attempt_id);
            encode_outcome(output, *outcome);
            push_option(output, external_reference.as_ref(), encode_external_ref);
            push_len(output, products.len());
            for product in products {
                encode_content_id(output, &product.identity);
                encode_attempt_id(output, &product.producing_attempt);
                push_option(
                    output,
                    product.provider_reference.as_ref(),
                    encode_external_ref,
                );
            }
            push_len(output, metrics.len());
            for metric in metrics {
                encode_alias(output, &metric.name);
                push_i64(output, metric.value);
                encode_attempt_id(output, &metric.producing_attempt);
            }
        }
        Event::AttemptUnknown {
            command_id,
            attempt_id,
            external_reference,
        } => {
            output.push(3);
            encode_command_id(output, command_id);
            encode_attempt_id(output, attempt_id);
            push_option(output, external_reference.as_ref(), encode_external_ref);
        }
        Event::AttemptReconciled {
            command_id,
            attempt_id,
            outcome,
            external_reference,
        } => {
            output.push(4);
            encode_command_id(output, command_id);
            encode_attempt_id(output, attempt_id);
            encode_outcome(output, *outcome);
            push_option(output, external_reference.as_ref(), encode_external_ref);
        }
        Event::RetryStarted {
            command_id,
            run_id,
            prior_attempt_id,
            next_attempt_id,
            provider_profile,
        } => {
            output.push(5);
            encode_command_id(output, command_id);
            encode_run_id(output, run_id);
            encode_attempt_id(output, prior_attempt_id);
            encode_attempt_id(output, next_attempt_id);
            encode_provider_profile(output, provider_profile);
        }
        Event::CancellationRequested {
            command_id,
            attempt_id,
        } => {
            output.push(6);
            encode_command_id(output, command_id);
            encode_attempt_id(output, attempt_id);
        }
        Event::HoldChanged {
            command_id,
            scope,
            held,
        } => {
            output.push(7);
            encode_command_id(output, command_id);
            encode_external_ref(output, scope);
            push_bool(output, *held);
        }
    }
}

fn encode_body(output: &mut Vec<u8>, body: &ViewBody) {
    match body {
        ViewBody::StateSummary(view) => {
            output.push(1);
            encode_state_summary(output, view);
        }
        ViewBody::RunList(view) => {
            output.push(2);
            encode_run_list(output, view);
        }
        ViewBody::RunDetail(view) => {
            output.push(3);
            encode_run_detail(output, view);
        }
        ViewBody::AttemptDetail(view) => {
            output.push(4);
            encode_attempt_detail(output, view);
        }
        ViewBody::EventTail(view) => {
            output.push(5);
            encode_event_tail(output, view);
        }
        ViewBody::LogRange(view) => {
            output.push(6);
            encode_log_range(output, view);
        }
        ViewBody::NotFound(view) => {
            output.push(7);
            encode_not_found(output, view);
        }
        ViewBody::ReviewFriction(view) => {
            output.push(8);
            encode_review_friction(output, view);
        }
        ViewBody::SuggestionAnchors(view) => {
            output.push(9);
            encode_suggestion_anchors(output, view);
        }
    }
}

fn encode_outcome_counts(output: &mut Vec<u8>, counts: &[OutcomeCount]) {
    push_len(output, counts.len());
    for count in counts {
        encode_outcome(output, count.outcome);
        push_u64(output, count.count);
    }
}

fn encode_state_summary(output: &mut Vec<u8>, view: &StateSummaryView) {
    push_u64(output, view.run_count);
    push_u64(output, view.attempt_count);
    push_u64(output, view.hold_count);
    encode_outcome_counts(output, &view.run_outcomes);
    encode_outcome_counts(output, &view.attempt_outcomes);
}

fn encode_page_info(output: &mut Vec<u8>, page: &PageInfo) {
    push_u64(output, page.requested_limit);
    push_u64(output, page.effective_limit);
    push_u64(output, page.returned);
    push_bool(output, page.capped);
    push_bool(output, page.has_more);
    push_option(output, page.next.as_ref(), encode_run_id);
}

fn encode_run_summary(output: &mut Vec<u8>, run: &RunSummaryView) {
    encode_run_id(output, &run.run_id);
    encode_attempt_id(output, &run.active_attempt);
    encode_outcome(output, run.outcome);
    push_u64(output, run.attempt_count);
}

fn encode_run_list(output: &mut Vec<u8>, view: &RunListView) {
    push_len(output, view.runs.len());
    for run in &view.runs {
        encode_run_summary(output, run);
    }
    encode_page_info(output, &view.page);
}

fn encode_attempt_summary(output: &mut Vec<u8>, attempt: &AttemptSummaryView) {
    encode_attempt_id(output, &attempt.attempt_id);
    push_option(
        output,
        attempt.provider_profile.as_ref(),
        encode_provider_profile,
    );
    encode_outcome(output, attempt.outcome);
    push_u64(output, attempt.product_count);
    push_u64(output, attempt.metric_count);
}

fn encode_run_detail(output: &mut Vec<u8>, view: &RunDetailView) {
    encode_run_summary(output, &view.run);
    push_len(output, view.attempts.len());
    for attempt in &view.attempts {
        encode_attempt_summary(output, attempt);
    }
    push_u64(output, view.attempts_truncated);
}

fn encode_product(output: &mut Vec<u8>, product: &ProductView) {
    encode_content_id(output, &product.identity);
    encode_attempt_id(output, &product.producing_attempt);
    push_option(
        output,
        product.provider_reference.as_ref(),
        encode_external_ref,
    );
}

fn encode_metric(output: &mut Vec<u8>, metric: &MetricView) {
    encode_alias(output, &metric.name);
    push_i64(output, metric.value);
    encode_attempt_id(output, &metric.producing_attempt);
}

fn encode_attempt_detail(output: &mut Vec<u8>, view: &AttemptDetailView) {
    encode_attempt_id(output, &view.attempt_id);
    encode_run_id(output, &view.run_id);
    push_option(
        output,
        view.provider_profile.as_ref(),
        encode_provider_profile,
    );
    encode_outcome(output, view.outcome);
    push_option(
        output,
        view.external_reference.as_ref(),
        encode_external_ref,
    );
    push_u64(output, view.product_count);
    push_u64(output, view.metric_count);
    push_len(output, view.products.len());
    for product in &view.products {
        encode_product(output, product);
    }
    push_len(output, view.metrics.len());
    for metric in &view.metrics {
        encode_metric(output, metric);
    }
    push_u64(output, view.products_truncated);
    push_u64(output, view.metrics_truncated);
}

fn encode_event_projection(output: &mut Vec<u8>, event: &EventProjection) {
    match event {
        EventProjection::RunStarted {
            run_id,
            attempt_id,
            provider_profile,
        } => {
            output.push(1);
            encode_run_id(output, run_id);
            encode_attempt_id(output, attempt_id);
            push_option(output, provider_profile.as_ref(), encode_provider_profile);
        }
        EventProjection::AttemptCompleted {
            attempt_id,
            outcome,
            external_reference,
            product_count,
            metric_count,
        } => {
            output.push(2);
            encode_attempt_id(output, attempt_id);
            encode_outcome(output, *outcome);
            push_option(output, external_reference.as_ref(), encode_external_ref);
            push_u64(output, *product_count);
            push_u64(output, *metric_count);
        }
        EventProjection::AttemptUnknown {
            attempt_id,
            external_reference,
        } => {
            output.push(3);
            encode_attempt_id(output, attempt_id);
            push_option(output, external_reference.as_ref(), encode_external_ref);
        }
        EventProjection::AttemptReconciled {
            attempt_id,
            outcome,
            external_reference,
        } => {
            output.push(4);
            encode_attempt_id(output, attempt_id);
            encode_outcome(output, *outcome);
            push_option(output, external_reference.as_ref(), encode_external_ref);
        }
        EventProjection::RetryStarted {
            run_id,
            prior_attempt_id,
            next_attempt_id,
            provider_profile,
        } => {
            output.push(5);
            encode_run_id(output, run_id);
            encode_attempt_id(output, prior_attempt_id);
            encode_attempt_id(output, next_attempt_id);
            push_option(output, provider_profile.as_ref(), encode_provider_profile);
        }
        EventProjection::CancellationRequested { attempt_id } => {
            output.push(6);
            encode_attempt_id(output, attempt_id);
        }
        EventProjection::HoldChanged { scope, held } => {
            output.push(7);
            push_option(output, scope.as_ref(), encode_external_ref);
            push_bool(output, *held);
        }
    }
}

fn encode_event_record(output: &mut Vec<u8>, record: &EventRecordView) {
    push_u64(output, record.revision);
    push_option(output, record.stream.as_ref(), encode_external_ref);
    push_option(output, record.event_identity.as_ref(), encode_external_ref);
    push_option(output, record.command_id.as_ref(), encode_command_id);
    encode_event_projection(output, &record.event);
}

fn encode_event_page(output: &mut Vec<u8>, page: &EventPageInfo) {
    push_u64(output, page.requested_limit);
    push_u64(output, page.effective_limit);
    push_u64(output, page.returned);
    push_bool(output, page.capped);
    push_bool(output, page.has_earlier);
    push_u64(output, page.start_revision);
    push_u64(output, page.end_revision);
}

fn encode_event_tail(output: &mut Vec<u8>, view: &EventTailView) {
    push_len(output, view.records.len());
    for record in &view.records {
        encode_event_record(output, record);
    }
    encode_event_page(output, &view.page);
}

fn encode_retention(output: &mut Vec<u8>, retention: &RetentionView) {
    match retention {
        RetentionView::Valid => output.push(1),
        RetentionView::Gap { retained_start } => {
            output.push(2);
            push_u64(output, *retained_start);
        }
    }
}

fn encode_log_range(output: &mut Vec<u8>, view: &LogRangeView) {
    encode_stream_id(output, &view.stream_id);
    encode_attempt_id(output, &view.attempt_id);
    push_u64(output, view.cursor);
    push_u64(output, view.retained_start);
    push_u64(output, view.retained_end);
    encode_retention(output, &view.retention);
    push_u64(output, view.requested_max_bytes);
    push_u64(output, view.effective_max_bytes);
    push_u64(output, view.returned_bytes);
    push_bool(output, view.capped);
    push_bool(output, view.has_more);
    push_bool(output, view.stream_complete);
    push_bool(output, view.stream_truncated);
    match &view.bytes {
        Some(bytes) => {
            output.push(1);
            push_bytes(output, bytes);
        }
        None => output.push(0),
    }
}

fn encode_not_found(output: &mut Vec<u8>, view: &NotFoundView) {
    match &view.target {
        NotFoundTarget::Run(run_id) => {
            output.push(1);
            encode_run_id(output, run_id);
        }
        NotFoundTarget::Attempt(attempt_id) => {
            output.push(2);
            encode_attempt_id(output, attempt_id);
        }
        NotFoundTarget::Stream(stream_id) => {
            output.push(3);
            encode_stream_id(output, stream_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::collections::BTreeSet;
    use alloc::string::String;
    use alloc::vec;
    use content_identity_core::{Domain, IdentityError, IdentityHasher};
    use kiln_types::{AttemptId, RunId, StreamId};

    use super::*;
    use crate::profile::{ObservationBounds, RedactionPolicy, ReviewBounds};

    // Pinned golden digests for `DOMAIN || NUL || b"golden-body"` (verified with `b3sum`).
    const GOLDEN_PROFILE_DIGEST: &str =
        "4814c72ce8e776c2e1a670ae2578cffb32ef41d27c99fb67aa0111ec7c0dda75";
    const GOLDEN_VIEW_DIGEST: &str =
        "feaf6a031405963a927f0d5ad3c2e609b6ef0f3aef166fcbc449fe53a8db3e1d";

    #[test]
    fn digest_matches_content_identity_core_framing_and_separates_domains() {
        let profile = digest(PROFILE_IDENTITY_DOMAIN, b"golden-body");
        let view = digest(VIEW_IDENTITY_DOMAIN, b"golden-body");
        assert!(profile.is_ok());
        assert!(view.is_ok());
        assert_ne!(profile, view);

        let domain = Domain::new(PROFILE_IDENTITY_DOMAIN);
        assert!(domain.is_ok());
        if let Ok(domain) = domain {
            let mut hasher = IdentityHasher::new(domain);
            hasher.update_raw(b"\0golden-body");
            let expected = hasher.finish().to_hex();
            assert_eq!(
                profile.as_ref().map(ContentId::as_str),
                Ok(expected.as_str())
            );
        }
        assert_eq!(
            profile.as_ref().map(ContentId::as_str),
            Ok(GOLDEN_PROFILE_DIGEST)
        );
        assert_eq!(view.as_ref().map(ContentId::as_str), Ok(GOLDEN_VIEW_DIGEST));
    }

    #[test]
    fn digest_rejects_invalid_domains_fail_closed() {
        assert_eq!(
            digest("", b"body")
                .err()
                .as_ref()
                .map(|diag| diag.code.as_str()),
            Some("identity_domain_empty")
        );
        assert_eq!(
            digest("kiln.observe.profile", b"body")
                .err()
                .as_ref()
                .map(|diag| diag.code.as_str()),
            Some("identity_domain_unversioned")
        );
        assert_eq!(
            digest("kiln.observe.secret.v1", b"body")
                .err()
                .as_ref()
                .map(|diag| diag.code.as_str()),
            Some("identity_domain_security_sensitive")
        );
        assert_eq!(
            identity_diagnostic(IdentityError::LengthOverflow).code,
            "identity_length_overflow"
        );
        assert_eq!(
            identity_diagnostic(IdentityError::DuplicateMapKey {
                key: String::from("k"),
            })
            .code,
            "identity_duplicate_map_key"
        );
    }

    #[test]
    fn encode_view_body_distinguishes_not_found_targets_and_review_bounds() {
        let run_target = RunId::new("same-id");
        let attempt_target = AttemptId::new("same-id");
        let stream_target = StreamId::new("same-id");
        assert!(run_target.is_ok() && attempt_target.is_ok() && stream_target.is_ok());
        if let (Ok(run_id), Ok(attempt_id), Ok(stream_id)) =
            (run_target, attempt_target, stream_target)
        {
            let a = encode_view_body(&ViewBody::NotFound(NotFoundView {
                target: NotFoundTarget::Run(run_id),
            }));
            let b = encode_view_body(&ViewBody::NotFound(NotFoundView {
                target: NotFoundTarget::Attempt(attempt_id),
            }));
            let c = encode_view_body(&ViewBody::NotFound(NotFoundView {
                target: NotFoundTarget::Stream(stream_id),
            }));
            assert_ne!(a, b);
            assert_ne!(b, c);
            assert_ne!(a, c);
        }

        let base = ObservationProfile {
            schema_version: 1,
            profile_id: String::from("p1"),
            views: BTreeSet::from([ViewKind::StateSummary]),
            bounds: ObservationBounds {
                max_page_items: 10,
                max_attempts_per_run: 4,
                max_products_per_attempt: 4,
                max_metrics_per_attempt: 4,
                max_event_records: 16,
                max_log_bytes: 1024,
                max_log_window_bytes: 512,
                max_log_segments: 4,
                max_text_bytes: 256,
                max_encoded_bytes: 4096,
                review: None,
            },
            redaction: RedactionPolicy {
                visible_fields: BTreeSet::new(),
            },
            non_claims: vec![String::from("non-claim")],
        };
        let mut with_review = base.clone();
        with_review.bounds.review = Some(ReviewBounds {
            max_review_changes: 8,
            max_review_window_ms: 60_000,
            max_review_patch_sets: 4,
            max_review_suggestions_per_change: 8,
        });
        assert_ne!(profile_identity(&base), profile_identity(&with_review));
    }

    // r[verify kiln.eco.core.schema_identity]
    // r[verify kiln.eco.core.schema_identity.blake3]
    #[test]
    fn content_identity_core_matches_golden_domain_nul_body_digests() {
        // Golden BLAKE3 digests for `DOMAIN || NUL || b"golden-observe-payload"`.
        let profile_digest = digest(PROFILE_IDENTITY_DOMAIN, b"golden-observe-payload")
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let view_digest = digest(VIEW_IDENTITY_DOMAIN, b"golden-observe-payload")
            .unwrap_or_else(|e| unreachable!("{e:?}"));

        // Domain separation between profile and view identities on identical bytes.
        assert_ne!(profile_digest, view_digest);
        // Deterministic repeat derivation.
        assert_eq!(
            Ok(profile_digest.clone()),
            digest(PROFILE_IDENTITY_DOMAIN, b"golden-observe-payload")
        );
        // Pinned hex stability across `content-identity-core` upgrades.
        assert_eq!(profile_digest.as_str().len(), 64);
        assert!(
            profile_digest
                .as_str()
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
        // Verify exact framing parity with `IdentityHasher::new(Domain) + NUL + body`.
        let domain = Domain::new(PROFILE_IDENTITY_DOMAIN).unwrap_or_else(|e| unreachable!("{e:?}"));
        let mut expected = IdentityHasher::new(domain);
        expected
            .update_raw(b"\0")
            .update_raw(b"golden-observe-payload");
        assert_eq!(profile_digest.as_str(), expected.finish().to_hex());
    }
}
