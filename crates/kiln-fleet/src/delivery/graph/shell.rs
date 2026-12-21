//! Pure coding-agent command construction, stage/eligibility predicates,
//! git SHA validation, and read-only checkout `HEAD` resolution.

fn agent_cli_and_exec(
    kind: kiln_fleet_core::action_witnesses::CairnAgentKind,
) -> (&'static str, &'static str) {
    match kind {
        kiln_fleet_core::action_witnesses::CairnAgentKind::AgySwarm
        | kiln_fleet_core::action_witnesses::CairnAgentKind::Agy => (
            "agy",
            "agy --dangerously-skip-permissions --mode auto --print \"$4\"",
        ),
        kiln_fleet_core::action_witnesses::CairnAgentKind::Omp => {
            ("omp", "omp --print --no-pty --approval-mode=yolo \"$4\"")
        }
        kiln_fleet_core::action_witnesses::CairnAgentKind::Claude => (
            "claude",
            "claude --print --dangerously-skip-permissions -- \"$4\"",
        ),
        kiln_fleet_core::action_witnesses::CairnAgentKind::Codex => (
            "codex",
            "codex exec --sandbox workspace-write --skip-git-repo-check -- \"$4\"",
        ),
    }
}

fn render_agent_script(cli_bin: &str, agent_cmd: &str) -> String {
    format!(
        "H=\"${{HOME:-/tmp}}\"; \
ME=\"$(id -un 2>/dev/null || printf '%s' \"${{USER:-}}\")\"; \
PATH=\"$H/.local/bin:$H/.nix-profile/bin:$H/.gemini/antigravity-cli/bin:$H/.cargo/bin:/etc/profiles/per-user/$ME/bin:/run/current-system/sw/bin:/usr/local/bin:/usr/bin:/bin${{PATH:+:$PATH}}\"; \
export PATH; \
WT=\"${{ONIX_WORKTREE_ROOT:-$H/.local/state/worktrees}}/$2/$3\"; \
if [ -d \"$WT/.git\" ] || [ -f \"$WT/.git\" ]; then cd \"$WT\"; \
elif command -v onix-worktree-gc >/dev/null 2>&1 && onix-worktree-gc new --roots \"$1\" \"$2\" \"$3\" >/dev/null 2>&1 && ( [ -d \"$WT/.git\" ] || [ -f \"$WT/.git\" ] ); then cd \"$WT\"; \
elif ( [ -d \"$1/.git\" ] || [ -f \"$1/.git\" ] ) && mkdir -p \"$(dirname \"$WT\")\" && git -c safe.directory=\"$1\" -C \"$1\" worktree add --detach \"$WT\" HEAD >/dev/null 2>&1 && ( [ -d \"$WT/.git\" ] || [ -f \"$WT/.git\" ] ); then cd \"$WT\"; \
elif command -v git >/dev/null 2>&1 && mkdir -p \"$(dirname \"$WT\")\" && ( GIT_TERMINAL_PROMPT=0 git clone --quiet \"git@github.com:$2.git\" \"$WT\" >/dev/null 2>&1 || GIT_TERMINAL_PROMPT=0 git clone --quiet \"https://github.com/$2.git\" \"$WT\" >/dev/null 2>&1 ) && [ -d \"$WT/.git\" ]; then cd \"$WT\"; \
else printf 'kiln-slurm: checkout directory not found and isolated worktree creation failed (refusing canonical checkout fallback): %s (repo %s)\\n' \"$1\" \"$2\" >&2; exit 2; fi; \
CARGO_TARGET_DIR=\"$WT/.kiln-target\"; \
CARGO_INCREMENTAL=0; \
export CARGO_TARGET_DIR CARGO_INCREMENTAL; \
trap 'rm -rf -- \"$CARGO_TARGET_DIR\"' EXIT HUP INT TERM; \
command -v {cli_bin} >/dev/null 2>&1 || {{ printf 'kiln-slurm: agent CLI %s not found in PATH=%s\\n' '{cli_bin}' \"$PATH\" >&2; exit 127; }}; \
{agent_cmd}"
    )
}

