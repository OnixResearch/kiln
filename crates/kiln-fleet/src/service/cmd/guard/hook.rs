//! `kiln-fleet guard <file>` PreToolUse edit guard.

use std::io::Write as _;

/// Exit code returned by `kiln-fleet guard` on a real 409 claim conflict.
pub(crate) const EXIT_CONFLICT: i32 = 2;
const DEFAULT_TOOL: &str = "kiln-guard";
const DEFAULT_PURPOSE: &str = "harness pre-edit guard";
const SESSION_ENV_VARS: [&str; 5] = [
    "KILN_SESSION",
    "CLAUDE_SESSION_ID",
    "OMP_SESSION_ID",
    "CODEX_SESSION_ID",
    "SWARM_SESSION",
];

/// Parsed CLI options for `kiln-fleet guard`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Options {
    pub(crate) file: String,
    pub(crate) session: Option<String>,
    pub(crate) tool: Option<String>,
    pub(crate) repo: Option<String>,
    pub(crate) purpose: Option<String>,
    pub(crate) server: Option<String>,
}

/// Resolved execution context for [`evaluate`].
#[derive(Clone, Debug)]
pub(crate) struct Context {
    pub(crate) repo_root: std::path::PathBuf,
    pub(crate) rel_path: String,
    pub(crate) repo: String,
    pub(crate) session: String,
    pub(crate) tool: String,
    pub(crate) purpose: String,
    pub(crate) cache_path: Option<std::path::PathBuf>,
    pub(crate) now_ms: u64,
}

/// Result of evaluating a PreToolUse check.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Outcome {
    AllowFastPath,
    AllowClaimed,
    Conflict(String),
    TransportError(String),
}

/// Parse `kiln-fleet guard <file> [--session ID] [--tool T] [--repo O/R] [--purpose TEXT] [--server URL]`.
pub(crate) fn parse_options(arguments: &[String]) -> Result<Options, super::super::args::Usage> {
    let mut file: Option<String> = None;
    let mut flags = super::super::args::Flags::new();
    let mut iter = arguments.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--session" | "--tool" | "--repo" | "--purpose" | "--server" => {
                super::super::args::insert_unique_flag(&mut flags, arg, &mut iter)?;
            }
            other if other.starts_with("--") => {
                return Err(super::super::args::Usage(format!(
                    "unknown argument {other}"
                )));
            }
            positional => {
                if file.is_some() {
                    return Err(super::super::args::Usage(
                        "guard takes exactly one <file> argument".to_owned(),
                    ));
                }
                file = Some(positional.to_owned());
            }
        }
    }
    let file =
        file.ok_or_else(|| super::super::args::Usage("guard requires a <file> path".to_owned()))?;
    Ok(Options {
        file,
        session: flags.get("--session").cloned(),
        tool: flags.get("--tool").cloned(),
        repo: flags.get("--repo").cloned(),
        purpose: flags.get("--purpose").cloned(),
        server: flags.get("--server").cloned(),
    })
}

