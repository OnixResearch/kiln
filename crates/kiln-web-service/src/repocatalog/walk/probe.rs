const COMMIT_HEX_MIN: usize = 40;
const COMMIT_HEX_MAX: usize = 64;

pub(super) fn inspect_checkout(
    machine: &str,
    path: &std::path::Path,
    hint_kind: Option<kiln_ci_core::repository_catalog::LocalVcs>,
    now_ms: u64,
) -> kiln_ci_core::repository_catalog::FleetLocalCopy {
    let path_str = super::normalized_path_string(path);
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(_) => {
            return unavailable_copy(
                machine,
                &path_str,
                hint_kind,
                now_ms,
                "checkout path missing or unreadable",
            );
        }
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return unavailable_copy(
            machine,
            &path_str,
            hint_kind,
            now_ms,
            "checkout path is not a plain directory",
        );
    }

    let vcs = super::detect_vcs_kind(path).or(hint_kind);
    let cairn_count = super::vcs::count_cairn_changes(path);
    match vcs {
        Some(kiln_ci_core::repository_catalog::LocalVcs::Pijul) => {
            kiln_ci_core::repository_catalog::FleetLocalCopy {
                machine: machine.to_owned(),
                path: path_str,
                vcs: Some(kiln_ci_core::repository_catalog::LocalVcs::Pijul),
                head_commit: None,
                branch_or_bookmark: super::vcs::read_pijul_channel(path),
                dirty: None,
                ahead: None,
                behind: None,
                remotes: super::vcs::read_pijul_remotes(path),
                cairn_count: Some(cairn_count),
                observed_at_ms: Some(now_ms),
                health: kiln_ci_core::repository_catalog::CopyHealth::Available,
                error: None,
            }
        }
        Some(
            kind @ (kiln_ci_core::repository_catalog::LocalVcs::Git
            | kiln_ci_core::repository_catalog::LocalVcs::Jj),
        ) => inspect_git_checkout(&GitTarget {
            machine,
            path,
            path_str: &path_str,
            kind,
            cairn_count,
            now_ms,
        }),
        None => unavailable_copy(
            machine,
            &path_str,
            None,
            now_ms,
            "unrecognized repository format",
        ),
    }
}

struct GitTarget<'a> {
    machine: &'a str,
    path: &'a std::path::Path,
    path_str: &'a str,
    kind: kiln_ci_core::repository_catalog::LocalVcs,
    cairn_count: u32,
    now_ms: u64,
}

fn inspect_git_checkout(
    target: &GitTarget<'_>,
) -> kiln_ci_core::repository_catalog::FleetLocalCopy {
    let (git_open_path, is_worktree) = resolve_git_open_path(target.path, target.kind);
    let Some(git_open_path) = git_open_path else {
        return kiln_ci_core::repository_catalog::FleetLocalCopy {
            machine: target.machine.to_owned(),
            path: target.path_str.to_owned(),
            vcs: Some(target.kind),
            head_commit: None,
            branch_or_bookmark: None,
            dirty: None,
            ahead: None,
            behind: None,
            remotes: Vec::new(),
            cairn_count: Some(target.cairn_count),
            observed_at_ms: Some(target.now_ms),
            health: kiln_ci_core::repository_catalog::CopyHealth::Available,
            error: Some("no git store found for checkout".to_owned()),
        };
    };
    let Ok(repo) = git2::Repository::open_ext(
        &git_open_path,
        git2::RepositoryOpenFlags::NO_SEARCH | git2::RepositoryOpenFlags::NO_DOTGIT,
        std::iter::empty::<&std::ffi::OsStr>(),
    ) else {
        return unavailable_copy(
            target.machine,
            target.path_str,
            Some(target.kind),
            target.now_ms,
            "git object store could not be opened",
        );
    };
    let (head_commit, branch_or_bookmark, ahead, behind) = inspect_git_head_and_divergence(&repo);
    let dirty = if is_worktree && !repo.is_bare() {
        let mut opts = git2::StatusOptions::new();
        opts.include_untracked(true).recurse_untracked_dirs(false);
        repo.statuses(Some(&mut opts)).ok().map(|s| !s.is_empty())
    } else {
        None
    };
    let remotes = super::vcs::read_git_remotes(&repo);
    kiln_ci_core::repository_catalog::FleetLocalCopy {
        machine: target.machine.to_owned(),
        path: target.path_str.to_owned(),
        vcs: Some(target.kind),
        head_commit,
        branch_or_bookmark,
        dirty,
        ahead,
        behind,
        remotes,
        cairn_count: Some(target.cairn_count),
        observed_at_ms: Some(target.now_ms),
        health: kiln_ci_core::repository_catalog::CopyHealth::Available,
        error: None,
    }
}

fn resolve_git_open_path(
    path: &std::path::Path,
    kind: kiln_ci_core::repository_catalog::LocalVcs,
) -> (Option<std::path::PathBuf>, bool) {
    let dot_git = path.join(".git");
    if super::is_plain_dir(&dot_git) {
        return (Some(dot_git), true);
    }
    if kind == kiln_ci_core::repository_catalog::LocalVcs::Jj {
        let jj_git = path.join(".jj").join("repo").join("store").join("git");
        if super::is_plain_file(&jj_git.join("HEAD")) {
            return (Some(jj_git), false);
        }
    }
    if super::is_plain_file(&path.join("HEAD")) && super::is_plain_dir(&path.join("objects")) {
        return (Some(path.to_path_buf()), false);
    }
    (None, false)
}

fn inspect_git_head_and_divergence(
    repo: &git2::Repository,
) -> (Option<String>, Option<String>, Option<u32>, Option<u32>) {
    let Ok(head_ref) = repo.head() else {
        return (None, None, None, None);
    };
    let head_commit = head_ref
        .peel_to_commit()
        .ok()
        .map(|commit| commit.id().to_string())
        .filter(|hex| (COMMIT_HEX_MIN..=COMMIT_HEX_MAX).contains(&hex.len()));
    let branch_or_bookmark = if head_ref.is_branch() {
        head_ref.shorthand().ok().map(str::to_owned)
    } else {
        None
    };
    let (ahead, behind) = if let (Some(local_oid), Some(branch_name)) =
        (head_ref.target(), branch_or_bookmark.as_deref())
    {
        repo.find_branch(branch_name, git2::BranchType::Local)
            .ok()
            .and_then(|branch| branch.upstream().ok())
            .and_then(|upstream| upstream.get().target())
            .and_then(|up_oid| repo.graph_ahead_behind(local_oid, up_oid).ok())
            .map_or((None, None), |(a, b)| {
                (u32::try_from(a).ok(), u32::try_from(b).ok())
            })
    } else {
        (None, None)
    };
    (head_commit, branch_or_bookmark, ahead, behind)
}

fn unavailable_copy(
    machine: &str,
    path: &str,
    vcs: Option<kiln_ci_core::repository_catalog::LocalVcs>,
    now_ms: u64,
    error: &str,
) -> kiln_ci_core::repository_catalog::FleetLocalCopy {
    kiln_ci_core::repository_catalog::FleetLocalCopy {
        machine: machine.to_owned(),
        path: path.to_owned(),
        vcs,
        head_commit: None,
        branch_or_bookmark: None,
        dirty: None,
        ahead: None,
        behind: None,
        remotes: Vec::new(),
        cairn_count: None,
        observed_at_ms: Some(now_ms),
        health: kiln_ci_core::repository_catalog::CopyHealth::Unavailable,
        error: Some(super::super::truncate_text(
            error,
            super::super::MAX_ERROR_BYTES,
        )),
    }
}
