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
/// target lock or race on shared incremental artifacts, while preserving or
/// auto-wiring `RUSTC_WRAPPER` and Mantle state env vars (`KILN_MANTLE_RUST_CACHE_SOCKET`,
/// `KILN_MANTLE_STATE`, `ONIX_MANTLE_STATE_DIR`, `MANTLE_CAS_PEERS`,
/// `KILN_MANTLE_STORE_PREFIX`) via [`kiln_fleet_core::mantle_exec::plan_attempt_mantle_env`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkerBootEnvironment {
    cargo_target_dir: String,
    cargo_incremental: String,
    rustc_wrapper: Option<String>,
    mantle_env: Option<kiln_fleet_core::mantle_exec::MantleRustCacheEnv>,
}

fn static_mantle_env_key(key: &str) -> Option<&'static str> {
    match key {
        kiln_fleet_core::mantle_exec::ENV_KILN_MANTLE_RUST_CACHE_SOCKET => {
            Some(kiln_fleet_core::mantle_exec::ENV_KILN_MANTLE_RUST_CACHE_SOCKET)
        }
        kiln_fleet_core::mantle_exec::ENV_RUSTC_WRAPPER => {
            Some(kiln_fleet_core::mantle_exec::ENV_RUSTC_WRAPPER)
        }
        kiln_fleet_core::mantle_exec::ENV_KILN_MANTLE_STATE => {
            Some(kiln_fleet_core::mantle_exec::ENV_KILN_MANTLE_STATE)
        }
        kiln_fleet_core::mantle_exec::ENV_ONIX_MANTLE_STATE_DIR => {
            Some(kiln_fleet_core::mantle_exec::ENV_ONIX_MANTLE_STATE_DIR)
        }
        kiln_fleet_core::mantle_exec::ENV_MANTLE_CAS_PEERS => {
            Some(kiln_fleet_core::mantle_exec::ENV_MANTLE_CAS_PEERS)
        }
        kiln_fleet_core::mantle_exec::ENV_KILN_MANTLE_STORE_PREFIX => {
            Some(kiln_fleet_core::mantle_exec::ENV_KILN_MANTLE_STORE_PREFIX)
        }
        _ => None,
    }
}

fn validate_mantle_env_value(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= super::constants::MAX_WORKTREE_CARGO_TARGET_DIR_BYTES
        && !value
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
}

fn sanitize_mantle_env(
    mantle_env: kiln_fleet_core::mantle_exec::MantleRustCacheEnv,
) -> kiln_fleet_core::mantle_exec::MantleRustCacheEnv {
    let mut sanitized = std::collections::BTreeMap::new();
    for (key, value) in mantle_env.env {
        let Some(static_key) = static_mantle_env_key(key.as_str()) else {
            continue;
        };
        if !validate_mantle_env_value(&value) {
            continue;
        }
        if static_key == super::constants::RUSTC_WRAPPER_ENV
            && validate_rustc_wrapper(Some(&value)).is_err()
        {
            continue;
        }
        sanitized.insert(static_key.to_owned(), value);
    }
    let has_wrapper = sanitized.contains_key(kiln_fleet_core::mantle_exec::ENV_RUSTC_WRAPPER);
    let has_socket =
        sanitized.contains_key(kiln_fleet_core::mantle_exec::ENV_KILN_MANTLE_RUST_CACHE_SOCKET);
    let rust_cache_enabled = mantle_env.rust_cache_enabled && has_wrapper && has_socket;
    if !rust_cache_enabled {
        sanitized.remove(kiln_fleet_core::mantle_exec::ENV_RUSTC_WRAPPER);
        sanitized.remove(kiln_fleet_core::mantle_exec::ENV_KILN_MANTLE_RUST_CACHE_SOCKET);
    }
    let fail_open_reason = if rust_cache_enabled {
        None
    } else {
        mantle_env
            .fail_open_reason
            .or_else(|| Some("mantle env sanitized to fail-open direct rustc".to_owned()))
    };
    kiln_fleet_core::mantle_exec::MantleRustCacheEnv {
        env: sanitized,
        rust_cache_enabled,
        fail_open_reason,
    }
}

fn validate_rustc_wrapper(rustc_wrapper: Option<&str>) -> Result<Option<String>, String> {
    match rustc_wrapper {
        Some(wrapper) => {
            if wrapper.is_empty() || wrapper.trim().is_empty() {
                return Err("RUSTC_WRAPPER must not be empty".to_owned());
            }
            if wrapper
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace())
            {
                return Err(
                    "RUSTC_WRAPPER must not contain control characters or whitespace".to_owned(),
                );
            }
            if wrapper.len() > super::constants::MAX_WORKTREE_CARGO_TARGET_DIR_BYTES {
                return Err("RUSTC_WRAPPER exceeds maximum path length".to_owned());
            }
            Ok(Some(wrapper.to_owned()))
        }
        None => Ok(None),
    }
}

