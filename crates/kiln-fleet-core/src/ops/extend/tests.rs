use alloc::string::ToString;

struct SampleClaimArgs<'a> {
    hex_fill: char,
    tool: &'a str,
    host: &'a str,
    session: &'a str,
    fence: u64,
    expires_ms: u64,
    state: crate::claims::ClaimState,
}

fn sample_claim(args: SampleClaimArgs<'_>) -> crate::types::CoreResult<crate::claims::FleetClaim> {
    let hex: alloc::string::String = core::iter::repeat_n(args.hex_fill, 64).collect();
    let identity = crate::types::ContentId::from_blake3_hex(hex)?;
    let scope = crate::scope::FleetScope {
        target: crate::scope::FleetTarget::Repository("onixresearch/kiln".to_string()),
        path: crate::scope::ScopePath::Path("crates/kiln-fleet-core".to_string()),
    };
    Ok(crate::claims::FleetClaim {
        identity,
        scope,
        extra_scopes: alloc::vec::Vec::new(),
        holder: crate::claims::FleetAgent {
            tool: args.tool.to_string(),
            host: args.host.to_string(),
            session: args.session.to_string(),
        },
        purpose: "renewal test".to_string(),
        fence: args.fence,
        initial_fence: Some(args.fence),
        granted_ms: 1_000,
        expires_ms: args.expires_ms,
        state: args.state,
        attempt: None,
        claim_mirror: crate::claims::MirrorStatus::Pending,
        release_mirror: crate::claims::MirrorStatus::Pending,
        touched: alloc::vec::Vec::new(),
        pinned: alloc::vec::Vec::new(),
        carved_units: alloc::vec::Vec::new(),
        renew_count: 0,
        whole_reason: None,
        holder_pid: None,
        rex_block_id: None,
        last_heartbeat_ms: None,
        orphaned_since_ms: None,
    })
}

#[test]
fn classify_lease_urgency_covers_all_thresholds_and_ordering() {
    let now = 1_000_000;
    assert_eq!(
        super::classify_lease_urgency(now - 1, now),
        super::LeaseUrgency::Expired
    );
    assert_eq!(
        super::classify_lease_urgency(now, now),
        super::LeaseUrgency::Expired
    );
    assert_eq!(
        super::classify_lease_urgency(now + 1, now),
        super::LeaseUrgency::Critical
    );
    assert_eq!(
        super::classify_lease_urgency(now + super::CRITICAL_TTL_MS, now),
        super::LeaseUrgency::Critical
    );
    assert_eq!(
        super::classify_lease_urgency(now + super::CRITICAL_TTL_MS + 1, now),
        super::LeaseUrgency::ExpiringSoon
    );
    assert_eq!(
        super::classify_lease_urgency(now + super::EXPIRING_SOON_MS, now),
        super::LeaseUrgency::ExpiringSoon
    );
    assert_eq!(
        super::classify_lease_urgency(now + super::EXPIRING_SOON_MS + 1, now),
        super::LeaseUrgency::Healthy
    );
    assert!(super::LeaseUrgency::Healthy < super::LeaseUrgency::ExpiringSoon);
    assert!(super::LeaseUrgency::ExpiringSoon < super::LeaseUrgency::Critical);
    assert!(super::LeaseUrgency::Critical < super::LeaseUrgency::Expired);

    for (variant, expected_json) in [
        (super::LeaseUrgency::Healthy, "\"healthy\""),
        (super::LeaseUrgency::ExpiringSoon, "\"expiring_soon\""),
        (super::LeaseUrgency::Critical, "\"critical\""),
        (super::LeaseUrgency::Expired, "\"expired\""),
    ] {
        let encoded = serde_json::to_string(&variant).unwrap_or_default();
        assert_eq!(encoded, expected_json);
        assert_eq!(
            serde_json::from_str::<super::LeaseUrgency>(&encoded).ok(),
            Some(variant)
        );
    }
}

#[test]
fn recommended_renew_after_ms_enforces_floor_and_third_ratio() {
    assert_eq!(super::recommended_renew_after_ms(0), 1);
    assert_eq!(super::recommended_renew_after_ms(1), 1);
    assert_eq!(super::recommended_renew_after_ms(2), 1);
    assert_eq!(super::recommended_renew_after_ms(3), 1);
    assert_eq!(super::recommended_renew_after_ms(30 * 60 * 1_000), 600_000);
    assert_eq!(
        super::recommended_renew_after_ms(60 * 60 * 1_000),
        1_200_000
    );
}