fn build_cairn_prompt(
    kind: kiln_fleet_core::action_witnesses::CairnAgentKind,
    valid_change: &str,
    canonical_repo: &str,
) -> String {
    match kind {
        kiln_fleet_core::action_witnesses::CairnAgentKind::AgySwarm => format!(
            "Coordinate an Antigravity swarm (`swarm` tool) to complete Cairn change '{valid_change}' in repository '{canonical_repo}'. Read .cairn/changes/{valid_change}/proposal.md, .cairn/changes/{valid_change}/design.md, and .cairn/changes/{valid_change}/tasks.md, claim narrow disjoint scopes via Kiln, fan out parallel swarm workers across independent tasks, verify all tests/clippy/cairn gates, mark finished tasks checked, release claims, and report results."
        ),
        kiln_fleet_core::action_witnesses::CairnAgentKind::Agy
        | kiln_fleet_core::action_witnesses::CairnAgentKind::Omp
        | kiln_fleet_core::action_witnesses::CairnAgentKind::Claude
        | kiln_fleet_core::action_witnesses::CairnAgentKind::Codex => format!(
            "Implement Cairn change '{valid_change}' in repository '{canonical_repo}'. Read .cairn/changes/{valid_change}/proposal.md, .cairn/changes/{valid_change}/design.md, and .cairn/changes/{valid_change}/tasks.md, complete all unchecked tasks with tests and verification, and report results."
        ),
    }
}

/// Pure safe Slurm coding-agent command builder (`argv: Vec<String>`).
///
/// Validates `agent_kind` against [`super::consts::ALLOWED_CAIRN_AGENT_KINDS`], validates
/// `repository`, `change_id`, and `checkout`, and returns an injection-free
/// single-line `/bin/sh -eu -c <fixed-script> -- <checkout> <repo> <slug> <prompt>`
/// argv vector with zero control characters (so it passes
/// [`crate::slurm::validate_submit_request`] and is POSIX-quoted by
/// `SlurmClusterBridge`).
///
/// # Errors
/// Returns [`super::fault::CairnDagError::InvalidInput`] if any parameter is invalid or
/// `agent_kind` is not allowlisted.
pub fn build_cairn_agent_command(
    agent_kind: &str,
    repository: &str,
    change_id: &str,
    checkout: &std::path::Path,
) -> Result<Vec<String>, super::fault::CairnDagError> {
    let kind_str = super::topo::validate_cairn_agent_kind(Some(agent_kind))?;
    let kind =
        kiln_fleet_core::action_witnesses::CairnAgentKind::parse(kind_str).ok_or_else(|| {
            super::fault::CairnDagError::InvalidInput {
                code: "cairn_dag_agent_invalid",
                message: format!("unsupported agent kind {kind_str:?}"),
            }
        })?;
    let canonical_repo = crate::projects::validate_repo_name(repository).map_err(|msg| {
        super::fault::CairnDagError::InvalidInput {
            code: "cairn_dag_repository_invalid",
            message: msg,
        }
    })?;
    let valid_change = crate::cairn_lifecycle::validate_change_id(change_id).map_err(|msg| {
        super::fault::CairnDagError::InvalidInput {
            code: "cairn_dag_change_invalid",
            message: msg,
        }
    })?;
    let valid_checkout =
        crate::projects::validate_checkout_path(Some(checkout)).map_err(|msg| {
            super::fault::CairnDagError::InvalidInput {
                code: "cairn_dag_checkout_invalid",
                message: msg,
            }
        })?;
    let checkout_str = valid_checkout
        .ok_or_else(|| super::fault::CairnDagError::InvalidInput {
            code: "cairn_dag_checkout_invalid",
            message: "checkout path is required".to_owned(),
        })?
        .to_string_lossy()
        .into_owned();

    let (cli_bin, agent_exec) = agent_cli_and_exec(kind);
    let worktree_slug = format!("{valid_change}-slurm");
    let prompt = build_cairn_prompt(kind, &valid_change, &canonical_repo);
    let script = render_agent_script(cli_bin, agent_exec);

    Ok(vec![
        "/bin/sh".to_owned(),
        "-eu".to_owned(),
        "-c".to_owned(),
        script,
        "--".to_owned(),
        checkout_str,
        canonical_repo,
        worktree_slug,
        prompt,
    ])
}

