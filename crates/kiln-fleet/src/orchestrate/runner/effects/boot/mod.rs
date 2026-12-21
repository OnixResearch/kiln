//! Advancing a `Placing` session to a started, prompted Herdr agent.

mod handover;

pub(super) struct PlacingSpec {
    pub(super) session: kiln_fleet_core::FleetSession,
    pub(super) attempt: kiln_impl_core::ImplementationAttempt,
    pub(super) work: kiln_impl_core::ImplementationWork,
    pub(super) explicit: Option<bool>,
    pub(super) base: String,
    pub(super) machine: kiln_adapter_herdr::HerdrMachine,
    pub(super) kind: kiln_adapter_herdr::AgentKind,
    pub(super) name: String,
    pub(super) branch: String,
    pub(super) path: String,
    pub(super) boot_env: super::super::helpers::blueprint::WorkerBootEnvironment,
}

const MANTLE_RUSTC_WRAPPER_BIN: &str = "mantle-rustc-wrapper";
const DEFAULT_MANTLE_STATE_DIR: &str = "/var/lib/mantle";
const DEFAULT_MANTLE_CAS_PEERS_FILE: &str = "/etc/kiln/mantle-cas-peers.json";
const ENV_KILN_MANTLE_RUSTC_WRAPPER: &str = "KILN_MANTLE_RUSTC_WRAPPER";
const ENV_KILN_MANTLE_CAS_PEERS_FILE: &str = "KILN_MANTLE_CAS_PEERS_FILE";

/// Portable filesystem entry classification via `std::fs::metadata`.
///
/// Follows symlinks via `std::fs::metadata` so broken symlinks classify as [`Self::Missing`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ProbedPathKind {
    Missing,
    RegularFile,
    Directory,
    /// Exists and is neither a regular file nor a directory (e.g., Unix domain socket).
    SpecialNonFileNonDir,
}

#[must_use]
pub(crate) fn probe_path_kind(path: &std::path::Path) -> ProbedPathKind {
    match std::fs::metadata(path) {
        Ok(meta) => {
            if meta.is_file() {
                ProbedPathKind::RegularFile
            } else if meta.is_dir() {
                ProbedPathKind::Directory
            } else {
                ProbedPathKind::SpecialNonFileNonDir
            }
        }
        Err(_) => ProbedPathKind::Missing,
    }
}

/// Probe host Mantle facts using injected environment and path-kind callbacks so
/// attempt environment planning is 100% deterministic in tests and production.
#[must_use]
pub(crate) fn probe_host_mantle_facts_from(
    inventory: &kiln_adapter_herdr::HerdrInventory,
    lookup_env: impl Fn(&str) -> Option<String>,
    probe_kind: impl Fn(&std::path::Path) -> ProbedPathKind,
) -> kiln_fleet_core::mantle_exec::MantleHostFacts {
    let inv_entries = inventory.environment.entries();
    let resolve_env = |key: &str| -> Option<String> {
        inv_entries
            .iter()
            .find_map(|&(k, v)| (k == key && !v.is_empty()).then(|| v.to_owned()))
            .or_else(|| lookup_env(key).filter(|v| !v.is_empty()))
    };

    let explicit_socket =
        resolve_env(kiln_fleet_core::mantle_exec::ENV_KILN_MANTLE_RUST_CACHE_SOCKET);
    let socket_probe_path = explicit_socket
        .as_deref()
        .unwrap_or(kiln_fleet_core::mantle_exec::DEFAULT_MANTLE_RUST_CACHE_SOCKET);
    let rust_cache_socket_present =
        probe_kind(std::path::Path::new(socket_probe_path)) == ProbedPathKind::SpecialNonFileNonDir;

    let rustc_wrapper_path = resolve_env(ENV_KILN_MANTLE_RUSTC_WRAPPER)
        .filter(|raw| {
            let p = std::path::Path::new(raw);
            p.is_absolute() && probe_kind(p) == ProbedPathKind::RegularFile
        })
        .or_else(|| {
            let path_var = resolve_env("PATH")?;
            for dir in std::env::split_paths(&path_var) {
                if !dir.is_absolute() {
                    continue;
                }
                let candidate = dir.join(MANTLE_RUSTC_WRAPPER_BIN);
                if probe_kind(&candidate) == ProbedPathKind::RegularFile
                    && let Some(text) = candidate.to_str()
                {
                    return Some(text.to_owned());
                }
            }
            None
        });

    let state_dir = resolve_env(kiln_fleet_core::mantle_exec::ENV_ONIX_MANTLE_STATE_DIR)
        .or_else(|| resolve_env(kiln_fleet_core::mantle_exec::ENV_KILN_MANTLE_STATE))
        .or_else(|| {
            (probe_kind(std::path::Path::new(DEFAULT_MANTLE_STATE_DIR))
                == ProbedPathKind::Directory)
                .then(|| DEFAULT_MANTLE_STATE_DIR.to_owned())
        });

    let cas_peers_path = resolve_env(kiln_fleet_core::mantle_exec::ENV_MANTLE_CAS_PEERS)
        .or_else(|| resolve_env(ENV_KILN_MANTLE_CAS_PEERS_FILE))
        .or_else(|| {
            (probe_kind(std::path::Path::new(DEFAULT_MANTLE_CAS_PEERS_FILE))
                == ProbedPathKind::RegularFile)
                .then(|| DEFAULT_MANTLE_CAS_PEERS_FILE.to_owned())
        });

    let store_prefix = resolve_env(kiln_fleet_core::mantle_exec::ENV_KILN_MANTLE_STORE_PREFIX);

    kiln_fleet_core::mantle_exec::MantleHostFacts {
        rust_cache_socket_present,
        rust_cache_socket_path: explicit_socket,
        rustc_wrapper_path,
        state_dir,
        cas_peers_path,
        store_prefix,
    }
}

