//! Read-only Jujutsu checkout inspection and colocated Git fallback helpers.

pub(super) fn inspect_jj_checkout(
    context: super::super::types::CheckoutContext<'_>,
) -> kiln_ci_core::repository_catalog::FleetLocalCopy {
    let mut state = JjInspectState::empty();

    if let Some(jj_bin) = context.tools.jj.as_deref()
        && context.path.join(".jj").join("repo").exists()
        && let Ok(output) = run_jj_readonly_log(jj_bin, context.path, context.tools)
    {
        let (jj_commit, jj_bookmark, jj_dirty) = super::super::extract::parse_jj_log_line(&output);
        state.head_commit = jj_commit;
        state.branch_or_bookmark = jj_bookmark;
        state.dirty = jj_dirty;
    }

    let git_store = find_jj_git_store(context.path);
    if let Some(git_bin) = context.tools.git.as_deref() {
        query_colocated_git(
            git_bin,
            context.path,
            git_store.as_deref(),
            context.tools,
            &mut state,
        );
    }

    apply_jj_disk_fallbacks(context.path, git_store.as_deref(), &mut state);

    kiln_ci_core::repository_catalog::FleetLocalCopy {
        machine: context.machine.to_owned(),
        path: context.path_string,
        vcs: Some(kiln_ci_core::repository_catalog::LocalVcs::Jj),
        head_commit: state.head_commit,
        branch_or_bookmark: state.branch_or_bookmark,
        dirty: state.dirty,
        ahead: None,
        behind: None,
        remotes: state.remotes,
        cairn_count: context.cairn_count,
        observed_at_ms: Some(context.now_ms),
        health: kiln_ci_core::repository_catalog::CopyHealth::Available,
        error: None,
    }
}

struct JjInspectState {
    head_commit: Option<String>,
    branch_or_bookmark: Option<String>,
    dirty: Option<bool>,
    remotes: Vec<String>,
}

impl JjInspectState {
    const fn empty() -> Self {
        Self {
            head_commit: None,
            branch_or_bookmark: None,
            dirty: None,
            remotes: Vec::new(),
        }
    }
}

fn query_colocated_git(
    git_bin: &std::path::Path,
    path: &std::path::Path,
    git_store: Option<&std::path::Path>,
    tools: &super::super::types::VcsTools,
    state: &mut JjInspectState,
) {
    if super::super::locate::is_git_marker(&path.join(".git")) {
        if let Ok(porcelain) =
            super::native::run_git_readonly_raw(git_bin, path, &["status", "--porcelain=v1"], tools)
        {
            let is_git_dirty = super::super::extract::parse_git_status_dirty(&porcelain);
            state.dirty = Some(state.dirty.unwrap_or(false) || is_git_dirty);
        }
        if state.head_commit.is_none()
            && let Ok(rev) = super::native::run_git_readonly(
                git_bin,
                path,
                None,
                &["rev-parse", "--verify", "HEAD"],
                tools,
            )
            && super::super::extract::is_commit_hex(&rev)
        {
            state.head_commit = Some(rev);
        }
        if state.branch_or_bookmark.is_none()
            && let Ok(branch) = super::native::run_git_readonly(
                git_bin,
                path,
                None,
                &["symbolic-ref", "--quiet", "--short", "HEAD"],
                tools,
            )
            && !branch.is_empty()
        {
            state.branch_or_bookmark = Some(branch);
        }
        if let Ok(remote_out) =
            super::native::run_git_readonly_raw(git_bin, path, &["remote", "-v"], tools)
        {
            state.remotes = super::super::extract::parse_git_remote_v(&remote_out);
        }
        return;
    }

    if let Some(store) = git_store
        && let Ok(remote_out) =
            super::native::run_git_readonly(git_bin, path, Some(store), &["remote", "-v"], tools)
    {
        state.remotes = super::super::extract::parse_git_remote_v(&remote_out);
    }
}

fn apply_jj_disk_fallbacks(
    path: &std::path::Path,
    git_store: Option<&std::path::Path>,
    state: &mut JjInspectState,
) {
    if state.remotes.is_empty() {
        if let Some(store) = git_store {
            state.remotes = super::native::read_git_config_remotes_at(&store.join("config"));
        }
        if state.remotes.is_empty() && super::super::locate::is_plain_dir(&path.join(".git")) {
            state.remotes =
                super::native::read_git_config_remotes_at(&path.join(".git").join("config"));
        }
    }
    if state.head_commit.is_none()
        && state.branch_or_bookmark.is_none()
        && super::super::locate::is_plain_dir(&path.join(".git"))
        && let Some((fallback_commit, fallback_branch)) =
            super::native::read_git_head_fallback(path)
    {
        state.head_commit = fallback_commit;
        state.branch_or_bookmark = fallback_branch;
    }
}

