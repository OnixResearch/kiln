//! Unit tests for URI roundtrips, responsive tiers, and Tier-1 / Tier-2b safety promotion.

pub(super) fn sample_blake3(ch: char) -> alloc::string::String {
    core::iter::repeat_n(ch, 64).collect()
}

pub(super) fn fresh_operator_state(width_px: u16, now_ms: u64) -> super::WorkspaceState {
    let mut state = super::WorkspaceState::new(width_px);
    state.reduce(
        super::UiEvent::SetOperatorAuthority { can_operate: true },
        now_ms,
    );
    state.reduce(super::UiEvent::SseStatusChanged { connected: true }, now_ms);
    let active = state.active_buffer();
    state.reduce(
        super::UiEvent::BufferObserved {
            uri: active,
            observed_at_ms: now_ms,
        },
        now_ms,
    );
    state
}

#[test]
fn buffer_uri_round_trips_and_rejects_malformed_inputs() {
    let id = sample_blake3('a');
    let claim = crate::locator::BufferUri::Claim {
        id: id.clone(),
        fence: 1103,
    };
    let query = claim.to_query_string(crate::locator::Perspective::CiFleet);
    let parsed = crate::locator::BufferUri::from_query_string(&query);
    assert_eq!(parsed, Ok((crate::locator::Perspective::CiFleet, claim)));

    assert_eq!(
        crate::locator::BufferUri::parse_uri("kiln://attempt/not-hex"),
        Err(crate::locator::UriError::InvalidBlake3)
    );
    assert_eq!(
        crate::locator::BufferUri::parse_uri(&alloc::format!("kiln://claim/{id}@0")),
        Err(crate::locator::UriError::InvalidFence)
    );
    assert_eq!(
        crate::locator::BufferUri::parse_uri("http://example.com/triage"),
        Err(crate::locator::UriError::UnknownSchemeOrKind)
    );
    assert_eq!(
        crate::locator::BufferUri::parse_uri("kiln://machine/bad\nname"),
        Err(crate::locator::UriError::InvalidCharacters)
    );
}

#[test]
fn responsive_tiers_adapt_for_phone_laptop_and_wide() {
    let phone = super::WorkspaceState::new(390);
    assert_eq!(phone.viewport_tier, crate::geom::ViewportTier::Phone);
    assert_eq!(phone.layout.pane_count(), 1);
    assert_eq!(phone.frame().pane_header_px, crate::geom::TOUCH_TARGET_PX);

    let laptop = super::WorkspaceState::new(1280);
    assert_eq!(laptop.viewport_tier, crate::geom::ViewportTier::Laptop);
    assert_eq!(laptop.layout.pane_count(), 2);
    assert_eq!(laptop.frame().pane_header_px, crate::geom::PANE_HEADER_PX);

    let wide = super::WorkspaceState::new(1920);
    assert_eq!(wide.viewport_tier, crate::geom::ViewportTier::Wide);
    assert_eq!(wide.layout.pane_count(), 4);
    assert_eq!(
        wide.frame().active_focus_border,
        crate::geom::TokenRole::FocusInkBorder
    );
    assert_ne!(
        wide.frame().active_focus_border,
        crate::geom::TokenRole::BrandIdentity
    );
}

#[test]
fn single_claim_renew_is_tier1_instant_and_multi_claim_promotes_to_tier2b() {
    let now = 100_000;
    let mut state = fresh_operator_state(1280, now);
    let c1 = crate::pick::TypedRef::new(
        crate::locator::ObjectKind::Claim,
        sample_blake3('a'),
        Some(1101),
    );
    let c2 = crate::pick::TypedRef::new(
        crate::locator::ObjectKind::Claim,
        sample_blake3('b'),
        Some(1102),
    );

    state.reduce(
        super::UiEvent::CursorChanged {
            target: Some(c1.clone()),
            run_outcome: None,
        },
        now,
    );
    let eff = state.reduce(
        super::UiEvent::Key(crate::bindings::KeyEvent::char('r')),
        now,
    );
    assert!(matches!(
        eff.first(),
        Some(crate::engine::UiEffect::DispatchMutation {
            verb: crate::policy::Verb::RenewClaim30m,
            ..
        })
    ));
    assert!(state.pending_mutation.is_some());

    let req_id = state
        .pending_mutation
        .as_ref()
        .map(|p| p.request_id.clone())
        .unwrap_or_default();
    let settled = state.reduce(
        super::UiEvent::MutationSettled {
            request_id: req_id,
            target_id: c1.id.clone(),
            fence: Some(1101),
            status: crate::policy::ReceiptStatus::Succeeded,
        },
        now + 50,
    );
    assert!(matches!(
        settled.first(),
        Some(crate::engine::UiEffect::AdvanceCursorAfterSuccess { .. })
    ));

    state.selection.toggle(c1);
    state.selection.toggle(c2);
    let eff2 = state.reduce(
        super::UiEvent::Key(crate::bindings::KeyEvent::char('r')),
        now + 100,
    );
    assert!(eff2.is_empty());
    assert_eq!(state.mode, crate::bindings::Mode::Command);
    assert!(matches!(
        state.dock,
        crate::geom::Layer1Dock::Tier2bConfirm {
            verb: crate::policy::Verb::RenewClaim30m,
            ..
        }
    ));
}