/// Probe host Mantle facts using the process `HostContext` and local filesystem.
#[must_use]
pub(crate) fn probe_host_mantle_facts(
    inventory: &kiln_adapter_herdr::HerdrInventory,
) -> kiln_fleet_core::mantle_exec::MantleHostFacts {
    probe_host_mantle_facts_from(inventory, crate::runtime::env_var, probe_path_kind)
}

/// Probe Mantle facts safely for a target `machine` using injected env/path callbacks.
///
/// For remote or different-architecture worker hosts (`machine.herdr_machine.is_some()`),
/// NEVER probes the coordinator's local filesystem or injects the coordinator's local
/// `/nix/store/...` `RUSTC_WRAPPER` binary path into the remote host (preventing wrong-arch
/// ELF failures such as injecting an `x86_64` `/nix/store` wrapper into an `aarch64` host).
#[must_use]
pub(crate) fn probe_host_mantle_facts_for_machine_from(
    inventory: &kiln_adapter_herdr::HerdrInventory,
    machine: Option<&kiln_adapter_herdr::HerdrMachine>,
    lookup_env: impl Fn(&str) -> Option<String>,
    probe_kind: impl Fn(&std::path::Path) -> ProbedPathKind,
) -> kiln_fleet_core::mantle_exec::MantleHostFacts {
    if machine.is_some_and(|m| m.herdr_machine.is_some()) {
        return kiln_fleet_core::mantle_exec::MantleHostFacts::default();
    }
    probe_host_mantle_facts_from(inventory, lookup_env, probe_kind)
}

/// Construct a worker boot environment for `worktree_path`, auto-wiring `RUSTC_WRAPPER` and
/// unified `ONIX_MANTLE_STATE_DIR` / `KILN_MANTLE_STATE` via
/// [`kiln_fleet_core::mantle_exec::plan_attempt_mantle_env`] whenever `mantle-rust-cache` is live
/// on the target host.
///
/// Remote/cross-arch machines fail open on Mantle auto-probing so the coordinator's local
/// `/nix/store` binary paths are never injected across hosts.
pub(crate) fn build_attempt_boot_environment_for_machine(
    worktree_path: &str,
    inventory: &kiln_adapter_herdr::HerdrInventory,
    machine: Option<&kiln_adapter_herdr::HerdrMachine>,
) -> Result<super::super::helpers::blueprint::WorkerBootEnvironment, String> {
    let facts = probe_host_mantle_facts_for_machine_from(
        inventory,
        machine,
        crate::runtime::env_var,
        probe_path_kind,
    );
    match kiln_fleet_core::mantle_exec::plan_attempt_mantle_env(&facts) {
        Ok(planned) => {
            let boot =
                super::super::helpers::blueprint::worker_boot_environment(worktree_path, None)?;
            Ok(boot.with_mantle_env(planned))
        }
        Err(error) => {
            crate::log::warn(
                "dispatch.mantle_env_invalid",
                serde_json::json!({ "error": error.to_string() }),
            );
            super::super::helpers::blueprint::worker_boot_environment(worktree_path, None)
        }
    }
}

