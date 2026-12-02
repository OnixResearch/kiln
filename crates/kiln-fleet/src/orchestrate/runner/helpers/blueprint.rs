//! Pure workspace identity, scope extraction, and interactive dispatch planning.

/// Inputs bound into [`workspace_identity`].
#[derive(Clone, Copy, Debug)]
pub struct WorkspaceIdentityInput<'a> {
    pub attempt: &'a kiln_types::ContentId,
    pub fence: u64,
    pub machine: &'a str,
    pub path: &'a str,
    pub branch: &'a str,
    pub base: &'a str,
}

/// The exact git base commit of the work.
#[must_use]
pub fn git_base(work: &kiln_impl_core::ImplementationWork) -> Option<String> {
    work.base
        .as_ref()
        .filter(|base| {
            base.provider_namespace.as_str() == "git" && base.native_kind.as_str() == "commit"
        })
        .map(|base| base.native_id.as_str().to_owned())
}

/// Fleet scopes of the work's permitted paths: each path up to its first
/// glob segment, the whole repository when a path is empty, all glob or
/// unparseable (never narrower than the work).
#[must_use]
pub fn work_scopes(work: &kiln_impl_core::ImplementationWork) -> Vec<kiln_fleet_core::FleetScope> {
    let whole = || {
        kiln_fleet_core::parse_scope(&work.repository, kiln_fleet_core::WHOLE_REPOSITORY_PATH).ok()
    };
    if work.permitted_paths.is_empty() {
        return whole().into_iter().collect();
    }
    let mut scopes = Vec::with_capacity(work.permitted_paths.len());
    for path in &work.permitted_paths {
        let root: Vec<&str> = path
            .split('/')
            .take_while(|segment| !segment.contains(['*', '?', '[', '{']))
            .collect();
        let root = root.join("/");
        let scope = if root.is_empty() {
            whole()
        } else {
            kiln_fleet_core::parse_scope(&work.repository, &root)
                .ok()
                .or_else(whole)
        };
        if let Some(scope) = scope
            && !scopes.contains(&scope)
        {
            scopes.push(scope);
        }
    }
    scopes
}

/// `<worktree_root>/<attempt12>`, the path the herdr adapter creates.
///
/// # Errors
/// Returns a diagnostic for an invalid attempt identity.
pub fn worktree_path(
    machine: &kiln_adapter_herdr::HerdrMachine,
    attempt: &kiln_types::ContentId,
) -> Result<String, String> {
    Ok(format!(
        "{}/{}",
        machine.worktree_root.trim_end_matches('/'),
        kiln_adapter_herdr::attempt_short(attempt)?
    ))
}

/// BLAKE3 over the attempt, fence, machine, worktree path, branch and base:
/// the interactive plan's workspace identity, which the herdr receipt binds.
///
/// # Errors
/// Returns a diagnostic for an invalid identity.
pub fn workspace_identity(
    input: &WorkspaceIdentityInput<'_>,
) -> Result<kiln_types::ContentId, String> {
    let mut hasher = blake3::Hasher::new();
    for field in [
        super::constants::WORKSPACE_IDENTITY_SCHEMA,
        input.attempt.as_str(),
    ] {
        length_prefixed(&mut hasher, field)?;
    }
    hasher.update(&input.fence.to_be_bytes());
    for field in [input.machine, input.path, input.branch, input.base] {
        length_prefixed(&mut hasher, field)?;
    }
    kiln_types::ContentId::from_blake3_hex(hasher.finalize().to_hex().to_string())
        .map_err(|error| error.message)
}

fn length_prefixed(hasher: &mut blake3::Hasher, field: &str) -> Result<(), String> {
    let len = u64::try_from(field.len())
        .map_err(|_| "workspace identity field length exceeds u64".to_owned())?;
    hasher.update(&len.to_be_bytes());
    hasher.update(field.as_bytes());
    Ok(())
}

