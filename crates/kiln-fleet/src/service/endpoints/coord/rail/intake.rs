//! Merge-train status, enqueue, and dequeue endpoints.

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct MergeTrainEnqueueBody {
    pr_number: u64,
    repository: String,
    #[serde(default = "crate::runtime::default_none")]
    target_branch: Option<String>,
    head_sha: String,
    #[serde(default = "crate::runtime::default_none")]
    change_id: Option<String>,
    author: String,
    #[serde(default = "crate::runtime::default_none")]
    actor: Option<String>,
    #[serde(default = "crate::runtime::default_false", rename = "reviewed")]
    is_reviewed: bool,
    #[serde(default = "crate::runtime::default_none")]
    last_green_ms: Option<u64>,
    #[serde(default = "crate::runtime::default_none")]
    enqueued_at_ms: Option<u64>,
    #[serde(default = "crate::runtime::default_empty_vec")]
    touched_paths: Vec<String>,
    #[serde(default = "crate::runtime::default_none")]
    derivation: Option<kiln_fleet_core::wire_types::MergeTrainDerivationInput>,
}

struct EnqueueHookInput<'a> {
    hooks: &'a [crate::config::MergeTrainHookConfig],
    status: &'a kiln_review_core::merge_train::MergeTrainStatus,
    outcome: &'a kiln_review_core::merge_train::CommandOutcome,
    repository: &'a str,
    pr_number: u64,
    actor: &'a str,
    now_ms: u64,
}

fn emit_enqueued_hook(input: &EnqueueHookInput<'_>) {
    if input.hooks.is_empty() {
        return;
    }
    let repo = input
        .status
        .repository
        .clone()
        .unwrap_or_else(|| input.repository.to_owned());
    let mut event = kiln_review_core::merge_train::MergeTrainEvent::new(
        kiln_review_core::merge_train::MergeTrainEventKind::Enqueued,
        repo,
        input.status.target_branch.clone(),
        input.now_ms,
    )
    .with_pr_numbers(vec![input.pr_number])
    .with_actor(input.actor.to_owned());
    if let Some(base_sha) = &input.status.target_base_sha {
        event = event.with_base_sha(base_sha.clone());
    }
    if let Some(position) = input.outcome.queue_position {
        event = event.with_details(format!("enqueued at position {position}"));
    }
    crate::merge_train::dispatch_merge_train_event(input.hooks, &event);
}

struct DequeueHookInput<'a> {
    hooks: &'a [crate::config::MergeTrainHookConfig],
    status: &'a kiln_review_core::merge_train::MergeTrainStatus,
    pr_number: u64,
    actor: &'a str,
    reason: &'a str,
    now_ms: u64,
}

fn emit_dequeued_hook(input: &DequeueHookInput<'_>) {
    if input.hooks.is_empty() {
        return;
    }
    let repo = match &input.status.repository {
        Some(repo) => repo.clone(),
        None => String::new(),
    };
    let mut event = kiln_review_core::merge_train::MergeTrainEvent::new(
        kiln_review_core::merge_train::MergeTrainEventKind::Dequeued,
        repo,
        input.status.target_branch.clone(),
        input.now_ms,
    )
    .with_pr_numbers(vec![input.pr_number])
    .with_actor(input.actor.to_owned())
    .with_details(input.reason.to_owned());
    if let Some(base_sha) = &input.status.target_base_sha {
        event = event.with_base_sha(base_sha.clone());
    }
    crate::merge_train::dispatch_merge_train_event(input.hooks, &event);
}

fn apply_merge_train_enqueue(
    store: &crate::merge_train::MergeTrainStore,
    command: kiln_review_core::merge_train::MergeTrainCommand,
    pr_number: u64,
    touched_paths: Vec<String>,
    derivation: Option<kiln_review_core::merge_train::TransformDerivationRef>,
    now_ms: u64,
) -> Result<
    (
        kiln_review_core::merge_train::MergeTrainStatus,
        kiln_review_core::merge_train::CommandOutcome,
    ),
    crate::gateway::core::ReplyErr,
