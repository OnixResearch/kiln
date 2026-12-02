//! Upgraded `kiln-fleet claim` and `kiln-fleet release` argument parsers and runners.

const MIN_WAIT_SECS: u64 = 1;
const MAX_WAIT_SECS: u64 = 300;

/// Parsed CLI options for `kiln-fleet claim`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct ClaimOptions {
    pub(crate) scopes: Vec<String>,
    pub(crate) files: Vec<String>,
    pub(crate) repo: Option<String>,
    pub(crate) from_diff: bool,
    pub(crate) from_cairn: Option<String>,
    pub(crate) pinned: Vec<String>,
    pub(crate) force_whole: bool,
    pub(crate) reason: Option<String>,
    pub(crate) wait_secs: Option<u64>,
    pub(crate) tool: String,
    pub(crate) session: String,
    pub(crate) purpose: String,
    pub(crate) lease_minutes: Option<u64>,
    pub(crate) server: Option<String>,
}

/// Discovered repository inputs supplied to [`build_claim_request`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct ClaimDiscovery {
    pub(crate) diff_files: Vec<String>,
    pub(crate) cairn_files: Vec<String>,
    pub(crate) inferred_repo: Option<String>,
}

/// Parse `kiln-fleet claim` arguments without performing filesystem or VCS I/O.
pub(crate) fn parse_claim_options(
    arguments: &[String],
) -> Result<ClaimOptions, super::super::args::Usage> {
    let mut unique = super::super::args::Flags::new();
    let mut opts = ClaimOptions::default();
    let mut iter = arguments.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--scope" => push_non_empty(&mut opts.scopes, "--scope", &mut iter)?,
            "--file" => push_non_empty(&mut opts.files, "--file", &mut iter)?,
            "--files" => push_csv(&mut opts.files, "--files", &mut iter)?,
            "--pin" => push_non_empty(&mut opts.pinned, "--pin", &mut iter)?,
            "--from-diff" => set_once(&mut opts.from_diff, "--from-diff")?,
            "--force-whole" => set_once(&mut opts.force_whole, "--force-whole")?,
            "--repo" | "--from-cairn" | "--reason" | "--wait-secs" | "--tool" | "--session"
            | "--purpose" | "--lease-minutes" | "--server" => {
                super::super::args::insert_unique_flag(&mut unique, arg, &mut iter)?;
            }
            other => {
                return Err(super::super::args::Usage(format!(
                    "unknown argument {other}"
                )));
            }
        }
    }
    finalize_claim_options(opts, &unique)
}

fn finalize_claim_options(
    mut opts: ClaimOptions,
    unique: &super::super::args::Flags,
) -> Result<ClaimOptions, super::super::args::Usage> {
    opts.tool = super::super::args::required(unique, "--tool")?;
    opts.session = super::super::args::required(unique, "--session")?;
    opts.purpose = super::super::args::required(unique, "--purpose")?;
    opts.repo = unique.get("--repo").cloned();
    opts.reason = unique.get("--reason").cloned();
    opts.server = unique.get("--server").cloned();
    if let Some(change) = unique.get("--from-cairn") {
        opts.from_cairn = Some(super::super::args::safe_path_id(change, "--from-cairn")?);
    }
    if unique.contains_key("--lease-minutes") {
        let mins = super::super::args::number(unique, "--lease-minutes")?;
        if mins == 0 {
            return Err(super::super::args::Usage(
                "--lease-minutes must be at least 1".to_owned(),
            ));
        }
        opts.lease_minutes = Some(mins);
    }
    if unique.contains_key("--wait-secs") {
        let secs = super::super::args::number(unique, "--wait-secs")?;
        if !(MIN_WAIT_SECS..=MAX_WAIT_SECS).contains(&secs) {
            return Err(super::super::args::Usage(
                "--wait-secs must be between 1 and 300".to_owned(),
            ));
        }
        opts.wait_secs = Some(secs);
    }
    if opts.scopes.is_empty()
        && opts.files.is_empty()
        && !opts.from_diff
        && opts.from_cairn.is_none()
    {
        return Err(super::super::args::Usage(
            "claim requires --scope, --file/--files, --from-diff, or --from-cairn".to_owned(),
        ));
    }
    Ok(opts)
}

