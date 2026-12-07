use super::*;
use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use zeroize::Zeroize;

/// Real pipeline entry point. Compiled commands come only from the reviewed plan,
/// finance reserves before the first child can start, and retries never rerun an
/// interrupted attempt. Parallel-ready jobs are executed sequentially.
pub fn run_pipeline(
    db: &mut Connection,
    actor: &crate::Actor,
    request: PipelineRequest,
    now_ms: u64,
    cancellation: &AtomicBool,
) -> Result<Value, String> {
    let actor = crate::accounts::require_project(
        db,
        actor,
        &request.project,
        &["owner", "admin", "member"],
    )?;
    if !crate::identifier(&request.attempt_id)
        || !crate::identifier(&request.price_id)
        || !crate::identifier(&request.class)
        || now_ms > i64::MAX as u64
    {
        return Err("invalid execution admission identity".into());
    }
    let plan = crate::pipelines::reviewed(db, &actor, &request.project, &request.pipeline_id)?;
    let (config_id, config) = configuration(db)?;
    let work = workspace(&config, &actor.organization, &request)?;
    let identity = crate::identity(
        &json!({"organization":actor.organization,"request":request,"configuration":config_id,"plan":plan.identity}),
    )?;
    let prior:Option<(String,String,Option<String>)>=db.query_row("SELECT request_identity,state,result FROM hosted_execution WHERE org=?1 AND attempt=?2",params![actor.organization,request.attempt_id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(|e|e.to_string())?;
    if let Some((old, state, result)) = prior {
        if old != identity {
            return Err("execution attempt identity conflict".into());
        }
        return result.map(|r|serde_json::from_str(&r).map_err(|e|e.to_string())).unwrap_or_else(||Ok(json!({"attempt_id":request.attempt_id,"state":state,"uncertain":true,"rerun":false})));
    }
    let attempt = Attempt {
        organization: &actor.organization,
        request: &request,
        identity: &identity,
        config_identity: &config_id,
        now_ms,
    };
    let trigger = match trigger_gate(db, &attempt, &plan, &work)? {
        Ok(trigger) => trigger,
        Err(skipped) => return Ok(skipped),
    };
    if plan.jobs.is_empty() || plan.jobs.len() > 128 {
        return Err("pipeline execution size rejected".into());
    }
    let mut maximum_ms = 0_u64;
    let mut step_count = 0_usize;
    let mut operator_maximum = u64::MAX;
    let mut hold_reserve_ms = 0_u64;
    let host_facts = crate::microvm::read_host_facts();
    for job in &plan.jobs {
        let backend = config
            .runners
            .get(&job.runner)
            .ok_or_else(|| format!("runner '{}' has no reviewed backend mapping", job.runner))?;
        admit_backend(backend, &request.trust)?;
        if matches!(backend, Backend::Unikernel { .. }) != job.unikernel.is_some() {
            return Err("unikernel test requires its dedicated backend and TestSpec".into());
        }
        if let Some(spec) = &job.unikernel {
            crate::unikernel::validate_spec(spec)?;
            if request.trust != "trusted"
                || !job.steps.is_empty()
                || config.cache.is_some()
                || config.workload.iter().any(|p| {
                    p.organization == actor.organization
                        && p.runner == job.runner
                        && p.project == request.project
                })
            {
                return Err(
                    "unikernel tests are trusted, shell-free, cache-free and credential-free only"
                        .into(),
                );
            }
        }
        admit_untrusted_runner(backend, request.untrusted.as_ref())?;
        if matches!(
            backend,
            Backend::Firecracker {
                untrusted_capable: true,
                ..
            }
        ) {
            admit_untrusted_host(backend, &host_facts)?;
        }
        admit_cache_partition(backend, &host_facts)?;
        if request.trust == "trusted"
            && !config
                .trusted_projects
                .iter()
                .any(|p| p.organization == actor.organization && p.project == request.project)
        {
            return Err("trusted execution requires operator-admitted organization/project, not a customer trust assertion".into());
        }
        let price = config
            .pricing
            .iter()
            .find(|p| {
                p.organization == actor.organization
                    && p.runner == job.runner
                    && p.price_id == request.price_id
                    && p.class == request.class
            })
            .ok_or("organization/runner has no matching operator-approved execution price/class")?;
        operator_maximum = operator_maximum.min(price.max_units);
        if job.timeout_ms == 0
            || job.timeout_ms > config.maximum_timeout_ms
            || (job.steps.is_empty() && job.unikernel.is_none())
            || job.steps.len() > 128
        {
            return Err("job resource/deadline policy denied".into());
        }
        step_count = step_count
            .checked_add(job.steps.len())
            .ok_or("step count overflow")?;
        if step_count > 128 {
            return Err("pipeline step limit exceeded".into());
        }
        maximum_ms = maximum_ms
            .checked_add(job.timeout_ms)
            .and_then(|v| v.checked_add(20_000))
            .ok_or("pipeline deadline overflow")?;
        // At most one job per attempt fails (later jobs are skipped), so one
        // grace covers every hold; zero unless a hold is possible at all.
        hold_reserve_ms = hold_reserve_ms.max(kiln_microvm::debug_hold::reserve_ms(
            debug_hold_policy(backend),
            hold_grants(&config, &actor.organization, &request, &job.runner),
        ));
    }
    maximum_ms = maximum_ms
        .checked_add(hold_reserve_ms)
        .ok_or("pipeline deadline overflow")?;
    if maximum_ms > 3_600_000 {
        return Err("pipeline admission exceeds one-hour capability boundary".into());
    }
    let price = crate::finance::trusted_price(db, &actor.organization, &request.price_id)?;
    if price.class != request.class {
        return Err("operator price class mismatch".into());
    }
    let maximum_units = reservation_units(
        maximum_ms,
        price.unit_ms,
        operator_maximum.min(price.max_units),
    )?;
    let unit = format!(
        "kiln-hosted-{}.service",
        identity
            .get(..32)
            .ok_or("execution identity length invalid")?
    );
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    if let Err(error) = check_capacity(&tx, config.maximum_concurrent) {
        drop(tx);
        // r[impl kiln.hosted.microvm.debug_hold.end]
        // A denied admission is capacity pressure; held VMs give way.
        if config
            .runners
            .values()
            .any(|backend| debug_hold_policy(backend).is_some_and(|policy| policy.enabled))
        {
            crate::debug_hold::record_capacity_pressure(db)?;
        }
        return Err(error);
    }
    tx.execute(
        "INSERT INTO hosted_execution VALUES(?1,?2,?3,?4,?5,?6,?7,'reserved',?8,NULL)",
        params![
            actor.organization,
            request.project,
            request.attempt_id,
            request.pipeline_id,
            identity,
            config_id,
            unit,
            crate::sqlite_integer(now_ms)?
        ],
    )
    .map_err(|e| e.to_string())?;
    reserve_placements(
        &tx,
        PlacementScope {
            organization: &actor.organization,
            attempt: &request.attempt_id,
            project: &request.project,
        },
        &plan,
        &config,
        untrusted_run(&request),
        now_ms,
    )?;
    tx.commit().map_err(|e| e.to_string())?;
    let financial_exists: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM finance_reservations WHERE org=?1 AND attempt=?2)",
            params![actor.organization, request.attempt_id],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if financial_exists {
        db.execute(
            "UPDATE hosted_execution SET state='not_dispatched' WHERE org=?1 AND attempt=?2",
            params![actor.organization, request.attempt_id],
        )
        .map_err(|e| e.to_string())?;
        return Err(
            "preexisting financial attempt cannot authorize a new execution dispatch".into(),
        );
    }
    let financial = crate::finance::reserve(
        db,
        &actor,
        json!({"attempt_id":request.attempt_id,"price_id":request.price_id,"class":request.class,"max_units":maximum_units,"binding":{"project":request.project,"pipeline":request.pipeline_id,"job":identity}}),
        now_ms,
    );
    if let Err(error) = financial {
        db.execute("UPDATE hosted_execution SET state='not_dispatched',result=?3 WHERE org=?1 AND attempt=?2",params![actor.organization,request.attempt_id,json!({"state":"not_dispatched","reason":error}).to_string()]).map_err(|e|e.to_string())?;
        return Err(error);
    }
    db.execute(
        "UPDATE hosted_execution SET state='running' WHERE org=?1 AND attempt=?2",
        params![actor.organization, request.attempt_id],
    )
    .map_err(|e| e.to_string())?;
    let started = Instant::now();
    let mut jobs = Vec::new();
    let mut successful = std::collections::BTreeSet::new();
    let mut state = "succeeded";
    let mut cleanup = true;
    let mut output_budget = config.maximum_output_bytes;
    for job in &plan.jobs {
        if !job.needs.iter().all(|need| successful.contains(need)) {
            jobs.push(json!({"job":job.id,"state":"skipped_dependency"}));
            continue;
        }
        if state != "succeeded" {
            jobs.push(json!({"job":job.id,"state":"skipped"}));
            continue;
        }
        let queued_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let job_started = Instant::now();
        let mut steps = Vec::new();
        let mut microvm: Option<Value> = None;
        let bound_job = crate::identity(
            &json!({"attempt":request.attempt_id,"job":job.id,"organization":actor.organization,"project":request.project}),
        )?;
        // r[impl kiln.untrusted.execution]
        let grants = job_grants(
            &config,
            &actor.organization,
            &request.project,
            &job.runner,
            request.untrusted.is_some(),
        );
        let policy = grants.workload;
        let firecracker = matches!(
            config.runners.get(&job.runner),
            Some(Backend::Firecracker { .. })
        );
        let cache_image_dir = firecracker
            .then(tempfile::tempdir)
            .transpose()
            .map_err(|e| e.to_string())?;
        let job_identity = crate::identity(job)?;
        let cache_now_ms = now_ms
            .checked_add(
                u64::try_from(started.elapsed().as_millis()).map_err(|_| "clock overflow")?,
            )
            .ok_or("clock overflow")?;
        let mut cache_context = crate::cache::Context {
            organization: &actor.organization,
            project: &request.project,
            runner: &job.runner,
            plan_identity: &plan.identity,
            job_identity: &job_identity,
            configuration_identity: &config_id,
            workspace: &work,
            now_ms: cache_now_ms,
        };
        let mut cache_key = None;
        let mut cache_image = None;
        let mut cache_tar = None;
        let cache_paths = config
            .cache
            .as_ref()
            .and_then(|cache| cache.policy(&cache_context))
            .map(|policy| {
                policy
                    .worker
                    .paths
                    .iter()
                    .filter_map(|path| path.to_str().map(str::to_owned))
                    .collect::<Vec<_>>()
            });
        let cache_max_bytes = config
            .cache
            .as_ref()
            .and_then(|cache| cache.policy(&cache_context))
            .map_or(0, |policy| crate::cache::maximum_tar_bytes(&policy.worker));
        let mut cache_ms = None;
        let mut cache_outcome = "disabled_unconfigured";
        let mut cache_observation = json!({"outcome":cache_outcome,"duration_ms":null});
        let credential_grants =
            policy.is_some_and(|p| p.audience.is_some() || !p.secrets.is_empty());
        if !grants.cache {
            cache_outcome = "disabled_untrusted";
            cache_observation = json!({"outcome":cache_outcome,"duration_ms":null});
        } else if credential_grants {
            cache_outcome = "disabled_secret_grants";
            cache_observation = json!({"outcome":cache_outcome,"duration_ms":null});
        } else if let Some(cache) = &config.cache {
            if cache.policy(&cache_context).is_some() {
                let cache_started = Instant::now();
                let mut cache_image_candidate = None;
                let restored = if firecracker {
                    let policy = config
                        .runners
                        .get(&job.runner)
                        .and_then(crate::microvm::machine_policy)
                        .ok_or("cache runner has no machine policy")?;
                    let directory = cache_image_dir
                        .as_ref()
                        .ok_or("cache image directory unavailable")?;
                    let image = directory.path().join("cache.img");
                    let result = crate::cache::restore_image(
                        cache,
                        &cache_context,
                        &image,
                        u64::from(policy.source_image_mib) * 1_048_576,
                    );
                    cache_image_candidate = Some(image);
                    result
                } else {
                    crate::cache::restore(cache, &cache_context)
                };
                match restored {
                    Ok((key, observation)) => {
                        let permits_publication = observation.permits_publication();
                        cache_outcome = if observation.outcome == "hit" {
                            "hit"
                        } else {
                            "miss"
                        };
                        cache_observation = json!({"restore":observation});
                        if permits_publication {
                            cache_key = Some(key);
                        } else {
                            cache_observation.as_object_mut().ok_or("cache receipt is not an object")?.insert("publish".into(), json!({
                                "outcome": "skipped_restore_disabled", "key": key.identity()?,
                                "entry_blake3": null, "source_tier": "local", "duration_ms": null,
                            }));
                        }
                        if cache_outcome == "hit" {
                            cache_image = cache_image_candidate;
                        }
                    }
                    Err(error) => {
                        cache_outcome = "rejected";
                        state = "failed";
                        cache_observation = json!({"outcome":"rejected","reason":error});
                    }
                }
                cache_ms =
                    Some(u64::try_from(cache_started.elapsed().as_millis()).unwrap_or(u64::MAX));
            } else {
                cache_outcome = "disabled_policy";
                cache_observation = json!({"outcome":cache_outcome,"duration_ms":null});
            }
        }
        let mut secret_environment = BTreeMap::new();
        let mut redactions = Vec::new();
        let mut capability_admitted = false;
        let credential_result = (|| -> Result<(), String> {
            if state != "succeeded" {
                return Err("cache admission rejected before customer dispatch".into());
            }
            let Some(policy) = policy else {
                return Ok(());
            };
            let current_ms = now_ms
                .checked_add(
                    u64::try_from(started.elapsed().as_millis()).map_err(|_| "clock overflow")?,
                )
                .ok_or("clock overflow")?;
            // r[impl kiln.hosted.fleet.secret_generation]
            // Selection is operator-authored, but capability fields come from
            // the currently admitted fleet observation, never the config bytes.
            let selected = policy
                .fleet
                .as_ref()
                .ok_or("workload fleet generation absent")?;
            let fleet = crate::fleet::require_active_generation(db, &actor.organization, selected)?;
            let binding = crate::secrets::JobBinding {
                organization: actor.organization.clone(),
                project: request.project.clone(),
                job: bound_job.clone(),
                admission_identity: identity.clone(),
                fleet,
                expires_ms: now_ms
                    .checked_add(maximum_ms)
                    .ok_or("capability expiry overflow")?,
                audiences: policy.audience.iter().cloned().collect(),
                secrets: policy
                    .secrets
                    .iter()
                    .map(|s| crate::secrets::SecretGrant {
                        name: s.name.clone(),
                        revision: s.revision,
                    })
                    .collect(),
            };
            let capability = crate::secrets::begin_job(db, &binding, current_ms)?;
            capability_admitted = true;
            for grant in &policy.secrets {
                let delivered = crate::secrets::resolve_for_job(
                    db,
                    capability.as_str(),
                    &grant.name,
                    current_ms,
                )?;
                let value = delivered
                    .value
                    .as_str()
                    .map_err(|_| "delivered secret is not valid UTF-8")?
                    .to_owned();
                redactions.push(value.clone());
                secret_environment.insert(grant.environment.clone(), value);
            }
            if let Some(audience) = &policy.audience {
                let token =
                    crate::secrets::exchange(db, capability.as_str(), audience, current_ms)?;
                let value = token.as_str().to_owned();
                redactions.push(value.clone());
                secret_environment.insert("KILN_WORKLOAD_TOKEN".into(), value);
            }
            Ok(())
        })();
        if let Err(error) = credential_result {
            state = "failed";
            steps.push(json!({"state":"not_dispatched","reason":error}));
        } else if let Some(spec) = &job.unikernel {
            let backend = config
                .runners
                .get(&job.runner)
                .ok_or("unikernel backend missing")?;
            let deadline = job_started + std::time::Duration::from_millis(job.timeout_ms);
            match crate::unikernel::run_job(
                &config,
                backend,
                crate::unikernel::Job {
                    workspace: &work,
                    spec,
                    unit: &unit,
                    deadline,
                    output_budget,
                    cancellation,
                    placement: Some((db, &actor.organization, &request.attempt_id, &job.id)),
                },
            ) {
                Ok((observation, vm)) => {
                    absorb(
                        Ok(observation),
                        &mut state,
                        &mut cleanup,
                        &mut output_budget,
                        &redactions,
                        &mut steps,
                    );
                    microvm = Some(vm);
                }
                Err(error) => {
                    state = "failed";
                    steps.push(json!({"name":"test","state":"failed","reason":error}));
                }
            }
        } else if let Some(runner) = config.runners.get(&job.runner).and_then(|backend| {
            crate::microvm::Runner::from_backend(backend)
                .or_else(|| crate::microvm::Runner::from_cloud_hypervisor(backend))
        }) {
            let elapsed = u64::try_from(job_started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let remaining = job.timeout_ms.saturating_sub(elapsed);
            if remaining == 0 {
                state = "failed";
                steps.push(json!({"state":"timed_out"}));
            } else if output_budget < 1024 {
                state = "failed";
                steps.push(json!({"state":"output_budget_exhausted"}));
            } else {
                let output_limit = (output_budget / 12).max(1);
                let mut guest_steps = Vec::with_capacity(job.steps.len());
                let mut rejected = None;
                for step in &job.steps {
                    let mut environment = step.env.clone();
                    for (name, value) in &secret_environment {
                        environment.insert(name.clone(), value.clone());
                    }
                    match kiln_microvm::protocol::guest_step(
                        runner.policy.guest_shell,
                        matches!(step.shell, crate::pipelines::Shell::Bash),
                        &step.run,
                        &step.working_directory,
                        &environment,
                        output_limit,
                    ) {
                        Ok(guest) => guest_steps.push((step.name.clone(), guest)),
                        Err(error) => rejected = Some(error),
                    }
                    for value in environment.values_mut() {
                        value.zeroize();
                    }
                }
                if let Some(error) = rejected {
                    state = "failed";
                    steps.push(json!({"state":"not_dispatched","reason":error}));
                } else {
                    let mut grants =
                        hold_grants(&config, &actor.organization, &request, &job.runner);
                    // Any delivered credential rules a hold out, whatever its source.
                    grants.secrets |= !secret_environment.is_empty();
                    let host_preflight_override =
                        config
                            .runners
                            .get(&job.runner)
                            .and_then(|backend| match backend {
                                Backend::Firecracker {
                                    host_preflight_override,
                                    ..
                                } => host_preflight_override.as_deref(),
                                _ => None,
                            });
                    let outcome = crate::microvm::run_job(
                        db,
                        &config,
                        &runner,
                        &crate::microvm::Job {
                            organization: &actor.organization,
                            project: &request.project,
                            attempt: &request.attempt_id,
                            job: &job.id,
                            runner: &job.runner,
                            workspace: &work,
                            steps: &guest_steps,
                            unit: &unit,
                            timeout_ms: remaining,
                            cache_image: cache_image.as_deref(),
                            cache_paths: cache_key.as_ref().and(cache_paths.as_deref()),
                            cache_max_bytes,
                            grants,
                        },
                        &host_facts,
                        host_preflight_override,
                        cancellation,
                    );
                    for (_, guest) in &mut guest_steps {
                        for value in guest.environment.values_mut() {
                            value.zeroize();
                        }
                    }
                    cache_tar = outcome.cache_tar;
                    for observation in outcome.steps {
                        if !absorb(
                            Ok(observation),
                            &mut state,
                            &mut cleanup,
                            &mut output_budget,
                            &redactions,
                            &mut steps,
                        ) {
                            break;
                        }
                    }
                    let mut vm = outcome.vm;
                    redact_value(&mut vm, &redactions);
                    microvm = Some(vm);
                }
            }
        } else {
            for step in &job.steps {
                let elapsed = u64::try_from(job_started.elapsed().as_millis()).unwrap_or(u64::MAX);
                let remaining = job.timeout_ms.saturating_sub(elapsed);
                if remaining == 0 {
                    state = "failed";
                    steps.push(json!({"state":"timed_out"}));
                    break;
                }
                let backend = config
                    .runners
                    .get(&job.runner)
                    .ok_or("admitted runner mapping absent")?;
                if output_budget < 1024 {
                    state = "failed";
                    steps.push(json!({"state":"output_budget_exhausted"}));
                    break;
                }
                let mut environment = step.env.clone();
                for (name, value) in &secret_environment {
                    environment.insert(name.clone(), value.clone());
                }
                let observation = run_step(
                    &config,
                    StepRequest {
                        backend,
                        workspace: &work,
                        step,
                        environment: &environment,
                        unit: &unit,
                        timeout_ms: remaining,
                        output_limit: (output_budget / 12).max(1),
                    },
                    cancellation,
                );
                for name in secret_environment.keys() {
                    if let Some(value) = environment.get_mut(name) {
                        value.zeroize();
                    }
                }
                if !absorb(
                    observation,
                    &mut state,
                    &mut cleanup,
                    &mut output_budget,
                    &redactions,
                    &mut steps,
                ) {
                    break;
                }
            }
        }
        if capability_admitted
            && crate::secrets::finish_job(
                db,
                &actor.organization,
                &request.project,
                &bound_job,
                &identity,
            )
            .is_err()
        {
            state = "unknown";
        }
        for value in secret_environment.values_mut() {
            value.zeroize();
        }
        for value in &mut redactions {
            value.zeroize();
        }
        if state == "succeeded"
            && cleanup
            && firecracker
            && let (Some(cache), Some(key), Some(tar)) = (&config.cache, &cache_key, cache_tar)
        {
            let cache_started = Instant::now();
            let publish_context = crate::cache::Context {
                now_ms: now_ms
                    .checked_add(
                        u64::try_from(started.elapsed().as_millis())
                            .map_err(|_| "clock overflow")?,
                    )
                    .ok_or("clock overflow")?,
                ..cache_context
            };
            let published = (|| {
                let workspace = tempfile::tempdir().map_err(|e| e.to_string())?;
                kiln_microvm::archive::extract_files(
                    &tar,
                    workspace.path(),
                    cache.maximum_files,
                    u64::try_from(cache.maximum_entry_bytes).unwrap_or(u64::MAX),
                )?;
                crate::cache::publish_extracted(cache, &publish_context, workspace.path(), key)
            })();
            let duration = u64::try_from(cache_started.elapsed().as_millis()).unwrap_or(u64::MAX);
            cache_ms = Some(
                cache_ms
                    .unwrap_or(0)
                    .checked_add(duration)
                    .ok_or("cache duration overflow")?,
            );
            let fields = cache_observation
                .as_object_mut()
                .ok_or("cache observation is not an object")?;
            match published {
                Ok(observation) => {
                    fields.insert("publish".into(), json!(observation));
                }
                Err(error) => {
                    fields.insert("publish_error".into(), json!(error));
                }
            }
        }
        if state == "succeeded"
            && cleanup
            && !firecracker
            && let (Some(cache), Some(key)) = (&config.cache, &cache_key)
        {
            let cache_started = Instant::now();
            cache_context.now_ms = now_ms
                .checked_add(
                    u64::try_from(started.elapsed().as_millis()).map_err(|_| "clock overflow")?,
                )
                .ok_or("clock overflow")?;
            let published = crate::cache::publish(cache, &cache_context, key);
            let duration = u64::try_from(cache_started.elapsed().as_millis()).unwrap_or(u64::MAX);
            cache_ms = Some(
                cache_ms
                    .unwrap_or(0)
                    .checked_add(duration)
                    .ok_or("cache duration overflow")?,
            );
            let fields = cache_observation
                .as_object_mut()
                .ok_or("cache observation is not an object")?;
            match published {
                Ok(observation) => {
                    fields.insert("publish".into(), json!(observation));
                }
                Err(error) => {
                    state = "failed";
                    cache_outcome = "rejected";
                    fields.insert(
                        "publish".into(),
                        json!({"outcome":"rejected","reason":error}),
                    );
                }
            }
        }
        if state == "succeeded" {
            successful.insert(job.id.clone());
        }
        let mut job_record =
            json!({"job":job.id,"state":state,"steps":steps,"cache":cache_observation});
        if let (Some(fields), Some(vm)) = (job_record.as_object_mut(), microvm) {
            fields.insert("microvm".into(), vm);
        }
        jobs.push(job_record);
        crate::fleet::record_timing(
            db,
            &actor.organization,
            &bound_job,
            queued_ms,
            cache_ms,
            now_ms,
            cache_outcome,
        )?;
    }
    let elapsed_ms =
        u64::try_from(started.elapsed().as_millis()).map_err(|_| "host clock duration overflow")?;
    let evidence = crate::identity(
        &json!({"attempt":request.attempt_id,"elapsed_ms":elapsed_ms,"jobs":jobs,"cleaned":cleanup}),
    )?;
    let qualification_references = plan
        .jobs
        .iter()
        .filter_map(|job| match config.runners.get(&job.runner) {
            Some(
                Backend::Qemu {
                    qualification_identity: Some(reference),
                    ..
                }
                | Backend::Firecracker {
                    qualification_identity: Some(reference),
                    ..
                },
            ) => Some(reference.clone()),
            _ => None,
        })
        .collect::<std::collections::BTreeSet<_>>();
    let mut result = json!({"attempt_id":request.attempt_id,"pipeline":request.pipeline_id,"state":state,"elapsed_ms":elapsed_ms,"cleaned":cleanup,"evidence":evidence,"jobs":jobs,"requested_trust":request.trust,"hostile_isolation_claim":false,"operator_qualification_references":qualification_references,"qualification_evidence":"external independent evidence required"});
    if let (Some(trigger), Some(fields)) = (trigger, result.as_object_mut()) {
        fields.insert("trigger".into(), trigger);
    }
    let outcome = canonical_outcome(&result)?;
    if let Some(fields) = result.as_object_mut() {
        fields.insert("canonical_outcome".into(), json!(outcome));
    }
    let settlement = if state == "unknown" || !cleanup {
        crate::finance::observe_unknown_trusted(
            db,
            &actor.organization,
            &request.attempt_id,
            &evidence,
            &evidence,
            now_ms,
        )
    } else {
        crate::finance::settle_elapsed_trusted(
            db,
            &actor.organization,
            &request.attempt_id,
            &crate::finance::ElapsedMeasurement {
                receipt_id: &evidence,
                elapsed_ms,
                execution_outcome: state,
                evidence: &evidence,
            },
            now_ms,
        )
    };
    if let Err(error) = settlement {
        let fields = result
            .as_object_mut()
            .ok_or("execution receipt is not an object")?;
        fields.insert("financial_obligation".into(), json!("reserved"));
        fields.insert("settlement_error".into(), json!(error));
    }
    db.execute(
        "UPDATE hosted_execution SET state=?3,result=?4 WHERE org=?1 AND attempt=?2",
        params![
            actor.organization,
            request.attempt_id,
            if cleanup { state } else { "unknown" },
            result.to_string()
        ],
    )
    .map_err(|e| e.to_string())?;
    Ok(result)
}