#[test]
fn renewal_schedule_tracks_initial_fence_renewals_and_slow_requests() {
    let lease_ms = 900_000;
    let mut sched = super::RenewalSchedule::new(10_000, 10_050, lease_ms, 910_000, 42);
    assert_eq!(sched.fence, 42);
    assert_eq!(sched.initial_fence, 42);
    assert_eq!(sched.next_renew_ms, 310_050);
    assert!(!sched.should_renew(310_049));
    assert!(sched.should_renew(310_050));
    assert!(!sched.is_expired(909_999));
    assert!(sched.is_expired(910_000));
    assert_eq!(sched.remaining_ms(10_000), 900_000);
    assert_eq!(sched.remaining_ms(950_000), 0);
    assert_eq!(sched.time_until_next_renew_ms(10_050), 300_000);
    assert_eq!(sched.time_until_next_renew_ms(400_000), 0);
    assert_eq!(sched.urgency(10_000), super::LeaseUrgency::ExpiringSoon);
    assert_eq!(sched.urgency(730_000), super::LeaseUrgency::Critical);
    assert_eq!(sched.urgency(910_000), super::LeaseUrgency::Expired);
    assert_eq!(
        sched.next_action(20_000),
        super::RenewalAction::WaitUntilMs(310_050)
    );

    assert_eq!(
        sched.record_transient_error(310_050),
        super::RenewalAction::RetryAfterMs(super::UNREACHABLE_RETRY_MS)
    );
    assert_eq!(sched.consecutive_errors, 1);
    assert_eq!(sched.next_renew_ms, 320_050);

    sched.record_renewed(320_050, 320_100, 43, 1_220_050);
    assert_eq!(sched.fence, 43);
    assert_eq!(sched.initial_fence, 42);
    assert_eq!(sched.consecutive_errors, 0);
    assert_eq!(sched.expires_ms, 1_220_050);
    assert_eq!(sched.next_renew_ms, 620_100);

    let slow = super::RenewalSchedule::new(10_000, 510_000, lease_ms, 910_000, 7);
    assert_eq!(slow.next_renew_ms, 610_000);
    let clamped = super::RenewalSchedule::new(10_000, 10_050, 7_200_000, 1_810_000, 9);
    assert_eq!(clamped.next_renew_ms, 1_810_000);
}

#[test]
fn renewal_schedule_transient_error_short_lease_and_expiry_and_conflict() {
    let mut short = super::RenewalSchedule::new(1_000, 1_000, 12_000, 13_000, 5);
    assert_eq!(short.next_renew_ms, 5_000);
    assert_eq!(
        short.record_transient_error(5_000),
        super::RenewalAction::RetryAfterMs(4_000)
    );
    assert_eq!(short.next_renew_ms, 9_000);
    assert_eq!(short.consecutive_errors, 1);

    assert_eq!(
        short.record_transient_error(11_500),
        super::RenewalAction::RetryAfterMs(1_500)
    );
    assert_eq!(short.next_renew_ms, 13_000);
    assert_eq!(short.consecutive_errors, 2);

    assert_eq!(
        short.record_transient_error(13_000),
        super::RenewalAction::Expired
    );
    assert!(short.stopped);
    assert!(!short.should_renew(13_000));
    assert_eq!(short.next_action(13_000), super::RenewalAction::Expired);
    assert_eq!(
        short.record_transient_error(14_000),
        super::RenewalAction::Expired
    );

    let mut live = super::RenewalSchedule::new(1_000, 1_000, 900_000, 901_000, 11);
    assert_eq!(live.record_fatal_conflict(), super::RenewalAction::Stopped);
    assert!(live.stopped);
    assert!(!live.should_renew(500_000));
    assert_eq!(live.next_action(500_000), super::RenewalAction::Stopped);
    assert_eq!(
        live.record_transient_error(500_000),
        super::RenewalAction::Stopped
    );
}

