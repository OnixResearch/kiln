pub fn claim_and_place(
    fleet: &mut crate::setup::Fleet,
) -> crate::fixture::TestResult<(String, u64, kiln_fleet_core::SessionWorkspace)> {
    let first = fleet.dispatcher.tick(crate::fixture::now())?;
    assert_eq!(first.free_slots, 1);
    assert_eq!(
        first.performed,
        vec![kiln_fleet_core::FleetEffect::ClaimNext]
    );
    let mut store = fleet.service.store.open_coordinator()?;
    let views = store.fleet_attempt_views(crate::fixture::now())?;
    let view = views.first().ok_or("no attempt")?.clone();
    assert!(view.held_by_fleet);
    let attempt = store.attempt(&view.attempt)?.ok_or("attempt")?;
    assert_eq!(
        attempt.work_identity,
        fleet.work.identity().map_err(|error| error.message)?
    );
    let plan = store.dispatch_plan(&attempt.identity)?.ok_or("plan")?;
    assert_eq!(plan.provider_profile.as_str(), "herdr-interactive");
    assert!(plan.workspace.network);
    assert!(plan.workspace.credentials);
    let claims = store.fleet_state()?.claims;
    let claim = claims.claims.values().next().ok_or("no attempt claim")?;
    assert_eq!(claim.attempt.as_ref(), Some(&attempt.identity));
    assert_eq!(claim.holder.tool, "kiln");
    assert_eq!(claim.scope.text(), "onix/kiln src");

    let second = fleet.dispatcher.tick(crate::fixture::now())?;
    assert!(matches!(
        second.performed.as_slice(),
        [kiln_fleet_core::FleetEffect::Place { .. }]
    ));
    let session = fleet.session()?;
    assert_eq!(
        session.state,
        kiln_fleet_core::SessionState::Prompted,
        "{session:?}"
    );
    let workspace = session.workspace.clone().ok_or("workspace")?;
    let prompt = std::fs::read_to_string(fleet.state.join("prompt.txt"))?;
    assert!(prompt.contains(attempt.identity.as_str()));
    assert!(prompt.contains(&workspace.branch));
    let store_attempt = store.attempt(&attempt.identity)?.ok_or("attempt")?;
    assert_eq!(store_attempt.phase, kiln_impl_core::AttemptPhase::Executing);
    let inventory = kiln_adapter_herdr::HerdrInventory::from_json(&std::fs::read_to_string(
        fleet.root.join("inventory.json"),
    )?)?;
    let planned =
        kiln_fleet::dispatch::planned_machine(&inventory, &plan, &store_attempt, &fleet.work)
            .ok_or("plan names no inventory machine")?;
    assert_eq!(planned.label, crate::fixture::COORDINATOR);
    assert!(workspace.path.starts_with(&planned.worktree_root));
    Ok((
        attempt.identity.as_str().to_owned(),
        attempt.fence,
        workspace,
    ))
}

pub fn move_fixture(
    has_peer_checkout: bool,
) -> crate::fixture::TestResult<(crate::setup::Fleet, kiln_fleet_core::placement::MoveRequest)> {
    let mut fleet = crate::setup::fleet(false)?;
    fleet.dispatcher.tick(crate::fixture::now())?;
    let mut store = fleet.service.store.open_coordinator()?;
    let views = store.fleet_attempt_views(crate::fixture::now())?;
    let attempt = store
        .attempt(&views.first().ok_or("automatic claim missing")?.attempt)?
        .ok_or("attempt missing")?;
    assert_eq!(attempt.phase, kiln_impl_core::AttemptPhase::Claimed);
    assert!(
        store
            .fleet_state()?
            .sessions
            .for_attempt(&attempt.identity)
            .is_none()
    );
    let inventory_path = fleet.root.join("inventory.json");
    let mut inventory: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&inventory_path)?)?;
    std::fs::create_dir(fleet.state.join(crate::fixture::PEER))?;
    std::fs::create_dir(fleet.root.join("peer-worktrees"))?;
    let repositories = if has_peer_checkout {
        serde_json::json!({ crate::fixture::REPOSITORY: fleet.root.join("checkout") })
    } else {
        serde_json::json!({})
    };
    inventory
        .get_mut("machines")
        .and_then(serde_json::Value::as_array_mut)
        .ok_or("machines array")?
        .push(serde_json::json!({
            "label": crate::fixture::PEER, "herdr_machine": crate::fixture::PEER,
            "ssh_target": "fixture@aspen3",
            "worktree_root": fleet.root.join("peer-worktrees"),
            "repositories": repositories,
            "agents": [{"kind":"omp","slots":1}],
        }));
    std::fs::write(inventory_path, serde_json::to_vec(&inventory)?)?;
    fleet.dispatcher =
        kiln_fleet::dispatch::Dispatcher::new(std::sync::Arc::clone(&fleet.service))?;
    fleet.dispatcher.set_pressure_sampling_enabled(false);
    Ok((
        fleet,
        kiln_fleet_core::placement::MoveRequest {
            attempt: attempt.identity,
            fence: attempt.fence,
            reservation: attempt
                .dispatch
                .ok_or("automatic reservation missing")?
                .effect_id,
            destination: crate::fixture::PEER.into(),
        },
    ))
}

