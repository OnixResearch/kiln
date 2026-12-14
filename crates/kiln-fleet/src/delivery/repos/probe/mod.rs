//! Read-only local checkout inspection dispatch across Git, Jujutsu, and Pijul.

mod jujutsu;
mod native;
mod patch;

pub(super) fn readonly_vcs_child(
    bin: &std::path::Path,
    workspace: &std::path::Path,
    tools: &super::types::VcsTools,
) -> crate::exec::Child {
    let mut child = crate::exec::Child::new(
        bin,
        workspace,
        super::types::VCS_INSPECT_TIMEOUT_MS,
        super::types::MAX_VCS_OUTPUT_BYTES,
    );
    for (name, value) in &tools.environment {
        child = child.env(name, value);
    }
    child
}

pub(super) fn inspect_local_checkout(
    machine: &str,
    path: &std::path::Path,
    tools: &super::types::VcsTools,
    now_ms: u64,
) -> kiln_ci_core::repository_catalog::FleetLocalCopy {
    let path_string = super::summary::truncate_utf8(
        &path.to_string_lossy(),
        kiln_ci_core::repository_catalog::MAX_PATH_BYTES,
    );
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) => {
            return unavailable_copy(
                super::types::UnavailableSpec {
                    machine,
                    path: path_string,
                    vcs: None,
                    cairn_count: None,
                    now_ms,
                },
                format!("checkout path is unavailable: {err}"),
            );
        }
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return unavailable_copy(
            super::types::UnavailableSpec {
                machine,
                path: path_string,
                vcs: None,
                cairn_count: None,
                now_ms,
            },
            "checkout path must be a plain directory",
        );
    }

    let cairn_count = super::locate::count_cairn_changes(path);
    let Some(vcs) = super::locate::detect_vcs(path) else {
        return unavailable_copy(
            super::types::UnavailableSpec {
                machine,
                path: path_string,
                vcs: None,
                cairn_count,
                now_ms,
            },
            "checkout directory contains no .jj, .pijul, or .git repository",
        );
    };

    let context = super::types::CheckoutContext {
        machine,
        path,
        path_string,
        cairn_count,
        tools,
        now_ms,
    };
    match vcs {
        kiln_ci_core::repository_catalog::LocalVcs::Git => native::inspect_git_checkout(context),
        kiln_ci_core::repository_catalog::LocalVcs::Jj => jujutsu::inspect_jj_checkout(context),
        kiln_ci_core::repository_catalog::LocalVcs::Pijul => patch::inspect_pijul_checkout(context),
    }
}

fn unavailable_copy(
    spec: super::types::UnavailableSpec<'_>,
    error: impl AsRef<str>,
) -> kiln_ci_core::repository_catalog::FleetLocalCopy {
    kiln_ci_core::repository_catalog::FleetLocalCopy {
        machine: spec.machine.to_owned(),
        path: spec.path,
        vcs: spec.vcs,
        head_commit: None,
        branch_or_bookmark: None,
        dirty: None,
        ahead: None,
        behind: None,
        remotes: Vec::new(),
        cairn_count: spec.cairn_count,
        observed_at_ms: Some(spec.now_ms),
        health: kiln_ci_core::repository_catalog::CopyHealth::Unavailable,
        error: Some(super::summary::sanitize_error(error.as_ref())),
    }
}