> {
    if touched_paths.is_empty() && derivation.is_none() {
        return store.apply(command, now_ms).map_err(|error| {
            crate::gateway::core::diag::mappers::merge_train_error_response(error).into()
        });
    }
    let mut commands = Vec::with_capacity(3);
    commands.push(command);
    if !touched_paths.is_empty() {
        commands.push(
            kiln_review_core::merge_train::MergeTrainCommand::SetTouchedPaths {
                pr_number,
                touched_paths,
            },
        );
    }
    if let Some(derivation) = derivation {
        commands.push(
            kiln_review_core::merge_train::MergeTrainCommand::AttachDerivationRef {
                pr_number,
                derivation,
            },
        );
    }
    let (status, outcomes) = store
        .apply_sequence(commands, now_ms)
        .map_err(crate::gateway::core::diag::mappers::merge_train_error_response)?;
    let outcome = outcomes
        .into_iter()
        .next()
        .unwrap_or_else(super::empty_command_outcome);
    Ok((status, outcome))
}

impl crate::gateway::core::Service {
    /// Fail-closed Cairn change validation before admitting a `change_id`-bound
    /// PR onto the merge train.
    ///
    /// Returns `Ok(None)` only when `repository` is not an enrolled project or
    /// has no local checkout; fails closed on registry errors, invalid changes,
    /// or unresolved `external_depends_on` blockers.
    fn enforce_merge_train_cairn_gate(
        &self,
        pr_number: u64,
        repository: &str,
        change_id: &str,
    ) -> Result<
        Option<kiln_review_core::merge_train::CairnChangeAdmissionVerdict>,
        crate::gateway::core::ReplyErr,
    > {
        let project = match self.projects.get(repository) {
            Ok(project) => project,
            Err(crate::projects::ProjectError::NotFound { .. }) => return Ok(None),
            Err(err) => {
                return Err(
                    crate::gateway::core::diag::mappers::project_error_response(err).into(),
                );
            }
        };
        if project.checkout.is_none() {
            return Ok(None);
        }
        let enrolled_projects = self
            .projects
            .list()
            .map_err(crate::gateway::core::diag::mappers::project_error_response)?;
        let validation = crate::cairn_lifecycle::validate_change_with_projects(
            &project,
            &enrolled_projects,
            change_id,
            self.config.cairn_executable.as_deref(),
        )
        .map_err(|err| {
            crate::gateway::core::err_reply(
                409,
                "fleet_merge_train_cairn_gate_rejected",
                format!(
                    "PR #{pr_number} cannot enter merge train: cairn change `{change_id}` validation failed ({err:?})"
                ),
            )
        })?;
        let verdict = kiln_review_core::merge_train::CairnChangeAdmissionVerdict {
            change_id: validation.change_id,
            passed: validation.passed,
            errors: validation.errors,
            unresolved_external_deps: validation.unresolved_external_deps,
        };
        kiln_review_core::merge_train::evaluate_cairn_change_admission(
            pr_number,
            Some(change_id),
            Some(&verdict),
            &kiln_review_core::merge_train::CairnMergeTrainGateConfig::strict(),
        )
        .map_err(|err| {
            crate::gateway::core::diag::mappers::merge_train_error_response(
                crate::merge_train::MergeTrainStoreError::Domain(err),
            )
        })?;
        Ok(Some(verdict))
    }

    pub(in crate::gateway) fn merge_train_status(
        &self,
        request: &crate::http::Request,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let (status, updated_ms) =
            self.merge_train
                .status_with_updated_ms(now_ms)
                .map_err(|error| {
                    crate::gateway::core::err_reply(500, "fleet_merge_train_store", error)
                })?;
        let payload = serde_json::json!(status);
        let etag = crate::gateway::core::diag::compute_json_etag("mt", updated_ms, &payload);
        if request.matches_etag(&etag) {
            return Ok(crate::http::Response::not_modified(etag));
        }
        Ok(crate::http::Response::new(200, payload).with_etag(etag))
    }

