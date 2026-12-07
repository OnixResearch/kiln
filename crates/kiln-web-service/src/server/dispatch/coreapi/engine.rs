// r[impl kiln.storage.web_lock_free_io]
fn try_route_diagnostic_log(
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: &crate::access::Principal,
) -> Option<crate::engine::ApiResponse> {
    if request.method != "GET" || !request.target.contains("stream=diagnostic") {
        return None;
    }
    let plan = match context.engine.lock() {
        Ok(engine) => match engine.plan_diagnostic_log_request(
            &request.method,
            &request.target,
            &request.body,
            principal,
        ) {
            Ok(Some(plan)) => plan,
            Ok(None) => return None,
            Err(_) => {
                return Some(crate::server::wire::framing::error_response(
                    503,
                    "service_unavailable",
                ));
            }
        },
        Err(_) => {
            return Some(crate::server::wire::framing::error_response(
                503,
                "service_unavailable",
            ));
        }
    };
    let (recovered_known, response) = match crate::engine::Engine::execute_diagnostic_log(&plan) {
        Ok(outcome) => outcome,
        Err(_) => {
            return Some(crate::server::wire::framing::error_response(
                503,
                "service_unavailable",
            ));
        }
    };
    let max_response_bytes = match context.engine.lock() {
        Ok(mut engine) => {
            if recovered_known {
                engine.commit_diagnostic_log_known(plan.run_id);
            }
            engine.max_response_bytes()
        }
        Err(_) => {
            return Some(crate::server::wire::framing::error_response(
                503,
                "service_unavailable",
            ));
        }
    };
    if response.body.len() > max_response_bytes {
        return Some(crate::server::wire::framing::error_response(
            503,
            "response_bound",
        ));
    }
    Some(response)
}

fn pre_refresh_if_needed(
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: &crate::access::Principal,
) -> Result<
    Option<(
        crate::engine::model::life::poll::RefreshPlan,
        crate::engine::model::life::poll::RefreshOutcome,
    )>,
    (),
> {
    if request.method != "POST" || !request.target.starts_with("/api/runs/") {
        return Ok(None);
    }
    let refresh_plan = {
        let engine = context.engine.lock().map_err(|_| ())?;
        engine
            .plan_pre_refresh_for_route(&request.method, &request.target, &request.body, principal)
            .map_err(|_| ())?
    };
    let Some(plan) = refresh_plan else {
        return Ok(None);
    };
    let outcome = crate::engine::model::life::poll::execute_refresh(&plan).map_err(|_| ())?;
    Ok(Some((plan, outcome)))
}