impl WorkerBootEnvironment {
    /// Construct a validated boot environment for `worktree_path`.
    ///
    /// # Errors
    /// Returns a diagnostic when `worktree_path` or `rustc_wrapper` fails
    /// validation.
    pub fn for_worktree(worktree_path: &str, rustc_wrapper: Option<&str>) -> Result<Self, String> {
        let cargo_target_dir = worktree_cargo_target_dir(worktree_path)?;
        let validated_wrapper = validate_rustc_wrapper(rustc_wrapper)?;
        Ok(Self {
            cargo_target_dir,
            cargo_incremental: super::constants::CARGO_INCREMENTAL_DISABLED.to_owned(),
            rustc_wrapper: validated_wrapper,
            mantle_env: None,
        })
    }

    /// Construct a validated boot environment for `worktree_path` with Mantle host facts
    /// planned through [`kiln_fleet_core::mantle_exec::plan_attempt_mantle_env`].
    ///
    /// Automatically wires `RUSTC_WRAPPER` + `KILN_MANTLE_RUST_CACHE_SOCKET` when
    /// `mantle-rust-cache` is live on the host (unless `rustc_wrapper` explicitly overrides it),
    /// and fails open (omitting `RUSTC_WRAPPER`) when the cache socket or wrapper is absent,
    /// while always propagating unified `ONIX_MANTLE_STATE_DIR` / `KILN_MANTLE_STATE`.
    ///
    /// # Errors
    /// Returns a diagnostic when `worktree_path`, `rustc_wrapper`, or any Mantle path fails
    /// validation.
    pub fn for_worktree_with_mantle(
        worktree_path: &str,
        rustc_wrapper: Option<&str>,
        mantle_facts: &kiln_fleet_core::mantle_exec::MantleHostFacts,
    ) -> Result<Self, String> {
        let planned = kiln_fleet_core::mantle_exec::plan_attempt_mantle_env(mantle_facts)
            .map_err(|err| err.to_string())?;
        let boot = Self::for_worktree(worktree_path, rustc_wrapper)?;
        Ok(boot.with_mantle_env(planned))
    }

    /// Attach a [`kiln_fleet_core::mantle_exec::MantleRustCacheEnv`] to this boot environment,
    /// filtering every entry through the Mantle env allowlist and strict value validation, and
    /// adopting its validated `RUSTC_WRAPPER` if none was explicitly set.
    #[must_use]
    pub fn with_mantle_env(
        mut self,
        mantle_env: kiln_fleet_core::mantle_exec::MantleRustCacheEnv,
    ) -> Self {
        let sanitized = sanitize_mantle_env(mantle_env);
        if self.rustc_wrapper.is_none()
            && let Some(wrapper) = sanitized.rustc_wrapper()
            && let Ok(Some(validated)) = validate_rustc_wrapper(Some(wrapper))
        {
            self.rustc_wrapper = Some(validated);
        }
        self.mantle_env = Some(sanitized);
        self
    }

