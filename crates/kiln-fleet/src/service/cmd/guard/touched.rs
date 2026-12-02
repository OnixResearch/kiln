//! `kiln-fleet touched` PostToolUse debounced file-touch reporter.

/// Default debounce window for `kiln-fleet touched` (15 seconds).
pub(crate) const DEFAULT_DEBOUNCE_SECS: u64 = 15;

/// Parsed CLI options for `kiln-fleet touched`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Options {
    pub(crate) session: Option<String>,
    pub(crate) claim: Option<String>,
    pub(crate) fence: Option<u64>,
    pub(crate) repo: Option<String>,
    pub(crate) files: Vec<String>,
    pub(crate) pinned: Vec<String>,
    pub(crate) debounce_secs: u64,
    pub(crate) server: Option<String>,
}

/// Execution context for [`evaluate`].
#[derive(Clone, Debug)]
pub(crate) struct Context {
    pub(crate) session: Option<String>,
    pub(crate) claim: Option<String>,
    pub(crate) fence: Option<u64>,
    pub(crate) repo: Option<String>,
    pub(crate) files: Vec<String>,
    pub(crate) pinned: Vec<String>,
    pub(crate) debounce_secs: u64,
    pub(crate) cache_path: Option<std::path::PathBuf>,
    pub(crate) now_ms: u64,
}

/// Result of evaluating a `kiln-fleet touched` invocation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Outcome {
    Debounced,
    SkippedNoFiles,
    SkippedNoClaim,
    Reported(serde_json::Value),
    Error(String),
}

/// Parse `kiln-fleet touched` CLI flags.
pub(crate) fn parse_options(arguments: &[String]) -> Result<Options, super::super::args::Usage> {
    let mut unique = super::super::args::Flags::new();
    let mut files = Vec::new();
    let mut pinned = Vec::new();
    let mut iter = arguments.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--file" => super::claims::push_non_empty(&mut files, "--file", &mut iter)?,
            "--files" => super::claims::push_csv(&mut files, "--files", &mut iter)?,
            "--pin" => super::claims::push_non_empty(&mut pinned, "--pin", &mut iter)?,
            "--session" | "--claim" | "--fence" | "--repo" | "--debounce-secs" | "--server" => {
                super::super::args::insert_unique_flag(&mut unique, arg, &mut iter)?;
            }
            other => {
                return Err(super::super::args::Usage(format!(
                    "unknown argument {other}"
                )));
            }
        }
    }
    let claim = if unique.contains_key("--claim") {
        Some(super::super::args::identity(&unique, "--claim")?)
    } else {
        None
    };
    let fence = if unique.contains_key("--fence") {
        Some(super::super::args::number(&unique, "--fence")?)
    } else {
        None
    };
    let debounce_secs = if unique.contains_key("--debounce-secs") {
        super::super::args::number(&unique, "--debounce-secs")?
    } else {
        DEFAULT_DEBOUNCE_SECS
    };
    Ok(Options {
        session: unique.get("--session").cloned(),
        claim,
        fence,
        repo: unique.get("--repo").cloned(),
        files,
        pinned,
        debounce_secs,
        server: unique.get("--server").cloned(),
    })
}

/// Locate a live claim `(identity, fence)` for `session` (and optional `repo`) in `GET /v1/claims`.
#[must_use]
pub(crate) fn find_claim_for_session(
    claims_response: &serde_json::Value,
    session: &str,
    repo: Option<&str>,
) -> Option<(String, u64)> {
    let items = claims_response
        .get("claims")
        .and_then(serde_json::Value::as_array)
        .or_else(|| claims_response.as_array())?;
    for item in items {
        let holder_session = item
            .pointer("/holder/session")
            .and_then(serde_json::Value::as_str);
        if holder_session != Some(session) {
            continue;
        }
        if let Some(wanted_repo) = repo {
            let is_matching_scope = item
                .get("scope")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|scope| {
                    scope
                        .split_whitespace()
                        .next()
                        .is_some_and(|target| target.eq_ignore_ascii_case(wanted_repo))
                });
            if !is_matching_scope {
                continue;
            }
        }
        if let (Some(id), Some(fence)) = (
            item.get("identity").and_then(serde_json::Value::as_str),
            item.get("fence").and_then(serde_json::Value::as_u64),
        ) {
            return Some((id.to_owned(), fence));
        }
    }
    None
}

/// HTTP request callback used by [`evaluate`].
pub(crate) type Requester<'a> = &'a mut dyn FnMut(
    &str,
    &str,
    Option<&serde_json::Value>,
) -> Result<(u16, serde_json::Value), String>;

