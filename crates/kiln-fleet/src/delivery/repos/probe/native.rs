//! Read-only Git checkout inspection and config fallbacks.

pub(super) fn inspect_git_checkout(
    context: super::super::types::CheckoutContext<'_>,
) -> kiln_ci_core::repository_catalog::FleetLocalCopy {
    let mut state = GitInspectState::empty();

    if let Some(git_bin) = context.tools.git.as_deref() {
        query_git_cli(git_bin, context.path, context.tools, &mut state);
    }

    if state.remotes.is_empty() {
        state.remotes = read_git_config_remotes_at(&context.path.join(".git").join("config"));
    }
    if state.branch_or_bookmark.is_none()
        && state.head_commit.is_none()
        && let Some((fallback_commit, fallback_branch)) = read_git_head_fallback(context.path)
    {
        state.head_commit = fallback_commit;
        state.branch_or_bookmark = fallback_branch;
    }

    kiln_ci_core::repository_catalog::FleetLocalCopy {
        machine: context.machine.to_owned(),
        path: context.path_string,
        vcs: Some(kiln_ci_core::repository_catalog::LocalVcs::Git),
        head_commit: state.head_commit,
        branch_or_bookmark: state.branch_or_bookmark,
        dirty: state.dirty,
        ahead: state.ahead,
        behind: state.behind,
        remotes: state.remotes,
        cairn_count: context.cairn_count,
        observed_at_ms: Some(context.now_ms),
        health: kiln_ci_core::repository_catalog::CopyHealth::Available,
        error: None,
    }
}

struct GitInspectState {
    head_commit: Option<String>,
    branch_or_bookmark: Option<String>,
    dirty: Option<bool>,
    ahead: Option<u32>,
    behind: Option<u32>,
    remotes: Vec<String>,
}

impl GitInspectState {
    const fn empty() -> Self {
        Self {
            head_commit: None,
            branch_or_bookmark: None,
            dirty: None,
            ahead: None,
            behind: None,
            remotes: Vec::new(),
        }
    }
}

fn query_git_cli(
    git_bin: &std::path::Path,
    path: &std::path::Path,
    tools: &super::super::types::VcsTools,
    state: &mut GitInspectState,
) {
    if let Ok(rev) = run_git_readonly(
        git_bin,
        path,
        None,
        &["rev-parse", "--verify", "HEAD"],
        tools,
    ) && super::super::extract::is_commit_hex(&rev)
    {
        state.head_commit = Some(rev);
    }
    if let Ok(branch) = run_git_readonly(
        git_bin,
        path,
        None,
        &["symbolic-ref", "--quiet", "--short", "HEAD"],
        tools,
    ) && !branch.is_empty()
    {
        state.branch_or_bookmark = Some(branch);
    }
    if let Ok(porcelain) = run_git_readonly_raw(git_bin, path, &["status", "--porcelain=v1"], tools)
    {
        state.dirty = Some(super::super::extract::parse_git_status_dirty(&porcelain));
    }
    if let Ok(counts) = run_git_readonly(
        git_bin,
        path,
        None,
        &["rev-list", "--left-right", "--count", "@{upstream}...HEAD"],
        tools,
    ) {
        (state.ahead, state.behind) = super::super::extract::parse_git_ahead_behind(&counts);
    }
    if let Ok(remote_out) = run_git_readonly_raw(git_bin, path, &["remote", "-v"], tools) {
        state.remotes = super::super::extract::parse_git_remote_v(&remote_out);
    }
}

pub(super) fn run_git_readonly(
    git_bin: &std::path::Path,
    working_dir: &std::path::Path,
    git_dir_override: Option<&std::path::Path>,
    args: &[&str],
    tools: &super::super::types::VcsTools,
) -> Result<String, String> {
    let mut child = build_git_child(git_bin, working_dir, tools);
    if let Some(git_dir) = git_dir_override {
        child = child.arg("--git-dir").arg(git_dir);
    } else {
        child = child.arg("-C").arg(working_dir);
    }
    child = child.args(args.iter().copied());
    child.run()?.require_success()?.stdout_text()
}

pub(super) fn run_git_readonly_raw(
    git_bin: &std::path::Path,
    working_dir: &std::path::Path,
    args: &[&str],
    tools: &super::super::types::VcsTools,
) -> Result<String, String> {
    let child = build_git_child(git_bin, working_dir, tools)
        .arg("-C")
        .arg(working_dir)
        .args(args.iter().copied());
    let finished = child.run()?.require_success()?;
    std::str::from_utf8(&finished.stdout)
        .map(str::to_owned)
        .map_err(|_| "git output is not UTF-8".to_owned())
}

fn build_git_child(
    git_bin: &std::path::Path,
    working_dir: &std::path::Path,
    tools: &super::super::types::VcsTools,
) -> crate::exec::Child {
    let mut child = crate::exec::Child::new(
        git_bin,
        working_dir,
        super::super::types::VCS_INSPECT_TIMEOUT_MS,
        super::super::types::MAX_VCS_OUTPUT_BYTES,
    );
    for (name, value) in &tools.environment {
        child = child.env(name, value);
    }
    // Strict read-only git flags: never write index.lock and never prompt.
    child
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes")
        .arg("-c")
        .arg("safe.directory=*")
}

pub(super) fn read_git_config_remotes_at(path: &std::path::Path) -> Vec<String> {
    let Ok(bytes) = crate::config::read_bounded(path, super::super::types::MAX_GIT_CONFIG_BYTES)
    else {
        return Vec::new();
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return Vec::new();
    };
    super::super::extract::parse_git_config_remotes(text)
}

pub(super) fn read_git_head_fallback(
    repo_path: &std::path::Path,
) -> Option<(Option<String>, Option<String>)> {
    let git_dir = repo_path.join(".git");
    let head_path = git_dir.join("HEAD");
    let bytes =
        crate::config::read_bounded(&head_path, super::super::types::MAX_GIT_CONFIG_BYTES).ok()?;
    let text = std::str::from_utf8(&bytes).ok()?;
    let (mut commit, branch) = super::super::extract::parse_git_head_file(text);
    if commit.is_none()
        && let Some(ref branch_name) = branch
    {
        let ref_path = git_dir.join("refs").join("heads").join(branch_name);
        if let Ok(ref_bytes) =
            crate::config::read_bounded(&ref_path, super::super::types::MAX_GIT_CONFIG_BYTES)
            && let Ok(ref_text) = std::str::from_utf8(&ref_bytes)
        {
            let trimmed = ref_text.trim();
            if super::super::extract::is_commit_hex(trimmed) {
                commit = Some(trimmed.to_owned());
            }
        }
    }
    Some((commit, branch))
}