    pub(in crate::gateway) fn merge_train_enqueue(
        &self,
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.operator_or_token(machine)?;
        let parsed: MergeTrainEnqueueBody = crate::gateway::core::diag::parse_body(body)?;
        let actor = super::validate_merge_train_actor(parsed.actor.as_deref())?;
        let target_branch = parsed
            .target_branch
            .unwrap_or_else(|| kiln_review_core::merge_train::DEFAULT_TARGET_BRANCH.to_owned());
        let enqueued_at_ms = parsed.enqueued_at_ms.unwrap_or(now_ms);
        let repository = parsed.repository;
        let cairn_verdict = match parsed.change_id.as_deref() {
            Some(change_id) => {
                self.enforce_merge_train_cairn_gate(parsed.pr_number, &repository, change_id)?
            }
            None => None,
        };
        let enqueue_command = if let Some(verdict) = cairn_verdict {
            kiln_review_core::merge_train::MergeTrainCommand::EnqueueWithCairnGate {
                pr_number: parsed.pr_number,
                repository: repository.clone(),
                target_branch,
                head_sha: parsed.head_sha,
                change_id: parsed.change_id,
                author: parsed.author,
                reviewed: parsed.is_reviewed,
                last_green_ms: parsed.last_green_ms,
                enqueued_at_ms,
                cairn_gate_verdict: verdict,
            }
        } else {
            kiln_review_core::merge_train::MergeTrainCommand::Enqueue {
                pr_number: parsed.pr_number,
                repository: repository.clone(),
                target_branch,
                head_sha: parsed.head_sha,
                change_id: parsed.change_id,
                author: parsed.author,
                reviewed: parsed.is_reviewed,
                last_green_ms: parsed.last_green_ms,
                enqueued_at_ms,
            }
        };
        let derivation = parsed.derivation.map(super::into_derivation_ref);
        let (status, outcome) = apply_merge_train_enqueue(
            &self.merge_train,
            enqueue_command,
            parsed.pr_number,
            parsed.touched_paths,
            derivation,
            now_ms,
        )?;
        if !self.config.merge_train_hooks.is_empty() && self.is_commit_authority() {
            emit_enqueued_hook(&EnqueueHookInput {
                hooks: &self.config.merge_train_hooks,
                status: &status,
                outcome: &outcome,
                repository: &repository,
                pr_number: parsed.pr_number,
                actor: &actor,
                now_ms,
            });
        }
        crate::log::info(
            "api.merge_train_enqueued",
            serde_json::json!({
                "actor": actor,
                "authenticated_as": machine,
                "pr_number": parsed.pr_number,
                "position": outcome.queue_position,
            }),
        );
        Ok(super::merge_train_reply(&actor, machine, &status, &outcome))
    }

    pub(in crate::gateway) fn merge_train_dequeue(
        &self,
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.operator_or_token(machine)?;
        let parsed: kiln_fleet_core::wire_types::MergeTrainDequeueRequest =
            crate::gateway::core::diag::parse_body(body)?;
        let actor = super::validate_merge_train_actor(parsed.actor.as_deref())?;
        let reason = parsed
            .reason
            .map(|raw| raw.trim().to_owned())
            .filter(|trimmed| !trimmed.is_empty())
            .unwrap_or_else(|| "operator dequeue".to_owned());
        let command = kiln_review_core::merge_train::MergeTrainCommand::Dequeue {
            pr_number: parsed.pr_number,
            actor: actor.clone(),
            reason: reason.clone(),
        };
        let (status, outcome) = self
            .merge_train
            .apply(command, now_ms)
            .map_err(crate::gateway::core::diag::mappers::merge_train_error_response)?;
        if !self.config.merge_train_hooks.is_empty() && self.is_commit_authority() {
            emit_dequeued_hook(&DequeueHookInput {
                hooks: &self.config.merge_train_hooks,
                status: &status,
                pr_number: parsed.pr_number,
                actor: &actor,
                reason: &reason,
                now_ms,
            });
        }
        crate::log::info(
            "api.merge_train_dequeued",
            serde_json::json!({
                "actor": actor,
                "authenticated_as": machine,
                "pr_number": parsed.pr_number,
                "reason": reason,
            }),
        );
        Ok(super::merge_train_reply(&actor, machine, &status, &outcome))
    }
}