// r[impl kiln.storage.web_lock_free_io]
pub(super) fn route_engine_api(
    path: &str,
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    if let Some(response) = try_route_diagnostic_log(request, context, principal) {
        return response;
    }
    let is_rollup_read = request.method == "GET"
        && (path == "/api/runbooks/dispatches"
            || (path.starts_with("/api/runbooks/dispatches/") && path.ends_with("/rollup"))
            || (path.starts_with("/api/runbooks/fanouts/") && path.ends_with("/rollup")));
    let impl_work = if is_rollup_read {
        context
            .implementation_work
            .map(crate::rollups::load_implementation_work_index)
            .unwrap_or(crate::rollups::ImplementationWorkIndex::Unconfigured)
    } else {
        crate::rollups::ImplementationWorkIndex::Unconfigured
    };
    let fleet_snapshot = if request.method == "POST"
        && path.starts_with("/api/runbooks/")
        && (path.ends_with("/fanout")
            || path.ends_with("/preview")
            || (path.starts_with("/api/runbooks/fanouts/") && path.ends_with("/continue")))
    {
        context.fleet.map(|client| match client.live_claims() {
            Ok(claims) => crate::engine::FleetClaimsSnapshot::Available(claims),
            Err(()) => crate::engine::FleetClaimsSnapshot::Unavailable,
        })
    } else {
        None
    };
    let Ok(pre_refresh) = pre_refresh_if_needed(request, context, principal) else {
        return crate::server::wire::framing::error_response(503, "service_unavailable");
    };
    let (mut response, pending_control, pending_finishes, pending_supersede) =
        match context.engine.lock() {
            Ok(mut engine) => {
                if let Some(snapshot) = fleet_snapshot {
                    engine.set_fleet_claims_snapshot(snapshot);
                }
                engine.with_pre_refresh_outcome(pre_refresh, |engine| {
                    engine.with_deferred_port_io(|engine| {
                        let mut response = engine
                            .api_as_with_work(
                                &request.method,
                                &request.target,
                                &request.body,
                                principal,
                                &impl_work,
                            )
                            .unwrap_or_else(|_| {
                                crate::server::wire::framing::error_response(
                                    503,
                                    "service_unavailable",
                                )
                            });
                        enrich_session_capabilities(request, context, engine, &mut response);
                        let control = engine.take_pending_control();
                        let finishes = engine.take_pending_finishes();
                        let supersede = engine.take_pending_supersede_cancels();
                        (response, control, finishes, supersede)
                    })
                })
            }
            Err(_) => {
                return crate::server::wire::framing::error_response(503, "service_unavailable");
            }
        };
    if let Some(pending) = pending_control {
        let result = crate::engine::Engine::execute_control(&pending);
        response = match context.engine.lock() {
            Ok(mut engine) => match engine.commit_control(pending, result) {
                Ok(finalized) => {
                    let _ = engine.sync_audit_status(
                        &request.method,
                        path,
                        &principal.id,
                        finalized.status,
                    );
                    if finalized.body.len() > engine.max_response_bytes() {
                        crate::server::wire::framing::error_response(503, "response_bound")
                    } else {
                        finalized
                    }
                }
                Err(_) => {
                    crate::server::wire::framing::error_response(503, "service_unavailable")
                }
            },
            Err(_) => crate::server::wire::framing::error_response(503, "service_unavailable"),
        };
    }
    if !pending_finishes.is_empty() {
        if crate::engine::Engine::dispatch_queued_lock_free(context.engine).is_err() {
            return crate::server::wire::framing::error_response(503, "service_unavailable");
        }
        response = match context.engine.lock() {
            Ok(mut engine) => match engine.complete_pending_finishes(pending_finishes) {
                Ok(Some(finalized)) => {
                    let _ = engine.sync_audit_status(
                        &request.method,
                        path,
                        &principal.id,
                        finalized.status,
                    );
                    if finalized.body.len() > engine.max_response_bytes() {
                        crate::server::wire::framing::error_response(503, "response_bound")
                    } else {
                        finalized
                    }
                }
                Ok(None) => response,
                Err(_) => {
                    crate::server::wire::framing::error_response(503, "service_unavailable")
                }
            },
            Err(_) => crate::server::wire::framing::error_response(503, "service_unavailable"),
        };
    }
    if !pending_supersede.is_empty() {
        crate::engine::Engine::flush_supersede_cancels_lock_free(
            context.engine,
            pending_supersede,
        );
    }
    response
}

