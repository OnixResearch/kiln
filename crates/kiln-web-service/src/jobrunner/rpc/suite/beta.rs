const MAX_OBSERVE_POLLS: usize = 5_000;

struct DeadlineCase {
    first_ms: u64,
    second_ms: u64,
    budget_ms: u64,
    http_ms: u64,
    clock_step_ms: u64,
    is_expected_ok: bool,
    expected_requests: usize,
}

#[test]
fn admit_refuses_a_cancellation_requested_binding() -> super::harness::TestResult {
    let data = super::harness::fixture()?;
    let mut bound = super::harness::execution_fixture(&data.source, &data.binding)?;
    crate::jobrunner::rpc::http::admit_execution_binding(&bound, "build")?;
    bound.cancel_requested = true;
    assert!(crate::jobrunner::rpc::http::admit_execution_binding(&bound, "build").is_err());
    Ok(())
}

fn mutate_authority_case(
    case: &str,
    bound: &mut crate::jobrunner::rpc::ExecutionBinding,
) -> super::harness::TestResult {
    match case {
        "source" => {
            bound.plan.source.as_mut().ok_or("source missing")?.revision =
                kiln_core::types::ExternalRef::new("git", "revision", &"f".repeat(40))
                    .map_err(|error| format!("{error:?}"))?;
        }
        "repository" => {
            bound
                .plan
                .source
                .as_mut()
                .ok_or("source missing")?
                .repository =
                kiln_core::types::ExternalRef::new("git", "repository", &"f".repeat(64))
                    .map_err(|error| format!("{error:?}"))?;
        }
        "execution" => {
            bound.execution = Some(
                kiln_core::types::ExternalRef::new("lattice", "execution", "other")
                    .map_err(|error| format!("{error:?}"))?,
            );
        }
        "terminal" => bound.outcome = kiln_core::domain::Outcome::Success,
        "approval-source" => {
            bound.binding.source.exact_revision =
                kiln_core::types::ExternalRef::new("git", "commit", &"f".repeat(40))
                    .map_err(|error| format!("{error:?}"))?;
        }
        _ => {}
    }
    Ok(())
}

fn run_authority_case(case: &str) -> super::harness::TestResult {
    let mut data = super::harness::fixture()?;
    let context = crate::worker::SourceContext {
        provider: "git".into(),
        repository: data.profile.source_repository.clone(),
        revision: data.source.exact_revision.native_id.as_str().into(),
    };
    let mut bound = super::harness::execution_fixture(&data.source, &data.binding)?;
    mutate_authority_case(case, &mut bound)?;
    let runs = if case == "ambiguous" {
        serde_json::json!([data.binding, data.binding])
    } else {
        serde_json::json!([data.binding])
    };
    let server = super::tls::receiver(vec![
        (std::time::Duration::ZERO, serde_json::json!({"runs": runs})),
        (std::time::Duration::ZERO, serde_json::to_value(bound)?),
    ])?;
    data.profile.service_origin = server.origin.clone();
    let client = crate::jobrunner::rpc::ServiceClient::new_with_clock(
        &data.profile,
        crate::host::Clock::stepped(0, 0, 10),
    )?;
    let node_id = if case == "node" { "other" } else { "build" };
    let result = client.lookup_execution_binding(
        &data.profile.project_id,
        &context,
        node_id,
        std::time::Duration::from_secs(2),
    );
    let expected = if case == "ambiguous" { 1 } else { 2 };
    assert_eq!(server.finish()?, expected);
    if case == "valid" {
        assert_eq!(
            result?.ok_or("missing valid binding")?.binding.source,
            data.source
        );
    } else {
        assert!(result.is_err(), "admitted {case}");
    }
    Ok(())
}

#[test]
fn execution_lookup_rejects_ambiguous_stale_and_wrong_source_authority()
-> super::harness::TestResult {
    for case in [
        "valid",
        "ambiguous",
        "source",
        "repository",
        "node",
        "execution",
        "terminal",
        "approval-source",
    ] {
        run_authority_case(case)?;
    }
    Ok(())
}

fn wait_for_recorded(recorded: &super::tls::RecordedRequests, expected_requests: usize) {
    for _ in 0..MAX_OBSERVE_POLLS {
        let count = recorded.lock().map_or(0, |items| items.len());
        if count >= expected_requests {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

fn run_deadline_case(case: &DeadlineCase) -> super::harness::TestResult {
    let mut data = super::harness::fixture()?;
    let context = crate::worker::SourceContext {
        provider: "git".into(),
        repository: data.profile.source_repository.clone(),
        revision: data.source.exact_revision.native_id.as_str().into(),
    };
    let bound = super::harness::execution_fixture(&data.source, &data.binding)?;
    let server = super::tls::receiver(vec![
        (
            std::time::Duration::from_millis(case.first_ms),
            serde_json::json!({"runs": [data.binding]}),
        ),
        (
            std::time::Duration::from_millis(case.second_ms),
            serde_json::to_value(bound)?,
        ),
    ])?;
    data.profile.service_origin = server.origin.clone();
    data.profile.http_timeout_ms = case.http_ms;
    let clock = crate::host::Clock::stepped(0, 0, case.clock_step_ms);
    let client = crate::jobrunner::rpc::ServiceClient::new_with_clock(&data.profile, clock)?;
    let result = client.lookup_execution_binding(
        &data.profile.project_id,
        &context,
        "build",
        std::time::Duration::from_millis(case.budget_ms),
    );
    wait_for_recorded(&server.recorded, case.expected_requests);
    assert_eq!(server.finish()?, case.expected_requests);
    assert_eq!(result.is_ok(), case.is_expected_ok);
    if case.is_expected_ok {
        assert!(result?.is_some());
    }
    Ok(())
}

#[test]
fn execution_lookup_deadline_covers_both_response_bodies_and_keeps_http_timeout()
-> super::harness::TestResult {
    // Each case verifies that the cumulative lookup budget and per-request HTTP
    // timeout bound both HTTP exchanges cleanly.
    let cases = [
        DeadlineCase {
            first_ms: 0,
            second_ms: 0,
            budget_ms: 1000,
            http_ms: 2000,
            clock_step_ms: 10,
            is_expected_ok: true,
            expected_requests: 2,
        },
        DeadlineCase {
            first_ms: 500,
            second_ms: 0,
            budget_ms: 100,
            http_ms: 2000,
            clock_step_ms: 10,
            is_expected_ok: false,
            expected_requests: 1,
        },
        DeadlineCase {
            first_ms: 0,
            second_ms: 900,
            budget_ms: 600,
            http_ms: 2000,
            clock_step_ms: 10,
            is_expected_ok: false,
            expected_requests: 2,
        },
        DeadlineCase {
            first_ms: 300,
            second_ms: 500,
            budget_ms: 700,
            http_ms: 2000,
            clock_step_ms: 350,
            is_expected_ok: false,
            expected_requests: 2,
        },
        DeadlineCase {
            first_ms: 500,
            second_ms: 0,
            budget_ms: 2000,
            http_ms: 100,
            clock_step_ms: 10,
            is_expected_ok: false,
            expected_requests: 1,
        },
        DeadlineCase {
            first_ms: 0,
            second_ms: 0,
            budget_ms: 0,
            http_ms: 2000,
            clock_step_ms: 0,
            is_expected_ok: false,
            expected_requests: 0,
        },
    ];
    for case in &cases {
        run_deadline_case(case)?;
    }
    Ok(())
}
