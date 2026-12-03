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

/// Deterministic, bounded Cargo target directory isolated to one worker worktree
/// (`<worktree_path>/.kiln-target`).
///
/// # Errors
/// Returns a diagnostic when `worktree_path` is empty, relative, root-only,
/// contains parent traversal or control characters, or exceeds path bounds.
pub fn worktree_cargo_target_dir(worktree_path: &str) -> Result<String, String> {
    if worktree_path.is_empty() || worktree_path.trim().is_empty() {
        return Err("worktree path is empty".to_owned());
    }
    if !worktree_path.starts_with('/') {
        return Err("worktree path must be absolute".to_owned());
    }
    if worktree_path.chars().any(char::is_control) {
        return Err("worktree path must not contain control characters".to_owned());
    }
    if worktree_path.split('/').any(|segment| segment == "..") {
        return Err("worktree path must not contain parent traversal segments".to_owned());
    }
    let trimmed = worktree_path.trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("worktree path must not be filesystem root".to_owned());
    }
    let target_dir = format!(
        "{trimmed}/{}",
        super::constants::WORKTREE_CARGO_TARGET_SUBDIR
    );
    if target_dir.len() > super::constants::MAX_WORKTREE_CARGO_TARGET_DIR_BYTES {
        return Err("worktree cargo target directory exceeds maximum path length".to_owned());
    }
    Ok(target_dir)
}

/// Validated Cargo build-isolation environment for a Kiln-managed worker worktree.
///
/// Pins `CARGO_TARGET_DIR` to `<worktree_path>/.kiln-target` and sets
/// `CARGO_INCREMENTAL=0` so concurrent workers never contend on a global
/// target lock or race on shared incremental artifacts, while preserving
/// `RUSTC_WRAPPER` (`kache`/`sccache`) for fast shared compilation caching.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkerBootEnvironment {
    cargo_target_dir: String,
    cargo_incremental: String,
    rustc_wrapper: Option<String>,
}

impl WorkerBootEnvironment {
    /// Construct a validated boot environment for `worktree_path`.
    ///
    /// # Errors
    /// Returns a diagnostic when `worktree_path` or `rustc_wrapper` fails
    /// validation.
    pub fn for_worktree(worktree_path: &str, rustc_wrapper: Option<&str>) -> Result<Self, String> {
        let cargo_target_dir = worktree_cargo_target_dir(worktree_path)?;
        let validated_wrapper = match rustc_wrapper {
            Some(wrapper) => {
                if wrapper.is_empty() || wrapper.trim().is_empty() {
                    return Err("RUSTC_WRAPPER must not be empty".to_owned());
                }
                if wrapper.chars().any(char::is_control) {
                    return Err("RUSTC_WRAPPER must not contain control characters".to_owned());
                }
                if wrapper.len() > super::constants::MAX_WORKTREE_CARGO_TARGET_DIR_BYTES {
                    return Err("RUSTC_WRAPPER exceeds maximum path length".to_owned());
                }
                Some(wrapper.to_owned())
            }
            None => None,
        };
        Ok(Self {
            cargo_target_dir,
            cargo_incremental: super::constants::CARGO_INCREMENTAL_DISABLED.to_owned(),
            rustc_wrapper: validated_wrapper,
        })
    }

    /// Isolated `CARGO_TARGET_DIR` bound to this worktree.
    #[must_use]
    pub fn cargo_target_dir(&self) -> &str {
        &self.cargo_target_dir
    }

    /// Forced `CARGO_INCREMENTAL` value (`"0"`).
    #[must_use]
    pub fn cargo_incremental(&self) -> &str {
        &self.cargo_incremental
    }

    /// Optional explicit `RUSTC_WRAPPER` preserved for shared compilation caching.
    #[must_use]
    pub fn rustc_wrapper(&self) -> Option<&str> {
        self.rustc_wrapper.as_deref()
    }

    /// Deterministic environment variable entries enforced for this worker.
    #[must_use]
    pub fn env_entries(&self) -> Vec<(&'static str, &str)> {
        let mut entries = Vec::with_capacity(3);
        entries.push((
            super::constants::CARGO_TARGET_DIR_ENV,
            self.cargo_target_dir.as_str(),
        ));
        entries.push((
            super::constants::CARGO_INCREMENTAL_ENV,
            self.cargo_incremental.as_str(),
        ));
        if let Some(wrapper) = self.rustc_wrapper.as_deref() {
            entries.push((super::constants::RUSTC_WRAPPER_ENV, wrapper));
        }
        entries
    }