    /// Construct a validated boot environment for a BranchFS + Pijul FUSE
    /// mountpoint with an explicit off-FUSE `CARGO_TARGET_DIR`
    /// (`<cache_root>/<branch_id>/cargo-target`).
    ///
    /// Rejects any `cargo_target_dir` that violates worktree path hygiene or
    /// lives inside (or overlaps) the FUSE `mountpoint`.
    ///
    /// # Errors
    /// Returns a diagnostic when `mountpoint`, `cargo_target_dir`, or
    /// `rustc_wrapper` fails validation, or when `cargo_target_dir` overlaps
    /// `mountpoint`.
    pub fn for_branchfs(
        mountpoint: &str,
        cargo_target_dir: &str,
        rustc_wrapper: Option<&str>,
    ) -> Result<Self, String> {
        kiln_adapter_herdr::validate_worktree_path(mountpoint, None)
            .map_err(|err| err.to_string())?;
        kiln_adapter_herdr::validate_worktree_path(cargo_target_dir, Some(mountpoint))
            .map_err(|err| err.to_string())?;
        let validated_wrapper = validate_rustc_wrapper(rustc_wrapper)?;
        Ok(Self {
            cargo_target_dir: cargo_target_dir.to_owned(),
            cargo_incremental: super::constants::CARGO_INCREMENTAL_DISABLED.to_owned(),
            rustc_wrapper: validated_wrapper,
            mantle_env: None,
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

    /// Optional planned Mantle environment attached to this worker attempt.
    #[must_use]
    pub fn mantle_env(&self) -> Option<&kiln_fleet_core::mantle_exec::MantleRustCacheEnv> {
        self.mantle_env.as_ref()
    }

    fn validated_mantle_entries(&self) -> Vec<(&'static str, &str)> {
        let Some(mantle) = self.mantle_env.as_ref() else {
            return Vec::new();
        };
        let mut entries = Vec::with_capacity(mantle.env.len());
        for (key, value) in &mantle.env {
            let Some(static_key) = static_mantle_env_key(key.as_str()) else {
                continue;
            };
            if static_key == super::constants::RUSTC_WRAPPER_ENV {
                continue;
            }
            if !validate_mantle_env_value(value) {
                continue;
            }
            entries.push((static_key, value.as_str()));
        }
        entries
    }

    /// Deterministic environment variable entries enforced for this worker.
    #[must_use]
    pub fn env_entries(&self) -> Vec<(&'static str, &str)> {
        let mantle_entries = self.validated_mantle_entries();
        let mut entries = Vec::with_capacity(3usize.saturating_add(mantle_entries.len()));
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
        entries.extend(mantle_entries);
        entries
    }

    /// Inject isolated Cargo and allowlisted, validated Mantle variables into `env`, overwriting
    /// any inherited `CARGO_TARGET_DIR` / `CARGO_INCREMENTAL` / allowlisted Mantle vars while
    /// preserving an existing `RUSTC_WRAPPER` unless this spec explicitly overrides it.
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
        for (key, value) in self.validated_mantle_entries() {
            env.insert(key.to_owned(), value.to_owned());
        }
    }

    /// Merge this isolated Cargo & Mantle spec onto a base environment entry list,
    /// replacing any inherited `CARGO_TARGET_DIR`, `CARGO_INCREMENTAL`, or allowlisted validated
    /// Mantle variables while preserving `RUSTC_WRAPPER` (unless overridden) and all other entries
    /// in deterministic order.
    #[must_use]
    pub fn merge_env_entries(&self, base: &[(&str, &str)]) -> Vec<(String, String)> {
        let own_entries = self.env_entries();
        let validated_mantle = self.validated_mantle_entries();
        let mut merged = Vec::with_capacity(base.len().saturating_add(own_entries.len()));
        for &(key, value) in base {
            if key == super::constants::CARGO_TARGET_DIR_ENV
                || key == super::constants::CARGO_INCREMENTAL_ENV
                || (self.rustc_wrapper.is_some() && key == super::constants::RUSTC_WRAPPER_ENV)
                || validated_mantle.iter().any(|&(k, _)| k == key)
            {
                continue;
            }
            merged.push((key.to_owned(), value.to_owned()));
        }
        for (key, value) in own_entries {
            merged.push((key.to_owned(), value.to_owned()));
        }
        merged
    }

    /// Render the isolated Cargo & Mantle environment guidance for a worker's boot prompt.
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
        for (key, value) in self.validated_mantle_entries() {
            section.push_str(&format!("- {key}={value}\n"));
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

/// Build the validated [`WorkerBootEnvironment`] for `worktree_path` with Mantle host facts
/// planned through [`kiln_fleet_core::mantle_exec::plan_attempt_mantle_env`].
///
/// # Errors
/// Returns a diagnostic when `worktree_path`, `rustc_wrapper`, or any Mantle path fails
/// validation.
pub fn worker_boot_environment_with_mantle(
    worktree_path: &str,
    rustc_wrapper: Option<&str>,
    mantle_facts: &kiln_fleet_core::mantle_exec::MantleHostFacts,
) -> Result<WorkerBootEnvironment, String> {
    WorkerBootEnvironment::for_worktree_with_mantle(worktree_path, rustc_wrapper, mantle_facts)
}

fn append_prompt_section(
    base_prompt: &str,
    section: &str,
    overflow_message: &str,
) -> Result<String, String> {
    let total_len = base_prompt.len().saturating_add(section.len());
    if total_len > kiln_fleet_core::MAX_PROMPT_BYTES {
        return Err(overflow_message.to_owned());
    }
    let mut combined = String::with_capacity(total_len);
    combined.push_str(base_prompt);
    combined.push_str(section);
    Ok(combined)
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
    append_prompt_section(
        base_prompt,
        &boot_env.render_prompt_section(),
        "attempt prompt with boot environment exceeds maximum prompt bytes",
    )
}

/// Inputs bound into [`branchfs_attempt_workspace_spec`].
#[derive(Clone, Debug)]
pub struct BranchFsAttemptWorkspaceInput<'a> {
    /// Unique Kiln attempt identity (derives `branch_id = kiln-<attempt12>`).
    pub attempt: &'a kiln_types::ContentId,
    /// Kiln claim fence number (must be >= 1).
    pub fence: u64,
    /// Repository identifier (`<org>/<repo>`).
    pub repository: &'a str,
    /// Immutable base tree path mounted read-only beneath the CoW overlay.
    pub base_checkout: &'a str,
    /// Host user home directory (`$HOME`) for deriving the canonical
    /// `$HOME/.local/state/kiln-branchfs/<org>/<repo>/...` layout.
    pub home: &'a str,
    /// Claim scopes held by this attempt; narrow scopes map to `--allow <scope>`,
    /// while a whole-repo scope (`.`) omits `--allow` and keeps `.git`/`.pijul`/`.kiln`
    /// unconditionally write-denied.
    pub claim_scopes: &'a [kiln_fleet_core::FleetScope],
    /// Optional CoW storage byte quota (`--quota-bytes`).
    pub quota_bytes: Option<u64>,
    /// Optional explicit `RUSTC_WRAPPER` preserved in the worker boot environment.
    pub rustc_wrapper: Option<&'a str>,
}

/// Validated BranchFS + Pijul speculative workspace plan for one claimed Kiln
/// attempt, pairing a claim-fenced `kiln-branchfs-fuse` mount specification
/// with an off-FUSE `CARGO_TARGET_DIR` (`<cache_root>/<branch_id>/cargo-target`)
/// and worker boot prompt instructions.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BranchFsAttemptWorkspaceSpec {
    pub branch_id: String,
    pub fence: u64,
    pub layout: kiln_adapter_herdr::BranchFsWorkspaceLayout,
    pub mount_spec: kiln_adapter_herdr::BranchFsMountSpec,
    pub mount_args: Vec<String>,
    pub boot_env: WorkerBootEnvironment,
}

impl BranchFsAttemptWorkspaceSpec {
    /// Claim-fenced FUSE-3 mountpoint for this attempt.
    #[must_use]
    pub fn mountpoint(&self) -> &str {
        &self.layout.mountpoint
    }

    /// Out-of-band Unix domain control socket for this attempt.
    #[must_use]
    pub fn control_socket(&self) -> &str {
        &self.layout.control_socket
    }

    /// Off-FUSE `CARGO_TARGET_DIR` (`<cache_root>/<branch_id>/cargo-target`).
    #[must_use]
    pub fn cargo_target_dir(&self) -> &str {
        self.boot_env.cargo_target_dir()
    }

    /// Render prompt instructions telling the agent its claim-fenced BranchFS
    /// mountpoint, allowed write scope, and off-FUSE `CARGO_TARGET_DIR`.
    #[must_use]
    pub fn render_prompt_section(&self) -> String {
        let scope_summary = if self.mount_spec.allow_prefixes.is_empty() {
            "whole repository (excluding write-denied .git, .pijul, .kiln)".to_owned()
        } else {
            self.mount_spec.allow_prefixes.join(", ")
        };
        let mut section = format!(
            "\nBranchFS + Pijul workspace (claim-fenced FUSE-3 mount):\n\
             - Branch ID: {} (claim fence {})\n\
             - Mountpoint (working directory): {}\n\
             - Allowed write prefixes: {}\n\
             - Protected metadata directories (.git, .pijul, .kiln) are write-denied inside the mount.\n\
             - Off-FUSE Cargo target directory (NEVER place CARGO_TARGET_DIR inside the FUSE mount):\n\
               - {}={}\n\
               - {}={}\n",
            self.branch_id,
            self.fence,
            self.layout.mountpoint,
            scope_summary,
            super::constants::CARGO_TARGET_DIR_ENV,
            self.boot_env.cargo_target_dir(),
            super::constants::CARGO_INCREMENTAL_ENV,
            self.boot_env.cargo_incremental(),
        );
        if let Some(wrapper) = self.boot_env.rustc_wrapper() {
            section.push_str(&format!(
                "  - {}={wrapper}\n",
                super::constants::RUSTC_WRAPPER_ENV
            ));
        } else {
            section.push_str(&format!(
                "  - Preserve {} if configured for shared compilation caching.\n",
                super::constants::RUSTC_WRAPPER_ENV
            ));
        }
        section
    }
}

/// Build a validated [`BranchFsAttemptWorkspaceSpec`] connecting Kiln attempt
/// identity, claim fence, narrow claim scopes (`--allow <scope>`), canonical
/// `$HOME/.local/state/kiln-branchfs/<org>/<repo>/...` layout, and off-FUSE
/// `CARGO_TARGET_DIR` (`<cache_root>/<branch_id>/cargo-target`) +
/// `CARGO_INCREMENTAL=0`.
///
/// Fails closed if `fence == 0`, `claim_scopes` is empty, any scope targets a
/// machine or a different repository, any scope targets a forbidden metadata
/// prefix (`.git`, `.pijul`, `.kiln`), or any path fails hygiene validation.
///
/// # Errors
/// Returns a bounded diagnostic explaining why the workspace spec was rejected.
pub fn branchfs_attempt_workspace_spec(
    input: &BranchFsAttemptWorkspaceInput<'_>,
) -> Result<BranchFsAttemptWorkspaceSpec, String> {
    if input.fence == 0 {
        return Err("branchfs attempt requires claim fence >= 1".to_owned());
    }
    if input.claim_scopes.is_empty() {
        return Err("branchfs attempt requires at least one claim scope".to_owned());
    }
    let branch_id = kiln_adapter_herdr::agent_name(input.attempt)?;
    let layout =
        kiln_adapter_herdr::canonical_branchfs_layout(input.home, input.repository, &branch_id)
            .map_err(|err| err.to_string())?;
    layout
        .validate(Some(input.base_checkout))
        .map_err(|err| err.to_string())?;

    let mut has_whole_repo = false;
    let mut allow_prefixes = Vec::with_capacity(input.claim_scopes.len());
    for scope in input.claim_scopes {
        match &scope.target {
            kiln_fleet_core::FleetTarget::Repository(repo) => {
                if !repo.eq_ignore_ascii_case(input.repository) {
                    return Err(format!(
                        "claim scope repository '{repo}' does not match attempt repository '{}'",
                        input.repository
                    ));
                }
            }
            kiln_fleet_core::FleetTarget::Machine(machine) => {
                return Err(format!(
                    "branchfs workspace cannot admit machine claim scope '{machine}'"
                ));
            }
        }
        match &scope.path {
            kiln_fleet_core::ScopePath::Whole => {
                has_whole_repo = true;
            }
            kiln_fleet_core::ScopePath::Path(raw_prefix) => {
                kiln_adapter_herdr::validate_branchfs_allow_prefix(raw_prefix)
                    .map_err(|err| err.to_string())?;
                if !allow_prefixes.contains(raw_prefix) {
                    allow_prefixes.push(raw_prefix.clone());
                }
            }
        }
    }
    if has_whole_repo {
        allow_prefixes.clear();
    }

    let mount_spec = kiln_adapter_herdr::BranchFsMountSpec {
        base: input.base_checkout.to_owned(),
        storage: layout.storage_dir.clone(),
        mountpoint: layout.mountpoint.clone(),
        socket: layout.control_socket.clone(),
        branch: branch_id.clone(),
        fence: input.fence,
        allow_prefixes,
        quota_bytes: input.quota_bytes,
        cache_root: Some(layout.cache_root.clone()),
    };
    let mount_args =
        kiln_adapter_herdr::branchfs_mount_args(&mount_spec).map_err(|err| err.to_string())?;
    let cargo_target_dir = layout
        .cargo_target_dir(&branch_id)
        .map_err(|err| err.to_string())?;
    let boot_env = WorkerBootEnvironment::for_branchfs(
        &layout.mountpoint,
        &cargo_target_dir,
        input.rustc_wrapper,
    )?;

    Ok(BranchFsAttemptWorkspaceSpec {
        branch_id,
        fence: input.fence,
        layout,
        mount_spec,
        mount_args,
        boot_env,
    })
}

/// Append a BranchFS + Pijul workspace guidance section to an attempt prompt
/// while enforcing `kiln_fleet_core::MAX_PROMPT_BYTES`.
///
/// # Errors
/// Returns a diagnostic if the combined prompt exceeds `MAX_PROMPT_BYTES`.
pub fn append_branchfs_workspace_prompt(
    base_prompt: &str,
    spec: &BranchFsAttemptWorkspaceSpec,
) -> Result<String, String> {
    append_prompt_section(
        base_prompt,
        &spec.render_prompt_section(),
        "attempt prompt with branchfs workspace instructions exceeds maximum prompt bytes",
    )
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