fn enrich_session_capabilities(
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    engine: &crate::engine::Engine,
    response: &mut crate::engine::ApiResponse,
) {
    if request.method == "GET"
        && request.target == "/api/session"
        && request.body.is_empty()
        && response.status == 200
        && let Ok(mut session) = serde_json::from_slice::<serde_json::Value>(&response.body)
        && let Some(object) = session.as_object_mut()
    {
        let has_feeds = context.profile.feeds.is_some();
        let has_runbooks = engine.has_runbooks();
        let has_automation = engine.has_active_automation();
        object.insert(
            "feeds_configured".to_owned(),
            serde_json::Value::Bool(has_feeds),
        );
        object.insert(
            "capabilities".to_owned(),
            serde_json::json!({
                "feeds": has_feeds,
                "runbooks": has_runbooks,
                "inventory": context.inventory.is_some(),
                "campaign_controls": context.campaign_controls.is_some(),
                "automation": has_automation,
                "cairn_authoring": context.cairn_authoring.is_some(),
            }),
        );
        response.body = session.to_string().into_bytes();
    }
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;

    // r[verify kiln.storage.web_lock_free_io]
    #[test]
    fn route_engine_api_upload_log_and_control_release_mutex_during_port_io() -> Result<(), String>
    {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let profile = crate::engine::model::life::poll::tests::build_profile(dir.path())?;
        let access_profile = crate::access::AccessProfile {
            schema: "kiln.web-access.v1".to_owned(),
            viewers: Vec::new(),
            proxy: None,
        };
        let credentials = crate::auth::Credentials::load(&profile, access_profile)?;
        let cap = profile
            .projects
            .first()
            .ok_or("missing fixture project")?
            .execution_capabilities(profile.bounds.max_runs)?;
        let (observe_gate, obs_entered_rx, obs_release_tx) =
            crate::engine::model::life::poll::tests::BarrierGate::new();
        let (control_gate, ctrl_entered_rx, ctrl_release_tx) =
            crate::engine::model::life::poll::tests::BarrierGate::new();
        let port = crate::engine::model::life::poll::tests::BlockingPort::new(
            cap,
            false,
            Some(std::sync::Arc::clone(&observe_gate)),
            Some(std::sync::Arc::clone(&control_gate)),
        );
        let mut engine = crate::engine::Engine::open_with_ports(
            profile.clone(),
            std::collections::BTreeMap::from([(
                "fixture".to_owned(),
                Box::new(port) as Box<dyn kiln_provider_api::WorkflowPort + Send>,
            )]),
        )?;
        let (run_id, view) = crate::engine::model::life::poll::tests::enroll_and_start_run(&mut engine)?;
        let attempt_id = view
            .get("attempt_id")
            .and_then(serde_json::Value::as_str)
            .ok_or("missing attempt_id")?
            .to_owned();
        let source_revision = view
            .get("source_revision")
            .and_then(serde_json::Value::as_str)
            .ok_or("missing source_revision")?
            .to_owned();
        let expected_revision = view
            .get("revision")
            .and_then(serde_json::Value::as_u64)
            .ok_or("missing revision")?;
        let execution = view.get("execution").cloned().ok_or("missing execution")?;

        let engine_mutex = std::sync::Mutex::new(engine);
        let cobs = crate::cobs::Browser::new(None).map_err(|e| e.to_string())?;
        let sources = crate::sources::Browser::new(None).map_err(|e| e.to_string())?;
        let reviews = crate::reviews::Browser::new(None).map_err(|e| e.to_string())?;
        let work = crate::work::Workspace::new(None).map_err(|e| e.to_string())?;
        let code_review = crate::code_review::Workspace::new(None).map_err(|e| e.to_string())?;
        let stop = std::sync::atomic::AtomicBool::new(false);
        let mantle = crate::mantle::MantleService::new();
        let context = crate::server::boot::runtime::Context {
            profile: &profile,
            credentials: &credentials,
            engine: &engine_mutex,
            cobs: &cobs,
            sources: &sources,
            reviews: &reviews,
            work: &work,
            code_review: &code_review,
            inventory: None,
            implementation_work: None,
            campaign_controls: None,
            dispatch_recovery: None,
            native_runtime_evidence: None,
            execution_artifacts: None,
            fleet: None,
            lattice_sources: None,
            lattice_drafts: None,
            cairn_authoring: None,
            delivery_observations: None,
            mantle: &mantle,
            events: None,
            stop: &stop,
        };
        let operator = crate::access::Principal {
            id: "local:operator".into(),
            label: "Operator".into(),
            role: crate::engine::Role::Operator,
            agent: None,
        };
        let worker = crate::access::Principal {
            id: "local:worker".into(),
            label: "Worker".into(),
            role: crate::engine::Role::Worker,
            agent: None,
        };

        // 1. Test lock-free pre-refresh on POST /api/runs/{id}/logs
        let chunk_bytes = b"hello lock-free log\n";
        let log_body = serde_json::to_vec(&serde_json::json!({
            "attempt_id": attempt_id,
            "execution": execution,
            "source_revision": source_revision,
            "node_id": "job",
            "stream": "stdout",
            "cursor": 0,
            "body_base64": base64::engine::general_purpose::STANDARD.encode(chunk_bytes),
            "blake3": blake3::hash(chunk_bytes).to_hex().as_str(),
            "truncated": false
        }))
        .map_err(|e| e.to_string())?;
        let log_path = format!("/api/runs/{run_id}/logs");
        let log_request = crate::server::wire::framing::Request {
            method: "POST".into(),
            target: log_path.clone(),
            body: log_body,
            headers: std::collections::BTreeMap::new(),
        };
        observe_gate.arm();

        let log_response = std::thread::scope(|scope| {
            let worker_handle = scope.spawn(|| {
                super::route_engine_api(&log_path, &log_request, &context, &worker)
            });
            obs_entered_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .map_err(|_| "upload_log observe never entered blocking window".to_owned())?;

            let started = std::time::Instant::now();
            let session_req = crate::server::wire::framing::Request {
                method: "GET".into(),
                target: "/api/session".into(),
                body: Vec::new(),
                headers: std::collections::BTreeMap::new(),
            };
            let session_resp =
                super::route_engine_api("/api/session", &session_req, &context, &operator);
            assert_eq!(session_resp.status, 200);
            let elapsed = started.elapsed();
            assert!(
                elapsed < std::time::Duration::from_millis(100),
                "GET /api/session blocked during upload_log pre-refresh for {elapsed:?}"
            );

            let _ = obs_release_tx.send(());
            worker_handle
                .join()
                .map_err(|_| "upload_log worker thread panicked".to_owned())
        })?;
        assert_eq!(log_response.status, 201);

        // 2. Test lock-free port.control on POST /api/runs/{id}/control
        // Prior upload_log refresh advanced sequence to 2; control's pre-refresh advances to 3.
        let control_body = serde_json::to_vec(&serde_json::json!({
            "request_id": "req-http-cancel-1",
            "attempt_id": attempt_id,
            "expected_revision": expected_revision,
            "expected_sequence": 3,
            "execution": execution,
            "action": "cancel"
        }))
        .map_err(|e| e.to_string())?;
        let control_path = format!("/api/runs/{run_id}/control");
        let control_request = crate::server::wire::framing::Request {
            method: "POST".into(),
            target: control_path.clone(),
            body: control_body,
            headers: std::collections::BTreeMap::new(),
        };
        control_gate.arm();

        let control_response = std::thread::scope(|scope| {
            let control_handle = scope.spawn(|| {
                super::route_engine_api(&control_path, &control_request, &context, &operator)
            });
            ctrl_entered_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .map_err(|_| "control RPC never entered blocking window".to_owned())?;

            let started = std::time::Instant::now();
            let runs_req = crate::server::wire::framing::Request {
                method: "GET".into(),
                target: "/api/runs".into(),
                body: Vec::new(),
                headers: std::collections::BTreeMap::new(),
            };
            let runs_resp = super::route_engine_api("/api/runs", &runs_req, &context, &operator);
            assert_eq!(runs_resp.status, 200);
            let elapsed = started.elapsed();
            assert!(
                elapsed < std::time::Duration::from_millis(100),
                "GET /api/runs blocked during POST /control for {elapsed:?}"
            );

            let _ = ctrl_release_tx.send(());
            control_handle
                .join()
                .map_err(|_| "control worker thread panicked".to_owned())
        })?;
        assert_eq!(control_response.status, 200);
        let control_json: serde_json::Value =
            serde_json::from_slice(&control_response.body).map_err(|e| e.to_string())?;
        assert_eq!(
            control_json.get("phase").and_then(serde_json::Value::as_str),
            Some("terminal")
        );
        Ok(())
    }
}
