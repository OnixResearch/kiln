//! Pure claim-article filtering and fleet mirror message-id reconciliation.

/// Open `CLAIM` articles in `articles` from authors other than
/// `own_address`, younger than the stale bound and not referenced by a
/// `RELEASE`, whose scope parses as a fleet scope.
#[must_use]
pub fn foreign_claims(
    articles: &[kiln_adapter_swarm::Article],
    own_address: &str,
    now_ms: u64,
) -> Vec<kiln_fleet_core::ForeignClaim> {
    let released: std::collections::BTreeSet<&str> = articles
        .iter()
        .filter(|article| {
            matches!(
                kiln_impl_core::swarm::parse_subject(&article.subject),
                kiln_impl_core::swarm::ClaimArticle::Release(_)
            )
        })
        .filter(|article| kiln_impl_core::swarm::parse_rfc2822_ms(&article.date).is_some())
        .flat_map(|article| article.references.split_whitespace())
        .collect();
    articles
        .iter()
        .filter_map(|article| {
            let kiln_impl_core::swarm::ClaimArticle::Claim(scope) =
                kiln_impl_core::swarm::parse_subject(&article.subject)
            else {
                return None;
            };
            let date_unix_ms = kiln_impl_core::swarm::parse_rfc2822_ms(&article.date)?;
            if kiln_impl_core::swarm::from_address(&article.from).eq_ignore_ascii_case(own_address)
                || released.contains(article.message_id.as_str())
                || now_ms.saturating_sub(date_unix_ms) > kiln_fleet_core::FOREIGN_CLAIM_STALE_MS
            {
                return None;
            }
            let scope = kiln_fleet_core::parse_scope(&scope.repository, &scope.scope).ok()?;
            Some(kiln_fleet_core::ForeignClaim {
                scope,
                message_id: article.message_id.clone(),
                author: article.from.clone(),
                date_unix_ms,
            })
        })
        .collect()
}

/// Message ids learned for our posts whose id is not yet recorded:
/// `(claim, release, message_id)`. Each article is used for at most one
/// post, the earliest one at or after the post's reference time matching the
/// post's exact fence (`initial_fence()` for `CLAIM`, `fence` for `RELEASE`).
#[must_use]
pub fn learned_message_ids(
    registry: &kiln_fleet_core::FleetClaimRegistry,
    articles: &[kiln_adapter_swarm::Article],
    own_address: &str,
) -> Vec<(kiln_types::ContentId, bool, String)> {
    let mut used: std::collections::BTreeSet<String> = registry
        .claims
        .values()
        .flat_map(|claim| [&claim.claim_mirror, &claim.release_mirror])
        .filter_map(|status| match status {
            kiln_fleet_core::MirrorStatus::Posted {
                message_id: Some(id),
            } => Some(id.clone()),
            kiln_fleet_core::MirrorStatus::Pending
            | kiln_fleet_core::MirrorStatus::Posted { message_id: None }
            | kiln_fleet_core::MirrorStatus::Failed
            | kiln_fleet_core::MirrorStatus::Unknown => None,
        })
        .collect();
    let max_learned = registry.claims.len().saturating_mul(2);
    let mut learned = Vec::with_capacity(max_learned);
    for claim in registry.claims.values() {
        let release_at = match &claim.state {
            kiln_fleet_core::ClaimState::Released { at_ms, .. }
            | kiln_fleet_core::ClaimState::Expired { at_ms } => Some(*at_ms),
            kiln_fleet_core::ClaimState::Open => None,
        };
        let posts = [
            (
                false,
                &claim.claim_mirror,
                Some(claim.granted_ms),
                kiln_fleet_core::ClaimVerb::Claim,
                claim.initial_fence(),
            ),
            (
                true,
                &claim.release_mirror,
                release_at,
                kiln_fleet_core::ClaimVerb::Release,
                claim.fence,
            ),
        ];
        for (is_release, status, reference, verb, expected_fence) in posts {
            if learned.len() >= max_learned {
                break;
            }
            let Some(reference) = reference else {
                continue;
            };
            if !matches!(
                status,
                kiln_fleet_core::MirrorStatus::Unknown
                    | kiln_fleet_core::MirrorStatus::Posted { message_id: None }
            ) {
                continue;
            }
            if let Some(message_id) = find_matching_article_id(
                articles,
                &ArticleMatchCriteria {
                    subject: &kiln_fleet_core::scope_subject(verb, &claim.scope),
                    own_address,
                    expected_fence,
                    reference,
                },
                &used,
            ) {
                used.insert(message_id.clone());
                learned.push((claim.identity.clone(), is_release, message_id));
            }
        }
    }
    learned
}

struct ArticleMatchCriteria<'a> {
    subject: &'a str,
    own_address: &'a str,
    expected_fence: u64,
    reference: u64,
}

fn find_matching_article_id(
    articles: &[kiln_adapter_swarm::Article],
    criteria: &ArticleMatchCriteria<'_>,
    used: &std::collections::BTreeSet<String>,
) -> Option<String> {
    articles
        .iter()
        .filter(|article| {
            article.subject == criteria.subject
                && kiln_impl_core::swarm::from_address(&article.from)
                    .eq_ignore_ascii_case(criteria.own_address)
                && fleet_fence(&article.body) == Some(criteria.expected_fence)
                && !used.contains(&article.message_id)
        })
        .filter_map(|article| {
            Some((
                kiln_impl_core::swarm::parse_rfc2822_ms(&article.date)?,
                article,
            ))
        })
        .filter(|(date, _)| {
            date.saturating_add(super::client::ARTICLE_CLOCK_SKEW_MS) >= criteria.reference
        })
        .min_by_key(|(date, article)| (*date, article.number))
        .map(|(_, article)| article.message_id.clone())
}

fn fleet_fence(body: &str) -> Option<u64> {
    let mut lines = body.lines();
    let summary = lines.next()?;
    let holder = if summary.starts_with("Claiming ") {
        lines.next()?.strip_prefix("purpose: ")?;
        lines.next()?
    } else if summary.starts_with("Releasing ") {
        lines.next()?
    } else {
        return None;
    };
    holder.strip_prefix("holder: ")?;
    lines.next()?.strip_prefix("fence: ")?.parse().ok()
}

/// The mirror status recorded for one post receipt; `None` leaves the post
/// pending because nothing reached the server.
#[must_use]
pub fn mirror_status(
    receipt: kiln_adapter_swarm::PostReceipt,
) -> Option<kiln_fleet_core::MirrorStatus> {
    match receipt.outcome {
        kiln_adapter_swarm::PostOutcome::Accepted => Some(kiln_fleet_core::MirrorStatus::Posted {
            message_id: receipt.message_id,
        }),
        kiln_adapter_swarm::PostOutcome::Rejected => Some(kiln_fleet_core::MirrorStatus::Failed),
        kiln_adapter_swarm::PostOutcome::Unknown => Some(kiln_fleet_core::MirrorStatus::Unknown),
        kiln_adapter_swarm::PostOutcome::Unavailable => None,
    }
}