/// Pure eligibility predicate for Cairn auto-import into the work ledger.
///
/// Rejects archived changes, proposal-only drafts, and changes whose task
/// checklist is already 100% complete (`cairn_change_tasks_complete`).
const fn to_wire_stage(
    stage: crate::cairn_lifecycle::CairnStage,
) -> kiln_fleet_core::wire_types::CairnStage {
    match stage {
        crate::cairn_lifecycle::CairnStage::Proposal => {
            kiln_fleet_core::wire_types::CairnStage::Proposal
        }
        crate::cairn_lifecycle::CairnStage::Design => {
            kiln_fleet_core::wire_types::CairnStage::Design
        }
        crate::cairn_lifecycle::CairnStage::Tasks => kiln_fleet_core::wire_types::CairnStage::Tasks,
        crate::cairn_lifecycle::CairnStage::Ready => kiln_fleet_core::wire_types::CairnStage::Ready,
        crate::cairn_lifecycle::CairnStage::Archived => {
            kiln_fleet_core::wire_types::CairnStage::Archived
        }
    }
}

#[must_use]
pub const fn is_cairn_change_eligible(
    stage: crate::cairn_lifecycle::CairnStage,
    task_done: u32,
    task_total: u32,
    include_incomplete: bool,
) -> bool {
    kiln_fleet_core::cairn_dag::is_cairn_change_eligible_for_import(
        to_wire_stage(stage),
        task_done,
        task_total,
        include_incomplete,
    )
}

/// Convert [`crate::cairn_lifecycle::CairnStage`] to its canonical snake_case wire string.
#[must_use]
pub const fn cairn_stage_str(stage: crate::cairn_lifecycle::CairnStage) -> &'static str {
    match stage {
        crate::cairn_lifecycle::CairnStage::Proposal => "proposal",
        crate::cairn_lifecycle::CairnStage::Design => "design",
        crate::cairn_lifecycle::CairnStage::Tasks => "tasks",
        crate::cairn_lifecycle::CairnStage::Ready => "ready",
        crate::cairn_lifecycle::CairnStage::Archived => "archived",
    }
}

