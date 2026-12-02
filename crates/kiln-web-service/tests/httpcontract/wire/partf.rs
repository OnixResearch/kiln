fn assert_fault_replay(
    captured_body: &[u8],
    token: &str,
    contract: &super::parta::ContractSpec<'_>,
) -> crate::harness::TestResult {
    for (fault, expected) in [
        (super::partc::Fault::Missing, "schema_mismatch"),
        (super::partc::Fault::WrongType, "schema_mismatch"),
        (super::partc::Fault::Extra, "schema_mismatch"),
        (super::partc::Fault::InvalidJson, "schema_mismatch"),
        (super::partc::Fault::LongLength, "transport"),
        (super::partc::Fault::ShortLength, "transport"),
        (super::partc::Fault::Oversized, "transport"),
        (super::partc::Fault::Drip, "transport"),
        (super::partc::Fault::Stall, "transport"),
        (super::partc::Fault::ErrorOversized, "transport"),
    ] {
        let (addr, server) = super::partc::stub(fault, captured_body)?;
        let result = super::parta::request(
            &super::parta::RequestSpec {
                deadlines: super::parta::STUB_DEADLINES,
                addr,
                method: "GET",
                target: "/api/projects",
                token,
                payload: None,
            },
            contract,
        );
        assert_eq!(result.class, expected, "{result:?}");
        let connections = server
            .join()
            .map_err(|_| "stub thread panicked".to_owned())??;
        assert_eq!(connections, 1, "one request, no retry");
    }
    Ok(())
}

// r[verify kiln.web.http_contract.client_bounds]
// r[verify kiln.web.http_contract.client_bounds.scenario.transport]
// r[verify kiln.web.http_contract.client_bounds.scenario.schema]
#[test]
fn loopback_tls_replays_captured_body_with_faults_without_retries() -> crate::harness::TestResult {
    let (_root, profile, _service) = super::partb::served()?;
    let api = crate::rules::load_openapi()?;
    let components = api.get("components").ok_or("openapi components absent")?;
    let projects = crate::rules::schema_for(&api, "ProjectList");
    let contract = super::parta::ContractSpec {
        schema: &projects,
        components,
    };
    let token = "a".repeat(super::parta::TOKEN_LENGTH);
    let captured = super::parta::request(
        &super::parta::RequestSpec {
            deadlines: super::parta::SERVED_DEADLINES,
            addr: profile.listen_address,
            method: "GET",
            target: "/api/projects",
            token: &token,
            payload: None,
        },
        &contract,
    );
    assert_eq!(captured.class, "ok", "{captured:?}");
    assert_fault_replay(&captured.body, &token, &contract)?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    drop(listener);
    let refused = super::parta::request(
        &super::parta::RequestSpec {
            deadlines: super::parta::STUB_DEADLINES,
            addr,
            method: "GET",
            target: "/api/projects",
            token: "invalid",
            payload: None,
        },
        &contract,
    );
    assert_eq!(refused.class, "transport");
    Ok(())
}
