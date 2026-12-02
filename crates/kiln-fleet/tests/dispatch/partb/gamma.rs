#[derive(Clone, Copy, Debug)]
enum Lost {
    StartReply,
    FirstPrompt,
}

impl Lost {
    const ALL: [Self; 2] = [Self::StartReply, Self::FirstPrompt];
}

fn interrupted(lost: Lost) -> crate::fixture::TestResult<crate::setup::Fleet> {
    let mut fleet = crate::setup::fleet(false)?;
    let (flag, state) = match lost {
        Lost::StartReply => ("start-lost", kiln_fleet_core::SessionState::Placing),
        Lost::FirstPrompt => ("prompt-lost", kiln_fleet_core::SessionState::Starting),
    };
    std::fs::write(fleet.state.join(flag), "")?;
    fleet.dispatcher.tick(crate::fixture::now())?;
    fleet.dispatcher.tick(crate::fixture::now())?;
    std::fs::remove_file(fleet.state.join(flag))?;
    let session = fleet.session()?;
    assert_eq!(session.state, state, "{lost:?}: {session:?}");
    assert!(
        fleet.state.join("agent").is_file(),
        "{lost:?}: agent started"
    );
    assert!(!fleet.state.join("prompt.txt").exists(), "{lost:?}");
    Ok(fleet)
}

#[test]
// r[verify kiln.implementation.authority.dispatch.scenario.denied]
fn a_recovered_agent_is_never_prompted_once_its_dispatch_is_refused() -> crate::fixture::TestResult
{
    for lost in Lost::ALL {
        let fleet = interrupted(lost)?;
        let before = fleet.session()?.state;
        let mut recovered = fleet.restart(None)?;
        match recovered.tick(crate::fixture::now()) {
            Ok(_) | Err(_) => {}
        }
        assert!(
            !fleet.state.join("prompt.txt").exists(),
            "{lost:?}: a refused launch must not prompt the agent"
        );
        assert_eq!(fleet.session()?.state, before, "{lost:?}");
    }
    Ok(())
}

#[test]
// r[verify kiln.implementation.authority.dispatch.scenario.admitted]
fn a_recovered_agent_is_prompted_while_its_dispatch_is_admitted() -> crate::fixture::TestResult {
    for lost in Lost::ALL {
        let fleet = interrupted(lost)?;
        let mut recovered = fleet.restart(Some(crate::fixture::COORDINATOR))?;
        recovered.tick(crate::fixture::now())?;
        let session = fleet.session()?;
        assert_eq!(
            session.state,
            kiln_fleet_core::SessionState::Prompted,
            "{lost:?}: {session:?}"
        );
        let prompt = std::fs::read_to_string(fleet.state.join("prompt.txt"))?;
        assert!(prompt.contains(session.attempt.as_str()), "{lost:?}");
    }
    Ok(())
}

#[test]
fn automatic_queued_rebalance_rehomes_off_draining_host_onto_healthy_peer()
-> crate::fixture::TestResult {
    let (mut fleet, request) = crate::scen::move_fixture(true)?;
    let mut store = fleet.service.store.open_coordinator()?;
    assert!(
        store
            .fleet_state()?
            .sessions
            .for_attempt(&request.attempt)
            .is_none()
    );

    let drained = crate::scen::move_route(
        &fleet,
        crate::fixture::COORDINATOR,
        "POST",
        &format!("/v1/machines/{}/drain", crate::fixture::COORDINATOR),
        &serde_json::json!({ "draining": true, "reason": "host maintenance", "request_id": "auto-rebal-1" }),
    );
    assert_eq!(drained.status, 200, "{}", drained.body);

    fleet.dispatcher.tick(crate::fixture::now())?;
    let state = store.fleet_state()?;
    let session = state
        .sessions
        .for_attempt(&request.attempt)
        .ok_or("expected attempt to auto-rebalance and bind session on healthy peer")?;
    assert_eq!(session.machine, crate::fixture::PEER);
    Ok(())
}