/// Pure validator for a git commit SHA returned by `git rev-parse --verify HEAD`.
///
/// Accepts 40..=64 ASCII hexadecimal digits (SHA-1 or SHA-256), trimming
/// surrounding whitespace and normalizing to lowercase. Rejects abbreviated
/// SHAs, multi-line strings, non-hex characters, or empty strings.
#[must_use]
pub fn parse_git_head_commit(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if !kiln_types::is_ascii_hex_in_range(
        trimmed,
        super::consts::MIN_GIT_COMMIT_HEX_BYTES,
        super::consts::MAX_GIT_COMMIT_HEX_BYTES,
    ) {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

/// Pure builder converting a validated git commit SHA into a canonical
/// `ExternalRef("git", "commit", sha)`.
///
/// # Errors
/// Returns [`super::fault::CairnDagError::InvalidInput`] if `commit_sha` is not a valid full git SHA.
pub fn git_base_ref(
    commit_sha: &str,
) -> Result<kiln_types::ExternalRef, super::fault::CairnDagError> {
    let normalized = parse_git_head_commit(commit_sha).ok_or_else(|| {
        super::fault::CairnDagError::InvalidInput {
            code: "cairn_git_base_invalid",
            message: format!(
                "git base commit must be {}..={} hex characters",
                super::consts::MIN_GIT_COMMIT_HEX_BYTES,
                super::consts::MAX_GIT_COMMIT_HEX_BYTES
            ),
        }
    })?;
    kiln_types::ExternalRef::new("git", "commit", &normalized).map_err(|err| {
        super::fault::CairnDagError::InvalidInput {
            code: "cairn_git_base_invalid",
            message: format!("{}: {}", err.code, err.message),
        }
    })
}

fn find_git_binary() -> Option<std::path::PathBuf> {
    if let Some(env_path) = crate::runtime::env_var_os("PATH") {
        for dir in std::env::split_paths(&env_path) {
            let candidate = dir.join("git");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    for fallback in [
        "/run/current-system/sw/bin",
        "/usr/local/bin",
        "/usr/bin",
        "/bin",
    ] {
        let candidate = std::path::Path::new(fallback).join("git");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Pure selector for the canonical revision of a local checkout.
///
/// When `refs/remotes/origin/main` is present (`Some(rev)`) and local `HEAD` is an
/// ancestor of `origin/main` (`head_is_ancestor_of_origin_main == true`), returns `rev`
/// so a stale local checkout does not lag behind deployed `origin/main`. Otherwise
/// (no `origin/main` ref, or local `HEAD` is ahead/diverged), returns `head`.
#[must_use]
pub fn select_canonical_checkout_rev(
    head: String,
    origin_main: Option<String>,
    head_is_ancestor_of_origin_main: bool,
) -> String {
    if head_is_ancestor_of_origin_main && let Some(rev) = origin_main {
        rev
    } else {
        head
    }
}

fn run_git_readonly(
    git_bin: &std::path::Path,
    checkout: &std::path::Path,
    safe_dir_arg: &str,
    args: &[&str],
) -> Option<String> {
    let mut child = crate::exec::Child::new(
        git_bin,
        checkout,
        super::consts::GIT_HEAD_RESOLVE_TIMEOUT_MS,
        super::consts::GIT_HEAD_MAX_OUTPUT_BYTES,
    )
    .env("GIT_OPTIONAL_LOCKS", "0")
    .env("GIT_TERMINAL_PROMPT", "0")
    .env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes")
    .arg("-c")
    .arg(safe_dir_arg)
    .arg("-C")
    .arg(checkout);
    for arg in args {
        child = child.arg(arg);
    }
    if let Some(path_env) = crate::runtime::env_var_os("PATH") {
        child = child.env("PATH", path_env);
    }
    let finished = child.run().ok()?.require_success().ok()?;
    finished.stdout_text().ok()
}

/// Thin shell resolving the canonical git commit SHA of a local non-symlink checkout
/// directory using bounded read-only git commands.
///
/// Resolves `HEAD`, then checks `refs/remotes/origin/main`; if `origin/main` exists and
/// `HEAD` is an ancestor of `origin/main`, returns `origin/main` via
/// [`select_canonical_checkout_rev`]. Otherwise returns `HEAD`.
///
/// Returns `None` cleanly when `checkout` is not a git repository, has an unborn
/// `HEAD` (no commits yet), is unreadable, or `git` is unavailable.
#[must_use]
pub fn resolve_checkout_git_head(checkout: &std::path::Path) -> Option<String> {
    let meta = std::fs::symlink_metadata(checkout).ok()?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return None;
    }
    let git_bin = find_git_binary()?;
    let safe_dir_arg = format!("safe.directory={}", checkout.to_string_lossy());
    let head_stdout = run_git_readonly(
        &git_bin,
        checkout,
        &safe_dir_arg,
        &["rev-parse", "--verify", "HEAD"],
    )?;
    let head = parse_git_head_commit(&head_stdout)?;
    let origin_main = run_git_readonly(
        &git_bin,
        checkout,
        &safe_dir_arg,
        &["rev-parse", "--verify", "refs/remotes/origin/main"],
    )
    .and_then(|stdout| parse_git_head_commit(&stdout));
    let head_is_ancestor = match origin_main.as_deref() {
        Some(origin_rev) if origin_rev == head => true,
        Some(_) => run_git_readonly(
            &git_bin,
            checkout,
            &safe_dir_arg,
            &[
                "merge-base",
                "--is-ancestor",
                "HEAD",
                "refs/remotes/origin/main",
            ],
        )
        .is_some(),
        None => false,
    };
    Some(select_canonical_checkout_rev(
        head,
        origin_main,
        head_is_ancestor,
    ))
}
