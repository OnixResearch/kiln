#[test]
fn core_observation_pins_version_and_refuses_ambiguous_hosts() {
    let mut value = super::document();
    for accepted in ["0.1.18", "0.1.19", "0.1.20"] {
        super::set(
            &mut value,
            "/herdr_core",
            serde_json::json!({"socket":"/run/kiln/core.sock","version":accepted,"hosts":{"britton-desktop":"","aspen3":"west"}}),
        );
        assert!(super::parse(&value).is_ok(), "{accepted}");
    }
    super::set(
        &mut value,
        "/herdr_core",
        serde_json::json!({"socket":"/run/kiln/core.sock","version":"0.1.19","hosts":{"britton-desktop":"","aspen3":"west"}}),
    );
    for (field, invalid) in [
        ("socket", serde_json::json!("relative.sock")),
        ("version", serde_json::json!("0.2.0")),
        ("version", serde_json::json!("")),
        ("version", serde_json::json!("0.1.")),
        ("version", serde_json::json!("0.1.19-dev")),
        ("version", serde_json::json!("0.1.abc")),
        ("version", serde_json::json!("1.0.0")),
        (
            "hosts",
            serde_json::json!({"britton-desktop":"west","aspen3":"west"}),
        ),
        ("hosts", serde_json::json!({"not-enrolled":"west"})),
    ] {
        let mut rejected = value.clone();
        super::set(
            &mut rejected,
            &format!("/herdr_core/{field}"),
            invalid.clone(),
        );
        assert!(super::parse(&rejected).is_err(), "{field}={invalid}");
    }
}

#[test]
fn the_positive_document_is_admitted_with_defaults() -> Result<(), String> {
    let config = super::parse(&super::document())?;
    assert_eq!(
        config.policy.attempt_lease_ms,
        kiln_fleet_core::DEFAULT_ATTEMPT_LEASE_MS
    );
    assert_eq!(
        config.policy.claim_lease_ms,
        kiln_fleet_core::DEFAULT_CLAIM_LEASE_MS
    );
    assert!(config.is_operator("britton-desktop"));
    assert!(!config.is_operator("aspen3"));
    assert_eq!(
        config.machines().into_iter().collect::<Vec<_>>(),
        vec!["aspen3", "britton-desktop"]
    );
    let mut minimal = super::document();
    if let Some(object) = minimal.as_object_mut() {
        object.remove("decision_group");
        object.remove("policy");
    }
    super::set(&mut minimal, "/swarm", serde_json::Value::Null);
    let minimal = super::parse(&minimal)?;
    assert_eq!(minimal.decision_group, super::super::DEFAULT_DECISION_GROUP);
    assert!(minimal.active_swarm().is_none());
    Ok(())
}

#[test]
fn invalid_core_fields_are_refused() {
    for (pointer, value) in [
        ("/schema", serde_json::json!("kiln.fleet.v2")),
        ("/machine", serde_json::json!("Britton")),
        ("/listen", serde_json::json!([])),
        ("/listen", serde_json::json!(["0.0.0.0:8095"])),
        ("/listen", serde_json::json!(["192.168.1.2:8095"])),
        ("/listen", serde_json::json!(["localhost:8095"])),
        (
            "/listen",
            serde_json::json!(["127.0.0.1:8095", "127.0.0.1:8095"]),
        ),
        ("/operators", serde_json::json!(["aspen9"])),
        ("/peers", serde_json::json!({"node": "Aspen"})),
        ("/tailscale", serde_json::json!("tailscale")),
        ("/implementer/database", serde_json::json!("/a/../b")),
        ("/decision_group", serde_json::json!("bots general")),
    ] {
        assert!(
            super::is_refused(|doc| super::set(doc, pointer, value.clone())),
            "{pointer}={value}"
        );
    }
    assert!(super::is_refused(|value| {
        if let Some(object) = value.as_object_mut() {
            object.insert("unknown".into(), serde_json::json!(1));
        }
    }));
}

