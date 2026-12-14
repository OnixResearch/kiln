//! Read-only Pijul checkout inspection.

pub(super) fn inspect_pijul_checkout(
    context: super::super::types::CheckoutContext<'_>,
) -> kiln_ci_core::repository_catalog::FleetLocalCopy {
    let mut head_commit = None;
    let mut branch_or_bookmark = None;
    let mut dirty = None;
    let mut remotes = Vec::new();

    if let Some(pijul_bin) = context.tools.pijul.as_deref() {
        if let Ok(out) = run_pijul_readonly(pijul_bin, context.path, &["channel"], context.tools) {
            branch_or_bookmark = super::super::extract::parse_pijul_channel(&out);
        }
        if let Ok(out) = run_pijul_readonly(
            pijul_bin,
            context.path,
            &["log", "--limit", "1"],
            context.tools,
        ) {
            head_commit = super::super::extract::parse_pijul_log_hash(&out);
        }
        if let Ok(out) =
            run_pijul_readonly(pijul_bin, context.path, &["diff", "--short"], context.tools)
        {
            dirty = Some(!out.trim().is_empty());
        }
    }

    if let Ok(bytes) = crate::config::read_bounded(
        &context.path.join(".pijul").join("config"),
        super::super::types::MAX_GIT_CONFIG_BYTES,
    ) && let Ok(text) = std::str::from_utf8(&bytes)
    {
        remotes = super::super::extract::parse_pijul_config_remotes(text);
    }

    kiln_ci_core::repository_catalog::FleetLocalCopy {
        machine: context.machine.to_owned(),
        path: context.path_string,
        vcs: Some(kiln_ci_core::repository_catalog::LocalVcs::Pijul),
        head_commit,
        branch_or_bookmark,
        dirty,
        ahead: None,
        behind: None,
        remotes,
        cairn_count: context.cairn_count,
        observed_at_ms: Some(context.now_ms),
        health: kiln_ci_core::repository_catalog::CopyHealth::Available,
        error: None,
    }
}

fn run_pijul_readonly(
    pijul_bin: &std::path::Path,
    repo: &std::path::Path,
    args: &[&str],
    tools: &super::super::types::VcsTools,
) -> Result<String, String> {
    super::readonly_vcs_child(pijul_bin, repo, tools)
        .args(args.iter().copied())
        .arg("--repository")
        .arg(repo)
        .run()?
        .require_success()?
        .stdout_text()
}