#[cfg(test)]
mod tests {
    fn build_cluster_service(
        root: &std::path::Path,
        node_name: &str,
        hook_exe: &std::path::Path,
    ) -> Result<std::sync::Arc<crate::gateway::core::Service>, String> {
        let enrollment = kiln_impl_core::Enrollment {
            repositories: std::collections::BTreeSet::from(["onixresearch/kiln".to_owned()]),
            actors: std::collections::BTreeSet::from(["operator".to_owned()]),
        };
        let enrollment_path = root.join(format!("{node_name}-enrollment.json"));
        std::fs::write(
            &enrollment_path,
            serde_json::to_vec(&enrollment).map_err(|err| err.to_string())?,
        )
        .map_err(|err| err.to_string())?;
        let doc = serde_json::json!({
            "schema": "kiln.fleet.v1",
            "machine": "britton-desktop",
            "listen": ["127.0.0.1:8095"],
            "peers": {},
            "operators": ["britton-desktop"],
            "tailscale": root.join("tailscale"),
            "implementer": {
                "database": root.join(format!("{node_name}.sqlite")),
                "enrollment": enrollment_path,
            },
            "inventory": root.join("inventory.json"),
            "swarm": null,
            "capture": null,
            "policy": {},
            "dispatch": { "enabled": false, "kinds": [] },
            "authority_operator": "britton-desktop",
            "merge_train_hooks": [{
                "id": "test-hook",
                "events": ["enqueued"],
                "executable": hook_exe,
                "args": ["--help"],
                "timeout_ms": 2000,
                "enabled": true
            }]
        });
        let config = crate::config::FleetConfig::from_json(
            &serde_json::to_vec(&doc).map_err(|err| err.to_string())?,
        )?;
        Ok(std::sync::Arc::new(crate::gateway::core::Service::new(
            config,
        )?))
    }

    #[test]
    fn cluster_attached_replicated_merge_train_enqueue_does_not_deadlock_and_followers_skip_hooks()
    -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
        let hook_exe = std::env::current_exe().map_err(|err| err.to_string())?;
        let key = crate::orchestrate::plane::cluster::ClusterKey::derive(
            b"0123456789abcdef0123456789abcdef",
        )
        .map_err(|err| err.to_string())?;

        let names = ["node-a", "node-b", "node-c"];
        let mut addrs = Vec::with_capacity(names.len());
        let mut listeners = Vec::with_capacity(names.len());
        for _ in &names {
            let listener =
                std::net::TcpListener::bind("127.0.0.1:0").map_err(|err| err.to_string())?;
            addrs.push(listener.local_addr().map_err(|err| err.to_string())?);
            listeners.push(listener);
        }
        drop(listeners);

        let mut nodes = Vec::with_capacity(names.len());
        for (idx, name) in names.iter().enumerate() {
            let service = build_cluster_service(dir.path(), name, &hook_exe)?;
            let mut peers = std::collections::BTreeMap::new();
            for (other_idx, other_name) in names.iter().enumerate() {
                if other_idx != idx
                    && let Some(&addr) = addrs.get(other_idx)
                {
                    peers.insert((*other_name).to_owned(), addr);
                }
            }
            let listen = *addrs.get(idx).ok_or("missing bound address")?;
            let settings =
                crate::orchestrate::plane::ClusterSettings::new(name, listen, peers, key.clone())
                    .with_bootstrap(idx == 0);
            let cluster = std::sync::Arc::new(
                crate::orchestrate::plane::ClusterCoordinator::start_with_snapshotter(
                    settings,
                    service.replica_applier(),
                    service.replica_snapshotter(),
                )
                .map_err(|err| err.to_string())?,
            );
            service.attach_cluster(std::sync::Arc::clone(&cluster));
            nodes.push(((*name).to_owned(), service, cluster));
        }