#[test]
fn invalid_policy_dispatch_and_capture_fields_are_refused() {
    for (pointer, value) in [
        ("/policy/max_nudges", serde_json::json!(99)),
        ("/policy/stale_keep_waiting_leases", serde_json::json!(0)),
        ("/policy/claim_lease_ms", serde_json::json!(1)),
        ("/dispatch/kinds", serde_json::json!([])),
        ("/dispatch/kinds", serde_json::json!(["gemini"])),
        ("/dispatch/kinds", serde_json::json!(["omp", "omp"])),
        ("/capture", serde_json::Value::Null),
        (
            "/capture/verify_argv",
            serde_json::json!(["relative", "{attempt}"]),
        ),
        (
            "/capture/verify_argv",
            serde_json::json!(["/bin/v", "--attempt={attempt}"]),
        ),
        (
            "/capture/verify_argv",
            serde_json::json!(["/bin/v", "{secret}"]),
        ),
        (
            "/capture/repositories",
            serde_json::json!({"not-a-repository": {"authority": "/a.json"}}),
        ),
    ] {
        assert!(
            super::is_refused(|doc| super::set(doc, pointer, value.clone())),
            "{pointer}={value}"
        );
    }
    let mut claims_only = super::document();
    super::set(
        &mut claims_only,
        "/dispatch",
        serde_json::json!({"enabled": false, "kinds": []}),
    );
    super::set(&mut claims_only, "/capture", serde_json::Value::Null);
    assert!(super::parse(&claims_only).is_ok());
}

#[test]
fn kiln_must_post_with_its_own_from_address() {
    for from in [
        "britton <britton-desktop@swarm.local>",
        "aspen3@swarm.local",
        "x <ASPEN3@SWARM.LOCAL>",
    ] {
        assert!(
            super::is_refused(|value| super::set(value, "/swarm/from", serde_json::json!(from))),
            "{from}"
        );
    }
    let mut other = super::document();
    super::set(
        &mut other,
        "/swarm/from",
        serde_json::json!("kiln-desktop <kiln-desktop@swarm.local>"),
    );
    assert!(super::parse(&other).is_ok());
}

#[test]
fn tailnet_ranges_are_exact() -> Result<(), String> {
    for (address, expected) in [
        ("100.64.0.1", true),
        ("100.127.255.255", true),
        ("100.128.0.1", false),
        ("100.63.255.255", false),
        ("fd7a:115c:a1e0::1", true),
        ("fd7a:115c:a1e1::1", false),
        ("::ffff:100.100.1.1", true),
    ] {
        let ip: std::net::IpAddr = address.parse().map_err(|error| format!("{error}"))?;
        assert_eq!(super::super::tailnet(ip), expected, "{address}");
    }
    Ok(())
}

#[test]
fn iroh_bind_addr_accepts_rfc1918_lan_ipv4_without_tailscale() -> Result<(), String> {
    // 1. iroh_only with empty TCP listen + RFC1918 LAN IPv4 iroh_bind_addr.
    let mut iroh_only = super::document();
    super::set(&mut iroh_only, "/listen", serde_json::json!([]));
    super::set(
        &mut iroh_only,
        "/transport_policy",
        serde_json::json!("iroh_only"),
    );
    super::set(&mut iroh_only, "/iroh_listen", serde_json::json!(true));
    super::set(
        &mut iroh_only,
        "/iroh_bind_addr",
        serde_json::json!("192.168.1.252:9421"),
    );
    let parsed_only = super::parse(&iroh_only)?;
    assert_eq!(
        parsed_only.iroh_bind_addr.as_deref(),
        Some("192.168.1.252:9421")
    );

    // 2. dual_stack with loopback-only TCP listen + RFC1918 LAN IPv4 iroh_bind_addr.
    let mut dual_stack = super::document();
    super::set(
        &mut dual_stack,
        "/listen",
        serde_json::json!(["127.0.0.1:8095"]),
    );
    super::set(
        &mut dual_stack,
        "/transport_policy",
        serde_json::json!("dual_stack"),
    );
    super::set(&mut dual_stack, "/iroh_listen", serde_json::json!(true));
    super::set(
        &mut dual_stack,
        "/iroh_bind_addr",
        serde_json::json!("10.20.30.40:9421"),
    );
    let parsed_dual = super::parse(&dual_stack)?;
    assert_eq!(
        parsed_dual.iroh_bind_addr.as_deref(),
        Some("10.20.30.40:9421")
    );

    // 3. Malformed iroh_bind_addr is rejected at config validation time.
    for bad in ["not-an-addr", "192.168.1.252", "192.168.1.252:99999"] {
        assert!(
            super::is_refused(|doc| {
                super::set(doc, "/iroh_bind_addr", serde_json::json!(bad));
            }),
            "expected invalid iroh_bind_addr `{bad}` to be refused"
        );
    }
    Ok(())
}