fn expected_output() -> Result<kiln_types::ContentId, String> {
    kiln_types::ContentId::from_blake3_hex(
        blake3::hash(super::constants::EXPECTED_OUTPUT_SCHEMA.as_bytes())
            .to_hex()
            .to_string(),
    )
    .map_err(|error| error.message)
}

// r[impl kiln.fleet.transport]
/// The interactive dispatch plan for one claimed attempt on `machine`.
///
/// # Errors
/// Returns a diagnostic when the work has no git base or identities fail.
pub fn interactive_plan(
    work: &kiln_impl_core::ImplementationWork,
    attempt: &kiln_impl_core::ImplementationAttempt,
    machine: &kiln_adapter_herdr::HerdrMachine,
) -> Result<kiln_impl_core::ImplementationDispatchPlan, String> {
    let work_identity = work.identity().map_err(|error| error.message)?;
    let base = git_base(work).ok_or("work has no exact git base commit")?;
    let branch = kiln_fleet_core::branch_name(&work_identity, &attempt.identity);
    let path = worktree_path(machine, &attempt.identity)?;
    let mut paths = Vec::with_capacity(work.permitted_paths.len());
    for permitted in &work.permitted_paths {
        if !paths.contains(permitted) {
            paths.push(permitted.clone());
        }
    }
    let workspace_id = workspace_identity(&WorkspaceIdentityInput {
        attempt: &attempt.identity,
        fence: attempt.fence,
        machine: &machine.label,
        path: &path,
        branch: &branch,
        base: &base,
    })?;
    Ok(kiln_impl_core::ImplementationDispatchPlan {
        schema: kiln_impl_core::DISPATCH_PLAN_SCHEMA.to_owned(),
        work_identity,
        work_revision: work.revision,
        attempt_identity: attempt.identity.clone(),
        fence: attempt.fence,
        repository: work.repository.clone(),
        base: work.base.clone(),
        workspace: kiln_impl_core::DispatchWorkspace {
            identity: workspace_id,
            isolation: kiln_impl_core::WorkspaceIsolation::InteractiveWorktree,
            network: true,
            credentials: true,
            projection: None,
        },
        provider_profile: kiln_types::ProviderProfileId::new(
            kiln_impl_core::INTERACTIVE_PROVIDER_PROFILE,
        )
        .map_err(|error| error.message)?,
        permitted_paths: paths,
        permitted_effects: work.permitted_effects.clone(),
        controls: kiln_impl_core::DispatchControls {
            cancel: true,
            pause: false,
            resume: false,
        },
        deadline_minutes: work
            .budget
            .minutes_per_attempt
            .min(super::constants::MAX_INTERACTIVE_DEADLINE_MINUTES),
        token_budget: super::constants::INTERACTIVE_TOKEN_BUDGET,
        invocation_budget: super::constants::INTERACTIVE_INVOCATION_BUDGET,
        expected_output: expected_output()?,
        execution: None,
    })
}

/// The inventory machine whose workspace identity the plan carries.
#[must_use]
pub fn planned_machine<'a>(
    inventory: &'a kiln_adapter_herdr::HerdrInventory,
    plan: &kiln_impl_core::ImplementationDispatchPlan,
    attempt: &kiln_impl_core::ImplementationAttempt,
    work: &kiln_impl_core::ImplementationWork,
) -> Option<&'a kiln_adapter_herdr::HerdrMachine> {
    let work_identity = work.identity().ok()?;
    let base = git_base(work)?;
    let branch = kiln_fleet_core::branch_name(&work_identity, &attempt.identity);
    inventory.machines.iter().find(|machine| {
        worktree_path(machine, &attempt.identity)
            .and_then(|path| {
                workspace_identity(&WorkspaceIdentityInput {
                    attempt: &attempt.identity,
                    fence: attempt.fence,
                    machine: &machine.label,
                    path: &path,
                    branch: &branch,
                    base: &base,
                })
            })
            .is_ok_and(|identity| identity == plan.workspace.identity)
    })
}