/// Evaluate debounce, resolve active claim, and submit `POST /v1/claims/{id}/touched`.
pub(crate) fn evaluate(ctx: &Context, request: Requester<'_>) -> Outcome {
    let session_label = ctx.session.as_deref().unwrap_or("");
    let mut cache = ctx.cache_path.as_deref().map_or_else(
        || super::cache::SessionState::for_session(session_label),
        |path| super::cache::load_from(path, session_label),
    );
    if cache.is_touch_debounced(ctx.now_ms, ctx.debounce_secs) {
        return Outcome::Debounced;
    }
    if ctx.files.is_empty() && ctx.pinned.is_empty() {
        return Outcome::SkippedNoFiles;
    }
    let Some((claim_id, fence)) = resolve_target_claim(ctx, &cache, request) else {
        return Outcome::SkippedNoClaim;
    };
    let mut body = serde_json::json!({
        "fence": fence,
        "files": ctx.files,
    });
    if !ctx.pinned.is_empty()
        && let Some(obj) = body.as_object_mut()
    {
        obj.insert("pinned".into(), serde_json::json!(ctx.pinned));
    }
    let path = format!("/v1/claims/{claim_id}/touched");
    match request("POST", &path, Some(&body)) {
        Ok((status, value)) if (200..300).contains(&status) => {
            let new_fence = value
                .pointer("/claim/fence")
                .and_then(serde_json::Value::as_u64);
            cache.record_touched(ctx.now_ms, &claim_id, new_fence);
            if let Some(cache_path) = ctx.cache_path.as_deref()
                && super::cache::save_to(cache_path, &cache).is_err()
            {
                // Best-effort debounce timestamp persistence.
            }
            Outcome::Reported(value)
        }
        Ok((status, value)) => Outcome::Error(format!("{path} returned {status}: {value}")),
        Err(err) => Outcome::Error(err),
    }
}

fn resolve_target_claim(
    ctx: &Context,
    cache: &super::cache::SessionState,
    request: Requester<'_>,
) -> Option<(String, u64)> {
    if let (Some(id), Some(fence)) = (ctx.claim.as_ref(), ctx.fence) {
        return Some((id.clone(), fence));
    }
    if let Some((cached_id, cached_fence)) = cache.active_claim_for(ctx.repo.as_deref(), ctx.now_ms)
        && ctx
            .claim
            .as_deref()
            .is_none_or(|wanted| wanted == cached_id)
    {
        return Some((cached_id, ctx.fence.unwrap_or(cached_fence)));
    }
    let session = ctx.session.as_deref()?;
    let Ok((status, value)) = request("GET", "/v1/claims", None) else {
        return None;
    };
    if !(200..300).contains(&status) {
        return None;
    }
    let (id, fence) = find_claim_for_session(&value, session, ctx.repo.as_deref())?;
    if ctx.claim.as_deref().is_some_and(|wanted| wanted != id) {
        return None;
    }
    Some((id, ctx.fence.unwrap_or(fence)))
}

/// Execute `kiln-fleet touched`.
pub(crate) fn handle(rest: &[String]) -> Result<i32, super::super::args::Usage> {
    let opts = parse_options(rest)?;
    let session = super::hook::resolve_session(opts.session.as_deref());
    let cwd = super::vcs::working_dir();
    let repo_root = super::vcs::find_repo_root(&cwd).unwrap_or(cwd);
    let files = if opts.files.is_empty() {
        super::vcs::collect_diff_files(&repo_root).unwrap_or_default()
    } else {
        opts.files
    };
    let repo = opts
        .repo
        .or_else(|| super::vcs::detect_repo_slug(&repo_root));
    let cache_path = session
        .as_deref()
        .and_then(|sess| super::cache::default_dir().map(|dir| super::cache::path_in(&dir, sess)));
    let ctx = Context {
        session,
        claim: opts.claim,
        fence: opts.fence,
        repo,
        files,
        pinned: opts.pinned,
        debounce_secs: opts.debounce_secs,
        cache_path,
        now_ms: crate::runtime::now_epoch_ms(),
    };
    let mut client: Option<crate::client::ApiClient> = None;
    let outcome = evaluate(&ctx, &mut |method, path, body| {
        resolve_or_reuse(&mut client, opts.server.as_deref())?.request(method, path, body)
    });
    Ok(emit_outcome(outcome))
}

fn resolve_or_reuse<'a>(
    slot: &'a mut Option<crate::client::ApiClient>,
    server: Option<&str>,
) -> Result<&'a crate::client::ApiClient, String> {
    if slot.is_none() {
        let client = super::super::transport::resolve_client(server)
            .map_err(|super::super::args::Usage(msg)| msg)?;
        *slot = Some(client);
    }
    slot.as_ref()
        .ok_or_else(|| "failed to initialize fleet client".to_owned())
}

fn emit_outcome(outcome: Outcome) -> i32 {
    match outcome {
        Outcome::Debounced | Outcome::SkippedNoFiles | Outcome::SkippedNoClaim => {
            super::super::EXIT_OK
        }
        Outcome::Reported(value) => {
            println!("{value}");
            super::super::EXIT_OK
        }
        Outcome::Error(err) => {
            super::super::transport::refused(&serde_json::json!({ "error": err }))
        }
    }
}