        // Wait up to 8s for a ready leader.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        let leader_idx = loop {
            if let Some(idx) = nodes
                .iter()
                .position(|(_, svc, _)| svc.is_commit_authority())
            {
                break idx;
            }
            if std::time::Instant::now() >= deadline {
                for (_, _, cluster) in &nodes {
                    let _ = cluster.shutdown();
                }
                return Err("timed out waiting for 3-node cluster leader election".to_owned());
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        };

        // Enqueue PR #42 on the leader; if KilnStateMachine::apply deadlocked on
        // self.is_commit_authority(), this call would block forever / timeout!
        let enqueue_req = crate::http::Request::new(
            "POST".into(),
            "/v1/merge-train/enqueue".into(),
            None,
            serde_json::json!({
                "pr_number": 42,
                "repository": "onixresearch/kiln",
                "head_sha": "0123456789abcdef0123456789abcdef01234567",
                "author": "britton",
                "actor": "britton-desktop",
                "reviewed": true,
                "last_green_ms": 1_800_000_000_000u64
            })
            .to_string()
            .into_bytes(),
        );
        let leader_svc = &nodes.get(leader_idx).ok_or("leader index out of range")?.1;
        let resp = leader_svc.route("britton-desktop", &enqueue_req, 1_800_000_000_000);
        assert_eq!(
            resp.status, 200,
            "replicated merge-train enqueue must succeed without apply-thread deadlock: {}",
            resp.body
        );

        // Verify all followers see PR #42 replicated AND report is_commit_authority() == false
        // (so followers never fire external merge-train hooks during replicated apply).
        let converge_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        for (idx, (name, svc, _)) in nodes.iter().enumerate() {
            if idx != leader_idx {
                assert!(
                    !svc.is_commit_authority(),
                    "follower {name} must NOT report commit authority (hooks must stay suppressed)"
                );
            }
            loop {
                let status_req = crate::http::Request::new(
                    "GET".into(),
                    "/v1/merge-train/status".into(),
                    None,
                    Vec::new(),
                );
                let status_resp = svc.route("britton-desktop", &status_req, 1_800_000_001_000);
                let has_pr_42 = status_resp
                    .body
                    .pointer("/queue")
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|queue| {
                        queue.iter().any(|item| {
                            item.pointer("/entry/pr_number")
                                .and_then(serde_json::Value::as_u64)
                                == Some(42)
                        })
                    });
                if has_pr_42 {
                    break;
                }
                if std::time::Instant::now() >= converge_deadline {
                    for (_, _, cluster) in &nodes {
                        let _ = cluster.shutdown();
                    }
                    return Err(format!(
                        "node {name} did not replicate PR #42: {}",
                        status_resp.body
                    ));
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        }

        for (_, _, cluster) in &nodes {
            let _ = cluster.shutdown();
        }
        Ok(())
    }

    #[test]
    fn merge_train_enqueue_fails_closed_on_invalid_or_blocked_cairn_change() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
        let hook_exe = std::env::current_exe().map_err(|err| err.to_string())?;
        let service = build_cluster_service(dir.path(), "single-node", &hook_exe)?;
        let checkout = dir.path().join("kiln-repo");
        std::fs::create_dir_all(&checkout).map_err(|err| err.to_string())?;

        service
            .projects
            .enroll(
                "onixresearch/kiln",
                Some("kiln"),
                Some(&checkout),
                crate::projects::ProjectMode::Dispatchable,
                1_800_000_000_000,
            )
            .map_err(|err| format!("{err:?}"))?;
        let project = service
            .projects
            .get("onixresearch/kiln")
            .map_err(|err| format!("{err:?}"))?;

        // Create a valid policy-compliant Cairn change.
        crate::cairn_lifecycle::create_change(
            &project,
            "valid-mt-change",
            "Deliver merge-train gated feature",
            Some("train"),
            None,
        )
        .map_err(|err| format!("{err:?}"))?;