/// Build the `POST /v1/claims` request body from parsed options and discovered VCS/Cairn files.
pub(crate) fn build_claim_request(
    opts: &ClaimOptions,
    discovery: &ClaimDiscovery,
) -> Result<super::super::args::ParsedRequest, super::super::args::Usage> {
    let files = merge_unique_files(&opts.files, &discovery.diff_files, &discovery.cairn_files);
    if opts.scopes.is_empty() && files.is_empty() {
        return Err(super::super::args::Usage(
            "no scopes or files discovered for claim".to_owned(),
        ));
    }
    let mut body = serde_json::json!({
        "tool": opts.tool,
        "session": opts.session,
        "purpose": opts.purpose,
    });
    if let Some(obj) = body.as_object_mut() {
        if let [single] = opts.scopes.as_slice() {
            obj.insert("scope".into(), serde_json::json!(single));
        } else if !opts.scopes.is_empty() {
            obj.insert("scopes".into(), serde_json::json!(opts.scopes));
        }
        if !files.is_empty() {
            obj.insert("files".into(), serde_json::json!(files));
        }
        if let Some(repo) = opts.repo.as_deref().or(discovery.inferred_repo.as_deref()) {
            obj.insert("repo".into(), serde_json::json!(repo));
        }
        if !opts.pinned.is_empty() {
            obj.insert("pinned".into(), serde_json::json!(opts.pinned));
        }
        if opts.force_whole {
            obj.insert("force_whole".into(), serde_json::json!(true));
        }
        if let Some(reason) = opts.reason.as_deref() {
            obj.insert("reason".into(), serde_json::json!(reason));
        }
        if let Some(wait_secs) = opts.wait_secs {
            obj.insert("wait_secs".into(), serde_json::json!(wait_secs));
        }
        if let Some(mins) = opts.lease_minutes {
            obj.insert("lease_minutes".into(), serde_json::json!(mins));
        }
    }
    Ok(super::super::args::ParsedRequest {
        server: opts.server.clone(),
        method: "POST",
        path: "/v1/claims".to_owned(),
        body: Some(body),
    })
}

/// Execute `kiln-fleet claim`.
pub(crate) fn handle_claim(rest: &[String]) -> Result<i32, super::super::args::Usage> {
    let opts = parse_claim_options(rest)?;
    let cwd = super::vcs::working_dir();
    let repo_root = super::vcs::find_repo_root(&cwd).unwrap_or(cwd);
    let mut discovery = ClaimDiscovery::default();
    if opts.from_diff {
        discovery.diff_files =
            super::vcs::collect_diff_files(&repo_root).map_err(super::super::args::Usage)?;
    }
    if let Some(change) = opts.from_cairn.as_deref() {
        discovery.cairn_files = super::vcs::read_cairn_task_files(&repo_root, change)
            .map_err(super::super::args::Usage)?;
    }
    let needs_repo = opts.repo.is_none()
        && (!opts.files.is_empty()
            || !discovery.diff_files.is_empty()
            || !discovery.cairn_files.is_empty());
    if needs_repo {
        discovery.inferred_repo = super::vcs::detect_repo_slug(&repo_root);
    }
    let request = build_claim_request(&opts, &discovery)?;
    super::super::transport::execute_parsed(request)
}

pub(super) fn push_non_empty(
    list: &mut Vec<String>,
    flag: &str,
    iter: &mut std::slice::Iter<'_, String>,
) -> Result<(), super::super::args::Usage> {
    let value = iter
        .next()
        .ok_or_else(|| super::super::args::Usage(format!("{flag} needs a value")))?;
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(super::super::args::Usage(format!(
            "{flag} value must not be empty"
        )));
    }
    list.push(trimmed.to_owned());
    Ok(())
}

pub(super) fn push_csv(
    list: &mut Vec<String>,
    flag: &str,
    iter: &mut std::slice::Iter<'_, String>,
) -> Result<(), super::super::args::Usage> {
    let value = iter
        .next()
        .ok_or_else(|| super::super::args::Usage(format!("{flag} needs a value")))?;
    let mut added = 0usize;
    for part in value.split(',') {
        let trimmed = part.trim();
        if !trimmed.is_empty() {
            list.push(trimmed.to_owned());
            added = added.saturating_add(1);
        }
    }
    if added == 0 {
        return Err(super::super::args::Usage(format!(
            "{flag} must contain at least one path"
        )));
    }
    Ok(())
}

fn set_once(slot: &mut bool, flag: &str) -> Result<(), super::super::args::Usage> {
    if *slot {
        return Err(super::super::args::Usage(format!("{flag} is repeated")));
    }
    *slot = true;
    Ok(())
}

fn merge_unique_files(a: &[String], b: &[String], c: &[String]) -> Vec<String> {
    let cap = a.len().saturating_add(b.len()).saturating_add(c.len());
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::with_capacity(cap);
    for raw in a.iter().chain(b.iter()).chain(c.iter()) {
        let normalized = super::units::normalize_rel_path(raw);
        if !normalized.is_empty() && seen.insert(normalized.clone()) {
            out.push(normalized);
        }
    }
    out
}