pub fn move_route(
    fleet: &crate::setup::Fleet,
    machine: &str,
    method: &str,
    path: &str,
    body: &serde_json::Value,
) -> kiln_fleet::http::Response {
    fleet.service.route(
        machine,
        &kiln_fleet::http::Request {
            method: method.into(),
            path: path.into(),
            query: None,
            body: if method == "GET" {
                Vec::new()
            } else {
                body.to_string().into_bytes()
            },
            headers: Vec::new(),
            authorization: None,
            if_none_match: None,
        },
        crate::fixture::now(),
    )
}

pub fn split_fixture(
    second_path: &str,
    is_dependent: bool,
) -> crate::fixture::TestResult<(
    crate::setup::Fleet,
    kiln_fleet_core::placement::SplitRequest,
)> {
    let mut fleet = crate::setup::fleet(false)?;
    let inventory_path = fleet.root.join("inventory.json");
    let mut inventory: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&inventory_path)?)?;
    std::fs::create_dir(fleet.state.join(crate::fixture::PEER))?;
    std::fs::create_dir(fleet.root.join("peer-worktrees"))?;
    inventory
        .get_mut("machines")
        .and_then(serde_json::Value::as_array_mut)
        .ok_or("machines array")?
        .push(serde_json::json!({
            "label": crate::fixture::PEER, "herdr_machine": crate::fixture::PEER,
            "ssh_target": "fixture@aspen3",
            "worktree_root": fleet.root.join("peer-worktrees"),
            "repositories": { crate::fixture::REPOSITORY: fleet.root.join("checkout") },
            "agents": [{"kind":"omp","slots":1}],
        }));
    std::fs::write(inventory_path, serde_json::to_vec(&inventory)?)?;
    fleet.dispatcher =
        kiln_fleet::dispatch::Dispatcher::new(std::sync::Arc::clone(&fleet.service))?;
    fleet.dispatcher.set_pressure_sampling_enabled(false);
    let mut store = fleet.service.store.open_coordinator()?;
    let mut other = fleet.work.clone();
    other.title = "Second split unit".into();
    other.permitted_paths = vec![second_path.into()];
    let alias = other.aliases.first_mut().ok_or("fixture alias")?;
    alias.native_id = "onix/kiln#9".into();
    alias.source = kiln_types::ExternalRef::new("github", "issue", "onix/kiln#9")
        .map_err(|error| error.message)?;
    let first_id = fleet.work.identity().map_err(|error| error.message)?;
    if is_dependent {
        other.dependencies.push(first_id.clone());
    }
    store.admit(&other, None)?;
    let mut units = Vec::with_capacity(2);
    for (id, destination) in [
        (first_id, crate::fixture::COORDINATOR),
        (
            other.identity().map_err(|error| error.message)?,
            crate::fixture::PEER,
        ),
    ] {
        let attempt = store
            .claim_next_deferred(
                crate::fixture::now(),
                fleet.service.config.policy.attempt_lease_ms,
                &|work| {
                    (work.identity().ok().as_ref() != Some(&id))
                        .then(|| "not the selected fixture unit".into())
                },
            )?
            .attempt
            .ok_or("exact fixture work not claimed")?;
        units.push(kiln_fleet_core::placement::SplitUnit {
            attempt: attempt.identity,
            fence: attempt.fence,
            destination: destination.into(),
        });
    }
    Ok((fleet, kiln_fleet_core::placement::SplitRequest { units }))
}

impl crate::setup::Fleet {
    pub fn session(&self) -> crate::fixture::TestResult<kiln_fleet_core::FleetSession> {
        let state = self.service.store.open_coordinator()?.fleet_state()?;
        Ok(state
            .sessions
            .sessions
            .values()
            .next()
            .cloned()
            .ok_or("no session")?)
    }

    pub fn restart(
        &self,
        authority_operator: Option<&str>,
    ) -> crate::fixture::TestResult<kiln_fleet::dispatch::Dispatcher> {
        let mut document = self.document.clone();
        let object = document
            .as_object_mut()
            .ok_or("configuration is not an object")?;
        match authority_operator {
            Some(operator) => {
                object.insert("authority_operator".into(), serde_json::json!(operator))
            }
            None => object.remove("authority_operator"),
        };
        let service = std::sync::Arc::new(kiln_fleet::api::Service::new(
            kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&document)?)?,
        )?);
        let mut dispatcher = kiln_fleet::dispatch::Dispatcher::new(service)?;
        dispatcher.set_pressure_sampling_enabled(false);
        Ok(dispatcher)
    }

    pub fn handoff(&self, machine: &str, attempt: &str, fence: u64, commit: &str) -> u16 {
        let request = kiln_fleet::http::Request {
            method: "POST".into(),
            path: format!("/v1/attempts/{attempt}/handoff"),
            query: None,
            body: serde_json::json!({ "fence": fence, "commit": commit })
                .to_string()
                .into_bytes(),
            headers: Vec::new(),
            authorization: None,
            if_none_match: None,
        };
        self.service
            .route(machine, &request, crate::fixture::now())
            .status
    }
}