/// Resolve session id from CLI flag or known harness environment variables.
#[must_use]
pub(crate) fn resolve_session(explicit: Option<&str>) -> Option<String> {
    if let Some(value) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(value.to_owned());
    }
    for key in SESSION_ENV_VARS {
        if let Some(value) = crate::runtime::env_var(key) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

/// Resolve holder tool from CLI flag, `KILN_TOOL`, or default label.
#[must_use]
pub(crate) fn resolve_tool(explicit: Option<&str>) -> String {
    if let Some(value) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return value.to_owned();
    }
    if let Some(value) = crate::runtime::env_var("KILN_TOOL") {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    DEFAULT_TOOL.to_owned()
}

/// Callback issuing `POST /v1/claims` for [`evaluate`].
pub(crate) type ClaimRequester<'a> =
    &'a mut dyn FnMut(&serde_json::Value) -> Result<(u16, serde_json::Value), String>;

/// Evaluate the PreToolUse check against manifest, local cache, and injected claim requester.
pub(crate) fn evaluate(ctx: &Context, request_claim: ClaimRequester<'_>) -> Outcome {
    let unit = match super::units::resolve_unit(&ctx.repo_root, &ctx.rel_path) {
        super::units::UnitResolution::ExemptGenerated
        | super::units::UnitResolution::ExemptSharedAppend => {
            return Outcome::AllowFastPath;
        }
        super::units::UnitResolution::Unit(resolved) => resolved,
    };
    let mut cache = ctx.cache_path.as_deref().map_or_else(
        || super::cache::SessionState::for_session(&ctx.session),
        |path| super::cache::load_from(path, &ctx.session),
    );
    if cache.has_live_unit(&ctx.repo, &unit, ctx.now_ms) {
        return Outcome::AllowFastPath;
    }
    let body = serde_json::json!({
        "scope": format!("{} {unit}", ctx.repo),
        "tool": ctx.tool,
        "session": ctx.session,
        "purpose": ctx.purpose,
    });
    match request_claim(&body) {
        Ok((status, value)) if (200..300).contains(&status) => {
            record_claim_in_cache(&mut cache, ctx, &unit, &value);
            Outcome::AllowClaimed
        }
        Ok((409, value)) => Outcome::Conflict(super::format_conflict_409(&ctx.repo, &unit, &value)),
        Ok((status, value)) => {
            Outcome::TransportError(format!("POST /v1/claims returned {status}: {value}"))
        }
        Err(err) => Outcome::TransportError(err),
    }
}

fn record_claim_in_cache(
    cache: &mut super::cache::SessionState,
    ctx: &Context,
    unit: &str,
    response: &serde_json::Value,
) {
    let claim_id = response
        .pointer("/claim/identity")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let fence = response
        .pointer("/claim/fence")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let expires_ms = response
        .pointer("/claim/expires_ms")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    cache.prune_stale(ctx.now_ms);
    cache.record_unit(super::cache::CachedUnit {
        repo: ctx.repo.clone(),
        unit: unit.to_owned(),
        claim_id,
        fence,
        cached_at_ms: ctx.now_ms,
        expires_ms,
    });
    if let Some(path) = ctx.cache_path.as_deref()
        && super::cache::save_to(path, cache).is_err()
    {
        // Cache persistence is best-effort; claim already succeeded.
    }
}

/// Execute `kiln-fleet guard`.
pub(crate) fn handle(rest: &[String]) -> Result<i32, super::super::args::Usage> {
    let opts = parse_options(rest)?;
    let session = resolve_session(opts.session.as_deref()).ok_or_else(|| {
        super::super::args::Usage("--session (or KILN_SESSION env) is required for guard".into())
    })?;
    let cwd = super::vcs::working_dir();
    let (repo_root, rel_path) =
        super::vcs::resolve_file_in_repo(std::path::Path::new(&opts.file), &cwd).ok_or_else(
            || {
                super::super::args::Usage(format!(
                    "could not resolve `{}` inside a repository",
                    opts.file
                ))
            },
        )?;
    let repo = opts
        .repo
        .or_else(|| super::vcs::detect_repo_slug(&repo_root))
        .ok_or_else(|| {
            super::super::args::Usage(
                "could not infer --repo <owner>/<repo> from git remote".to_owned(),
            )
        })?;
    let cache_path = super::cache::default_dir().map(|dir| super::cache::path_in(&dir, &session));
    let ctx = Context {
        repo_root,
        rel_path,
        repo,
        session,
        tool: resolve_tool(opts.tool.as_deref()),
        purpose: opts.purpose.unwrap_or_else(|| DEFAULT_PURPOSE.to_owned()),
        cache_path,
        now_ms: crate::runtime::now_epoch_ms(),
    };
    let mut client: Option<crate::client::ApiClient> = None;
    let outcome = evaluate(&ctx, &mut |body| {
        let api = match client.as_ref() {
            Some(existing) => existing,
            None => {
                let resolved = super::super::transport::resolve_client(opts.server.as_deref())
                    .map_err(|super::super::args::Usage(msg)| msg)?;
                client.insert(resolved)
            }
        };
        api.request("POST", "/v1/claims", Some(body))
    });
    Ok(emit_outcome(outcome))
}

fn emit_outcome(outcome: Outcome) -> i32 {
    match outcome {
        Outcome::AllowFastPath | Outcome::AllowClaimed => super::super::EXIT_OK,
        Outcome::Conflict(message) => {
            let mut stderr = std::io::stderr().lock();
            if writeln!(stderr, "{message}").is_err() {
                return EXIT_CONFLICT;
            }
            EXIT_CONFLICT
        }
        Outcome::TransportError(error) => {
            super::super::transport::refused(&serde_json::json!({ "error": error }))
        }
    }
}