        // Create a second change and corrupt its metadata.json with typo key `depend_on`.
        crate::cairn_lifecycle::create_change(
            &project,
            "broken-mt-change",
            "Deliver broken metadata change",
            Some("train"),
            None,
        )
        .map_err(|err| format!("{err:?}"))?;
        std::fs::write(
            checkout.join(".cairn/changes/broken-mt-change/metadata.json"),
            r#"{"depend_on": ["valid-mt-change"]}"#,
        )
        .map_err(|err| err.to_string())?;

        // 1. Malformed Cairn change MUST fail closed with 409 before entering the merge train.
        let bad_req = crate::http::Request::new(
            "POST".into(),
            "/v1/merge-train/enqueue".into(),
            None,
            serde_json::json!({
                "pr_number": 901,
                "repository": "onixresearch/kiln",
                "head_sha": "0123456789abcdef0123456789abcdef01234567",
                "change_id": "broken-mt-change",
                "author": "britton",
                "actor": "britton-desktop",
                "reviewed": true,
                "last_green_ms": 1_800_000_000_000u64
            })
            .to_string()
            .into_bytes(),
        );
        let bad_resp = service.route("britton-desktop", &bad_req, 1_800_000_000_000);
        assert_eq!(
            bad_resp.status, 409,
            "malformed Cairn change must fail closed with HTTP 409: {}",
            bad_resp.body
        );

        // 2. Change with unresolved `external_depends_on` MUST fail closed with 409.
        crate::cairn_lifecycle::create_change(
            &project,
            "blocked-mt-change",
            "Deliver externally blocked feature",
            Some("train"),
            None,
        )
        .map_err(|err| format!("{err:?}"))?;
        std::fs::write(
            checkout.join(".cairn/changes/blocked-mt-change/metadata.json"),
            r#"{"external_depends_on": ["onixresearch/aspen:pending-raft-wave"]}"#,
        )
        .map_err(|err| err.to_string())?;

        let blocked_req = crate::http::Request::new(
            "POST".into(),
            "/v1/merge-train/enqueue".into(),
            None,
            serde_json::json!({
                "pr_number": 903,
                "repository": "onixresearch/kiln",
                "head_sha": "fedcba9876543210fedcba9876543210fedcba98",
                "change_id": "blocked-mt-change",
                "author": "britton",
                "actor": "britton-desktop",
                "reviewed": true,
                "last_green_ms": 1_800_000_000_000u64
            })
            .to_string()
            .into_bytes(),
        );
        let blocked_resp = service.route("britton-desktop", &blocked_req, 1_800_000_000_000);
        assert_eq!(
            blocked_resp.status, 409,
            "external_depends_on-blocked Cairn change must fail closed with HTTP 409: {}",
            blocked_resp.body
        );
        assert!(
            blocked_resp
                .body
                .to_string()
                .contains("onixresearch/aspen:pending-raft-wave"),
            "rejection body should surface unresolved external dependency: {}",
            blocked_resp.body
        );

        // 3. Valid policy-compliant Cairn change is admitted cleanly (HTTP 200).
        let ok_req = crate::http::Request::new(
            "POST".into(),
            "/v1/merge-train/enqueue".into(),
            None,
            serde_json::json!({
                "pr_number": 902,
                "repository": "onixresearch/kiln",
                "head_sha": "abcdef0123456789abcdef0123456789abcdef01",
                "change_id": "valid-mt-change",
                "author": "britton",
                "actor": "britton-desktop",
                "reviewed": true,
                "last_green_ms": 1_800_000_000_000u64
            })
            .to_string()
            .into_bytes(),
        );
        let ok_resp = service.route("britton-desktop", &ok_req, 1_800_000_000_000);
        assert_eq!(
            ok_resp.status, 200,
            "valid Cairn change must be admitted to merge train: {}",
            ok_resp.body
        );
        Ok(())
    }
}