#[test]
fn should_renew_pane_lease_handles_none_expired_and_threshold() {
    let lease_ms = 90_000;
    assert!(!super::should_renew_pane_lease(None, lease_ms, 50_000));
    assert!(!super::should_renew_pane_lease(
        Some(50_000),
        lease_ms,
        50_000
    ));
    assert!(!super::should_renew_pane_lease(
        Some(49_999),
        lease_ms,
        50_000
    ));
    assert!(!super::should_renew_pane_lease(
        Some(80_001),
        lease_ms,
        50_000
    ));
    assert!(super::should_renew_pane_lease(
        Some(80_000),
        lease_ms,
        50_000
    ));
    assert!(super::should_renew_pane_lease(
        Some(50_001),
        lease_ms,
        50_000
    ));
    assert!(super::should_renew_pane_lease(Some(101), 0, 100));
    assert!(!super::should_renew_pane_lease(Some(102), 0, 100));
}

fn open_claim(
    hex_fill: char,
    holder: (&str, &str, &str),
    fence: u64,
    expires_ms: u64,
    state: crate::claims::ClaimState,
) -> crate::types::CoreResult<crate::claims::FleetClaim> {
    sample_claim(SampleClaimArgs {
        hex_fill,
        tool: holder.0,
        host: holder.1,
        session: holder.2,
        fence,
        expires_ms,
        state,
    })
}

fn sample_claim_set(
    now: u64,
) -> crate::types::CoreResult<alloc::vec::Vec<crate::claims::FleetClaim>> {
    let open = crate::claims::ClaimState::Open;
    let released = crate::claims::ClaimState::Released {
        at_ms: 9_000,
        note: "done".to_string(),
    };
    let expired = crate::claims::ClaimState::Expired { at_ms: 9_500 };
    let codex = ("codex", "aspen3", "sess-1");
    Ok(alloc::vec![
        open_claim('b', codex, 12, 20_000, open.clone())?,
        open_claim('a', codex, 9, 15_000, open.clone())?,
        open_claim('c', ("omp", "aspen3", "sess-1"), 15, 25_000, open.clone())?,
        open_claim('d', codex, 16, now, open.clone())?,
        open_claim('e', codex, 17, 30_000, released)?,
        open_claim('f', codex, 18, 30_000, expired)?,
        open_claim(
            '1',
            ("codex", "britton-desktop", "sess-1"),
            19,
            30_000,
            open.clone()
        )?,
        open_claim('2', ("codex", "aspen3", "sess-2"), 20, 30_000, open)?,
    ])
}

#[test]
fn session_claims_to_renew_filters_live_matches_and_sorts_deterministically()
-> crate::types::CoreResult<()> {
    let now = 10_000;
    let claims = sample_claim_set(now)?;
    let id_a: alloc::string::String = core::iter::repeat_n('a', 64).collect();
    let id_b: alloc::string::String = core::iter::repeat_n('b', 64).collect();
    let id_c: alloc::string::String = core::iter::repeat_n('c', 64).collect();

    assert_eq!(
        super::session_claims_to_renew(&claims, "aspen3", "sess-1", Some("codex"), now),
        alloc::vec![(id_a.clone(), 9), (id_b.clone(), 12)]
    );
    assert_eq!(
        super::session_claims_to_renew(&claims, "aspen3", "sess-1", None, now),
        alloc::vec![(id_a, 9), (id_b, 12), (id_c, 15)]
    );
    assert!(super::session_claims_to_renew(&claims, "", "sess-1", None, now).is_empty());
    assert!(super::session_claims_to_renew(&claims, "aspen3", "", None, now).is_empty());
    assert!(super::session_claims_to_renew(&claims, "aspen3", "sess-1", Some(""), now).is_empty());
    assert!(super::session_claims_to_renew(&claims, "aspen3", "missing", None, now).is_empty());
    Ok(())
}

#[test]
fn chaos_regressions_expired_never_should_renew_and_stopped_is_absorbing() {
    let mut sched = super::RenewalSchedule::new(1_000, 1_050, 60_000, 61_000, 7);
    assert!(sched.should_renew(25_000));
    assert!(!sched.should_renew(61_000));
    assert!(!sched.should_renew(99_000));

    assert_eq!(sched.record_fatal_conflict(), super::RenewalAction::Stopped);
    sched.record_renewed(25_000, 25_050, 8, 85_000);
    assert!(sched.stopped);
    assert_eq!(sched.fence, 7);
    assert_eq!(sched.expires_ms, 61_000);
}