/// Merge planned host Mantle env vars into a verification/capture child environment list.
pub(crate) fn merge_host_mantle_env(
    inventory: &kiln_adapter_herdr::HerdrInventory,
    env: &mut Vec<(std::ffi::OsString, std::ffi::OsString)>,
) {
    let facts = probe_host_mantle_facts(inventory);
    match kiln_fleet_core::mantle_exec::plan_attempt_mantle_env(&facts) {
        Ok(planned) => {
            for (key, value) in planned.env {
                env.retain(|(existing, _)| existing.as_os_str() != std::ffi::OsStr::new(&key));
                env.push((
                    std::ffi::OsString::from(key),
                    std::ffi::OsString::from(value),
                ));
            }
        }
        Err(error) => {
            crate::log::warn(
                "capture.mantle_env_invalid",
                serde_json::json!({ "error": error.to_string() }),
            );
        }
    }
}

/// Build the merged environment entries for a booted worker agent from the
/// inventory's explicit base environment and the worktree's Cargo + Mantle isolation spec.
#[must_use]
pub(crate) fn agent_boot_env_entries(
    inventory: &kiln_adapter_herdr::HerdrInventory,
    boot_env: &super::super::helpers::blueprint::WorkerBootEnvironment,
) -> Vec<(String, String)> {
    let base = inventory.environment.entries();
    boot_env.merge_env_entries(&base)
}

impl super::super::cycle::Dispatcher {
    /// Bring a `Placing` session to a started, prompted agent. Every step is
    /// reconciled first, so a retry after an unknown outcome never creates a
    /// second worktree or agent.
    pub(crate) fn advance_placing(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        session_id: &kiln_types::ContentId,
        now_ms: u64,
    ) {
        if let Err(error) = self.try_advance_placing(herdr, session_id, now_ms) {
            crate::log::warn(
                "dispatch.placing_pending",
                serde_json::json!({ "session": session_id, "error": error }),
            );
        }
    }

    fn try_advance_placing(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        session_id: &kiln_types::ContentId,
        now_ms: u64,
    ) -> Result<(), String> {
        let Some(spec) = self.load_placing_spec(herdr, session_id, now_ms)? else {
            return Ok(());
        };
        // Admit the exact Dispatch request again before any credentialed launch.
        let auth_op = crate::gateway::core::mux::dispatch_op::InternalDispatchOp::AuthorizeLaunch {
            session_id: spec.session.identity.clone(),
        };
        match self
            .service
            .replicate_dispatch_op::<bool>(&auth_op, now_ms)?
        {
            Some(_) => {}
            None => {
                self.store
                    .fleet_authorize_launch(&spec.session.identity, now_ms)?;
            }
        }
        let agents = herdr
            .list_agents(&spec.machine.label)
            .map_err(|failure| failure.to_string())?;
        if let Some(agent) = agents.iter().find(|agent| {
            agent.name.as_deref() == Some(spec.name.as_str())
                && (spec.explicit.is_some() || agent.kind.is_some())
        }) {
            return self.adopt_existing_agent(herdr, &spec, agent, now_ms);
        }
        self.check_explicit_launch_preconditions(&spec, &agents)?;
        let worktrees = herdr
            .list_worktrees(&spec.machine.label, &spec.work.repository)
            .map_err(|failure| failure.to_string())?;
        if worktrees.iter().any(|worktree| worktree.path == spec.path) {
            self.record_observation(
                &spec.session.identity,
                kiln_fleet_core::Observation::StartFailed {
                    reason: "an unconfirmed worktree exists without a recorded pane".to_owned(),
                },
                now_ms,
            );
            return Ok(());
        }
        if spec.explicit.is_some() {
            let begin_op =
                crate::gateway::core::mux::dispatch_op::InternalDispatchOp::BeginExplicitLaunch {
                    session: Box::new(spec.session.clone()),
                };
            let began = match self
                .service
                .replicate_dispatch_op::<bool>(&begin_op, now_ms)?
            {
                Some(began) => began,
                None => self
                    .store
                    .fleet_begin_explicit_launch(&spec.session, now_ms)?,
            };
            if !began {
                return Err(
                    "explicit launch outcome requires exact provider observation before any retry"
                        .into(),
                );
            }
        }
        self.create_and_start_agent(herdr, &spec, now_ms)
    }

