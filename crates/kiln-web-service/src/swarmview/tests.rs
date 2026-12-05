fn sample_run_with_xss() -> Result<kiln_core::fleet::SwarmRun, String> {
    let config = kiln_core::fleet::SwarmRunConfig {
        title: "Swarm <script>alert('title')</script>".to_owned(),
        envelope: kiln_core::fleet::SwarmEnvelope {
            allowed_scopes: vec![
                kiln_core::fleet::parse_scope_text("OnixResearch/kiln crates/kiln-core")
                    .map_err(|e| format!("{e:?}"))?,
            ],
        },
        max_concurrency: 4,
        max_repair_rounds: 2,
        budget_ceiling_units: 500,
        stale_after_ms: 60_000,
    };
    let (_, run) = kiln_core::fleet::create_swarm_run(
        &kiln_core::fleet::SwarmLedger::default(),
        config,
        1_000,
    )
    .map_err(|e| format!("{e:?}"))?;
    let claims = kiln_core::fleet::FleetClaimRegistry::default();
    let run = spawn_sample_members(&run, &claims)?;
    let (run, _) = kiln_core::fleet::post_to_board(
        &run,
        kiln_core::fleet::BoardPostInput {
            sender: "author-1".to_owned(),
            kind: kiln_core::fleet::BoardPostKind::Handoff,
            mentions: vec![kiln_core::fleet::MentionTarget::Member(
                "verifier".to_owned(),
            )],
            body: "Review <script>evil()</script> & \"quotes\"".to_owned(),
            in_reply_to: None,
            candidate_commit: None,
            now_ms: 1_300,
        },
    )
    .map_err(|e| format!("{e:?}"))?;
    let (run, _) = kiln_core::fleet::update_member_state(
        &run,
        "author-1",
        kiln_core::fleet::SwarmMemberState::PausedQuota {
            checkpoint_commit: None,
            board_cursor: 3,
            reason: "quota <svg onload=alert(2)>".to_owned(),
            paused_ms: 1_400,
        },
        15,
        1_400,
    )
    .map_err(|e| format!("{e:?}"))?;
    Ok(run)
}

fn spawn_sample_members(
    run: &kiln_core::fleet::SwarmRun,
    claims: &kiln_core::fleet::FleetClaimRegistry,
) -> Result<kiln_core::fleet::SwarmRun, String> {
    let scope = kiln_core::fleet::parse_scope_text("OnixResearch/kiln crates/kiln-core/src/fleet")
        .map_err(|e| format!("{e:?}"))?;
    let (run, _, _) = kiln_core::fleet::admit_spawn(
        run,
        None,
        kiln_core::fleet::SpawnMemberRequest {
            name: "author-1".to_owned(),
            role: kiln_core::fleet::SwarmRole::Author,
            host: "aspen3".to_owned(),
            harness: "omp".to_owned(),
            model: "gpt-5".to_owned(),
            scope: Some(scope),
            brief: "Own <img src=x onerror=alert(1)>".to_owned(),
            attempt: None,
            claim_identity: None,
            claim_fence: None,
        },
        claims,
        1_100,
    )
    .map_err(|e| format!("{e:?}"))?;
    let (run, _, _) = kiln_core::fleet::admit_spawn(
        &run,
        None,
        kiln_core::fleet::SpawnMemberRequest {
            name: "verifier".to_owned(),
            role: kiln_core::fleet::SwarmRole::Verifier,
            host: "aspen2".to_owned(),
            harness: "claude-code".to_owned(),
            model: "claude-opus-4-6".to_owned(),
            scope: None,
            brief: "Verify read-only".to_owned(),
            attempt: None,
            claim_identity: None,
            claim_fence: None,
        },
        claims,
        1_200,
    )
    .map_err(|e| format!("{e:?}"))?;
    Ok(run)
}

#[test]
// r[verify kiln.fleet.swarm.console]
// r[verify kiln.fleet.swarm.console.scenario.escaping_and_replay]
fn html_rendering_escapes_xss_has_zero_cdn_and_supports_replay_cursor() -> Result<(), String> {
    let run = sample_run_with_xss()?;

    let list_html = super::render_swarm_list_html(std::slice::from_ref(&run));
    assert!(!list_html.contains("<script>"));
    assert!(list_html.contains("&lt;script&gt;alert(&#39;title&#39;)&lt;/script&gt;"));
    assert!(list_html.contains("href=\"/cockpit/\""));
    assert!(!list_html.contains("http://"));
    assert!(!list_html.contains("https://"));

    // Full detail view at head (seq 3).
    let full_html = super::render_swarm_detail_html(&run, None);
    assert!(full_html.contains("href=\"/cockpit/\""));
    assert!(!full_html.contains("<script>"));
    assert!(!full_html.contains("<img "));
    assert!(!full_html.contains("<svg onload="));
    assert!(full_html.contains("&lt;script&gt;evil()&lt;/script&gt; &amp; &quot;quotes&quot;"));
    assert!(full_html.contains("&lt;img src=x onerror=alert(1)&gt;"));
    assert!(full_html.contains("&lt;svg onload=alert(2)&gt;"));
    assert!(full_html.contains("author-1"));
    assert!(full_html.contains("verifier"));
    assert!(!full_html.contains("http://"));
    assert!(!full_html.contains("https://"));
    // At seq 3, author-1 -> verifier edge exists, and SVG node title + text y-coord are accurate.
    assert!(full_html.contains("author-1 -&gt; verifier (weight 1)"));
    assert!(full_html.contains("<title>author-1 (author, posts=1, in=1, out=1)</title>"));
    assert!(full_html.contains("<title>verifier (verifier, posts=0, in=2, out=0)</title>"));
    // Two nodes sit on a circle of radius 88 around y=130 -> y=42.0 (text y=45.0) and y=218.0 (text y=221.0).
    assert!(full_html.contains("y=\"45.0\""));
    assert!(full_html.contains("y=\"221.0\""));

    // Replay at seq 2 excludes post #3 and its author-1 -> verifier edge!
    let replayed = super::render_swarm_detail_html(&run, Some(2));
    assert!(!replayed.contains("author-1 -&gt; verifier"));
    assert!(!replayed.contains("evil()"));
    assert!(replayed.contains("up_to_seq=2\" class=\"active\""));

    // NASA-1975 identity congruence & mobile scroll wrappers.
    assert!(list_html.contains("href=\"/identity.css\""));
    assert!(list_html.contains("class=\"bar kiln-rule\""));
    assert!(list_html.contains("class=\"brand-mark\""));
    assert!(list_html.contains("class=\"tbl-wrap\""));
    assert!(full_html.contains("href=\"/identity.css\""));
    assert!(full_html.contains("class=\"bar kiln-rule\""));
    assert!(full_html.contains("class=\"brand-mark\""));
    assert!(full_html.contains("class=\"tbl-wrap\""));
    assert!(!super::SWARM_VIEW_CSS.contains('#'));
    assert!(!super::SWARM_VIEW_CSS.contains("border-radius:6px"));
    assert!(!super::SWARM_VIEW_CSS.contains("border-radius:999px"));
    assert!(!crate::cockpit::COCKPIT_CSS.contains('#'));
    Ok(())
}