fn run_jj_readonly_log(
    jj_bin: &std::path::Path,
    workspace: &std::path::Path,
    tools: &super::super::types::VcsTools,
) -> Result<String, String> {
    let mut child = crate::exec::Child::new(
        jj_bin,
        workspace,
        super::super::types::VCS_INSPECT_TIMEOUT_MS,
        super::super::types::MAX_VCS_OUTPUT_BYTES,
    );
    for (name, value) in &tools.environment {
        child = child.env(name, value);
    }
    child = child
        .env("JJ_CONFIG", "/dev/null")
        .arg("--repository")
        .arg(workspace)
        .arg("--ignore-working-copy");
    if let Some(op) = single_jj_operation_head(workspace) {
        child = child.arg("--at-op").arg(op);
    }
    let template = r#"commit_id ++ "\t" ++ empty ++ "\t" ++ local_bookmarks.map(|b| b.name()).join(",") ++ "\t" ++ parents.map(|p| p.local_bookmarks().map(|b| b.name()).join(",")).join(",") ++ "\n""#;
    child = child.args([
        "--no-pager",
        "--color",
        "never",
        "log",
        "-r",
        "@",
        "--no-graph",
        "-T",
        template,
    ]);
    child.run()?.require_success()?.stdout_text()
}

fn single_jj_operation_head(workspace: &std::path::Path) -> Option<String> {
    let repo_dir = resolve_jj_repo_dir(workspace)?;
    let heads_dir = repo_dir.join("op_heads").join("heads");
    let entries = std::fs::read_dir(heads_dir).ok()?;
    let mut names = Vec::new();
    for (index, entry) in entries.enumerate() {
        if index >= super::super::types::MAX_OPERATION_HEADS_SCAN {
            return None;
        }
        let entry = entry.ok()?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.len() == super::super::types::OPERATION_ID_HEX
            && name
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            if names.len() >= super::super::types::MAX_OPERATION_HEADS_SCAN {
                return None;
            }
            names.push(name);
        } else {
            return None;
        }
    }
    match names.as_slice() {
        [single] => Some(single.clone()),
        _ => None,
    }
}

fn resolve_jj_repo_dir(workspace: &std::path::Path) -> Option<std::path::PathBuf> {
    let dot = workspace.join(".jj");
    let repo = dot.join("repo");
    let meta = std::fs::symlink_metadata(&repo).ok()?;
    if meta.is_dir() && !meta.file_type().is_symlink() {
        return Some(repo);
    }
    if meta.is_file() && !meta.file_type().is_symlink() {
        let bytes =
            crate::config::read_bounded(&repo, super::super::types::MAX_GIT_CONFIG_BYTES).ok()?;
        let text = std::str::from_utf8(&bytes)
            .ok()?
            .trim_end_matches(['\r', '\n']);
        let target = std::path::PathBuf::from(text);
        return Some(if target.is_absolute() {
            target
        } else {
            dot.join(target)
        });
    }
    None
}

fn find_jj_git_store(workspace: &std::path::Path) -> Option<std::path::PathBuf> {
    let repo = resolve_jj_repo_dir(workspace)?;
    let store = repo.join("store");
    let backend_type = crate::config::read_bounded(
        &store.join("type"),
        super::super::types::MAX_GIT_CONFIG_BYTES,
    )
    .ok()?;
    if std::str::from_utf8(&backend_type).ok()?.trim() != "git" {
        return None;
    }
    let git_target = crate::config::read_bounded(
        &store.join("git_target"),
        super::super::types::MAX_GIT_CONFIG_BYTES,
    )
    .ok()?;
    let target_text = std::str::from_utf8(&git_target)
        .ok()?
        .trim_end_matches(['\r', '\n']);
    let target = std::path::PathBuf::from(target_text);
    let resolved = if target.is_absolute() {
        target
    } else {
        store.join(target)
    };
    resolved.is_dir().then_some(resolved)
}