    fn load_placing_spec(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        session_id: &kiln_types::ContentId,
        now_ms: u64,
    ) -> Result<Option<PlacingSpec>, String> {
        let state = self.store.fleet_state()?;
        let session = state
            .sessions
            .sessions
            .get(session_id)
            .ok_or("session is not recorded")?
            .clone();
        if session.state != kiln_fleet_core::SessionState::Placing {
            return Ok(None);
        }
        let attempt = self
            .store
            .attempt(&session.attempt)?
            .ok_or("attempt is not retained")?;
        let work = self
            .store
            .active_work(&attempt.identity, attempt.fence, now_ms)?;
        let explicit =
            self.store
                .fleet_check_explicit_launch(&attempt.identity, attempt.fence, now_ms)?;
        let base = super::super::helpers::blueprint::git_base(&work)
            .ok_or("work has no exact git base commit")?;
        let machine = herdr
            .inventory()
            .machine(&session.machine)
            .cloned()
            .ok_or("session machine left the inventory")?;
        if explicit.is_some() {
            self.verify_explicit_reservation(herdr.inventory(), &machine, &attempt, &work)?;
        }
        let kind = kiln_adapter_herdr::AgentKind::parse(&session.kind)
            .ok_or("session kind is not admitted")?;
        let name = kiln_adapter_herdr::agent_name(&attempt.identity)?;
        let branch = kiln_fleet_core::branch_name(
            &work.identity().map_err(|error| error.message)?,
            &attempt.identity,
        );
        let path = super::super::helpers::blueprint::worktree_path(&machine, &attempt.identity)?;
        let boot_env =
            build_attempt_boot_environment_for_machine(&path, herdr.inventory(), Some(&machine))?;
        Ok(Some(PlacingSpec {
            session,
            attempt,
            work,
            explicit,
            base,
            machine,
            kind,
            name,
            branch,
            path,
            boot_env,
        }))
    }

    fn verify_explicit_reservation(
        &mut self,
        inventory: &kiln_adapter_herdr::HerdrInventory,
        machine: &kiln_adapter_herdr::HerdrMachine,
        attempt: &kiln_impl_core::ImplementationAttempt,
        work: &kiln_impl_core::ImplementationWork,
    ) -> Result<(), String> {
        let plan = self
            .store
            .dispatch_plan(&attempt.identity)?
            .ok_or("native reservation is missing")?;
        if machine.checkout(&work.repository).is_none()
            || !super::super::helpers::blueprint::planned_machine(inventory, &plan, attempt, work)
                .is_some_and(|planned| planned.label == machine.label)
        {
            return Err(
                "explicit destination checkout or workspace no longer matches its reservation"
                    .into(),
            );
        }
        Ok(())
    }

    fn adopt_existing_agent(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        spec: &PlacingSpec,
        agent: &kiln_adapter_herdr::HerdrAgent,
        now_ms: u64,
    ) -> Result<(), String> {
        if let Some(is_issued) = spec.explicit {
            if !is_issued || agent.admitted_kind() != Some(spec.kind) {
                return Err("listed agent has no matching explicit launch intent or kind".into());
            }
            let worktrees = herdr
                .list_worktrees(&spec.machine.label, &spec.work.repository)
                .map_err(|failure| failure.to_string())?;
            let is_hc =
                herdr.inventory().effective_backend() == kiln_adapter_herdr::HerdrBackend::Hc;
            if !worktrees.iter().any(|tree| {
                tree.path == spec.path
                    && tree.branch.as_deref() == Some(spec.branch.as_str())
                    && (is_hc
                        || tree.open_workspace_id.as_deref() == Some(agent.workspace_id.as_str()))
            }) {
                return Err(
                    "listed agent has no matching explicit worktree and workspace observation"
                        .into(),
                );
            }
        }
        let workspace = kiln_fleet_core::SessionWorkspace::new(
            &agent.workspace_id,
            &agent.pane_id,
            &spec.path,
            &spec.branch,
            &spec.base,
        )
        .map_err(|error| error.message)?;
        self.started(herdr, &spec.session, spec.name.clone(), workspace, now_ms)
    }

    fn check_explicit_launch_preconditions(
        &self,
        spec: &PlacingSpec,
        agents: &[kiln_adapter_herdr::HerdrAgent],
    ) -> Result<(), String> {
        let Some(is_issued) = spec.explicit else {
            return Ok(());
        };
        let controls = self.service.controls_snapshot();
        if controls.dispatch_pause.paused || controls.is_draining(&spec.machine.label) {
            return Err("explicit destination is draining or dispatch is paused".into());
        }
        let counts = kiln_adapter_herdr::count_occupancy(agents);
        if counts.get(&spec.kind).copied().unwrap_or(0) >= spec.machine.slots(spec.kind) {
            return Err(
                "explicit destination no longer has capacity for the selected agent kind".into(),
            );
        }
        if is_issued {
            return Err(
                "explicit launch outcome requires exact provider observation before any retry"
                    .into(),
            );
        }
        Ok(())
    }
}