    /// Inject isolated Cargo variables into `env`, overwriting any inherited
    /// `CARGO_TARGET_DIR` / `CARGO_INCREMENTAL` while preserving an existing
    /// `RUSTC_WRAPPER` unless this spec explicitly overrides it.
    pub fn apply_to_env(&self, env: &mut std::collections::BTreeMap<String, String>) {
        env.insert(
            super::constants::CARGO_TARGET_DIR_ENV.to_owned(),
            self.cargo_target_dir.clone(),
        );
        env.insert(
            super::constants::CARGO_INCREMENTAL_ENV.to_owned(),
            self.cargo_incremental.clone(),
        );
        if let Some(wrapper) = self.rustc_wrapper.as_ref() {
            env.insert(
                super::constants::RUSTC_WRAPPER_ENV.to_owned(),
                wrapper.clone(),
            );
        }
    }

    /// Merge this isolated Cargo spec onto a base environment entry list,
    /// replacing any inherited `CARGO_TARGET_DIR` or `CARGO_INCREMENTAL` while
    /// preserving `RUSTC_WRAPPER` and all other entries in deterministic order.
    #[must_use]
    pub fn merge_env_entries(&self, base: &[(&str, &str)]) -> Vec<(String, String)> {
        let mut merged = Vec::with_capacity(base.len().saturating_add(3));
        for &(key, value) in base {
            if key == super::constants::CARGO_TARGET_DIR_ENV
                || key == super::constants::CARGO_INCREMENTAL_ENV
                || (self.rustc_wrapper.is_some() && key == super::constants::RUSTC_WRAPPER_ENV)
            {
                continue;
            }
            merged.push((key.to_owned(), value.to_owned()));
        }
        for (key, value) in self.env_entries() {
            merged.push((key.to_owned(), value.to_owned()));
        }
        merged
    }

    /// Render the isolated Cargo environment guidance for a worker's boot prompt.
    #[must_use]
    pub fn render_prompt_section(&self) -> String {
        let mut section = format!(
            "\nBuild isolation environment (use for all Cargo commands in this worktree):\n- {}={}\n- {}={}\n",
            super::constants::CARGO_TARGET_DIR_ENV,
            self.cargo_target_dir,
            super::constants::CARGO_INCREMENTAL_ENV,
            self.cargo_incremental,
        );
        if let Some(wrapper) = self.rustc_wrapper.as_deref() {
            section.push_str(&format!(
                "- {}={wrapper}\n",
                super::constants::RUSTC_WRAPPER_ENV
            ));
        } else {
            section.push_str(&format!(
                "- Preserve {} if configured for shared compilation caching.\n",
                super::constants::RUSTC_WRAPPER_ENV
            ));
        }
        section
    }
}

/// Build the validated [`WorkerBootEnvironment`] for `worktree_path`.
///
/// # Errors
/// Returns a diagnostic when `worktree_path` or `rustc_wrapper` fails validation.
pub fn worker_boot_environment(
    worktree_path: &str,
    rustc_wrapper: Option<&str>,
) -> Result<WorkerBootEnvironment, String> {
    WorkerBootEnvironment::for_worktree(worktree_path, rustc_wrapper)
}

/// Append the worktree's Cargo isolation section to an attempt prompt while
/// enforcing `kiln_fleet_core::MAX_PROMPT_BYTES`.
///
/// # Errors
/// Returns a diagnostic if the combined prompt exceeds `MAX_PROMPT_BYTES`.
pub fn append_boot_environment_prompt(
    base_prompt: &str,
    boot_env: &WorkerBootEnvironment,
) -> Result<String, String> {
    let section = boot_env.render_prompt_section();
    let total_len = base_prompt.len().saturating_add(section.len());
    if total_len > kiln_fleet_core::MAX_PROMPT_BYTES {
        return Err("attempt prompt with boot environment exceeds maximum prompt bytes".to_owned());
    }
    let mut combined = String::with_capacity(total_len);
    combined.push_str(base_prompt);
    combined.push_str(&section);
    Ok(combined)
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
