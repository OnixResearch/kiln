//! Live Mantle build provider CLI (`kiln mantle doctor|build`).
//!
//! Pure core parses arguments, resolves default store/state roots, constructs
//! canonical `BuildEffectPlan` / `MantleProfile` values, and renders reports.
//! The thin imperative shell hashes admitted files, invokes `MantleAdapter`
//! (`BuildPort::dispatch`) or `mantle doctor`, and prints structured output.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use bounded_exec::{
    CommandSpec, Disposition, EnvironmentMode, ExecutionLimits, Input, OutcomePolicy, RunRequest,
    TerminationScope, run as run_bounded,
};
use kiln_adapter_mantle::{
    BoundedMantleRuntime, DirectLanIrohPeer, MAX_CAS_JSON_OUTPUT_BYTES, MantleAdapter,
    MantleAdapterLimits, MantleCasPullStoreRequest, MantleCasPushStoreRequest,
    MantleCasStoreOptions, MantleProfile, MantleRuntime, MantleRuntimeBinding,
    MantleStoreAddPathRequest, mantle_cas_pull_store, mantle_cas_push_store, mantle_store_add_path,
};
use kiln_ci_core::build::{
    BuildCacheKind, BuildEffectPlan, BuildEvaluationObservation, BuildEvaluationOutcome,
};
use kiln_provider_api::BuildPort;
use kiln_types::{
    Alias, AttemptId, CandidateId, ContentId, EffectId, PipelineRevisionId, ProviderProfileId,
};

pub(crate) const DEFAULT_STORE_PATH: &str = "/var/lib/kiln-mantle/store";
pub(crate) const DEFAULT_STATE_PATH: &str = "/var/lib/kiln-mantle/state";
pub(crate) const DEFAULT_STORE_PREFIX: &str = "/mantle/store";
pub(crate) const STORE_IDENTITY_FILENAME: &str = "kiln-store-identity.json";
const DEFAULT_REVISION_LABEL: &str = "operator-host";
const PROFILE_ID: &str = "kiln-mantle-host-v1";
const POLICY_DOMAIN: &str = "kiln.mantle.host-policy.v1";
const BUILDER_DOMAIN: &str = "kiln.mantle.host-builder.v1";
const WORKER_DOMAIN: &str = "kiln.mantle.host-worker.v1";
const IDEMPOTENCY_DOMAIN: &str = "kiln.mantle.host-idempotency.v1";
const PLATFORM_LINUX_X86_64: &str = "x86_64-linux";
const DOCTOR_TIMEOUT_MS: u64 = 30_000;
const BUILD_TIMEOUT_MS: u64 = 300_000;
const POLL_INTERVAL_MS: u64 = 10;
const TEARDOWN_TIMEOUT_MS: u64 = 1_000;
const MAX_REPORT_BYTES: usize = 8 * 1024 * 1024;
const MAX_STDERR_BYTES: usize = 1024 * 1024;
const MAX_LOG_BYTES: usize = 4 * 1024 * 1024;
const MAX_EXECUTABLE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_PLAN_BYTES: u64 = 16 * 1024 * 1024;
const MAX_STORE_IDENTITY_BYTES: u64 = 64 * 1024;

const EXIT_OK: i32 = 0;
const EXIT_FAILURE: i32 = 1;
const EXIT_USAGE: i32 = 2;

pub(crate) const USAGE: &str = "\
usage: kiln mantle <doctor|build|cas-push-store|cas-pull-store|add-path|pkgs> [options]

subcommands:
  doctor [--mantle PATH] [--bwrap PATH] [--store DIR] [--state-dir DIR] [--json]
      run Mantle host preflight checks against the configured store and state directories
  build --plan PATH [--mantle PATH] [--bwrap PATH] [--store DIR] [--state-dir DIR]
        [--store-prefix DIR] [--product NAME]... [--json]
      execute a sandboxed Mantle build through kiln-adapter-mantle (BuildPort::dispatch)
      with exact BLAKE3 runtime verification and BuildEvaluationObservation admission
  cas-push-store --to iroh://<64-hex>@<rfc1918>[:<port>] [--mantle PATH] [--store DIR]
                 [--state-dir DIR] [--store-prefix DIR] [--nix-compat] [--trust-unsigned]
                 [--json] <STORE_PATH>...
      push verified store closures over direct-LAN Iroh (/onix/mantle-cas/1)
  cas-pull-store --from iroh://<64-hex>@<rfc1918>[:<port>] --object <64-hex>
                 [--mantle PATH] [--store DIR] [--state-dir DIR] [--store-prefix DIR]
                 [--nix-compat] [--trusted-public-key NAME:BASE64]... [--trust-unsigned]
                 [--no-materialize] [--json]
      pull and import a BLAKE3-verified store closure over direct-LAN Iroh (/onix/mantle-cas/1)
  add-path --name NAME [--export] [--mantle PATH] [--store DIR] [--state-dir DIR]
           [--store-prefix DIR] [--nix-compat] [--json] <PATH>
      ingest a local path into the Mantle store natively (zero nix store add-path)
  pkgs <status|validate|generate|verify|plan|prepare-sources|build> [options]
      validate, generate, verify, plan, and build Mantlepkgs catalogs targeting /mantle/store";

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Action {
    Help,
    Doctor(DoctorOptions),
    Build(BuildOptions),
    CasPushStore(CasPushStoreOptions),
    CasPullStore(CasPullStoreOptions),
    AddPath(AddPathOptions),
    Pkgs(crate::mantlepkgs_cmd::PkgsAction),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CasPushStoreOptions {
    pub(crate) to: String,
    pub(crate) store_paths: Vec<String>,
    pub(crate) mantle: Option<PathBuf>,
    pub(crate) store: Option<PathBuf>,
    pub(crate) state_dir: Option<PathBuf>,
    pub(crate) store_prefix: Option<String>,
    pub(crate) nix_compat: bool,
    pub(crate) trust_unsigned: bool,
    pub(crate) is_json: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CasPullStoreOptions {
    pub(crate) from: String,
    pub(crate) object_blake3: String,
    pub(crate) mantle: Option<PathBuf>,
    pub(crate) store: Option<PathBuf>,
    pub(crate) state_dir: Option<PathBuf>,
    pub(crate) store_prefix: Option<String>,
    pub(crate) nix_compat: bool,
    pub(crate) trusted_public_keys: Vec<String>,
    pub(crate) trust_unsigned: bool,
    pub(crate) no_materialize: bool,
    pub(crate) is_json: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct AddPathOptions {
    pub(crate) name: String,
    pub(crate) source_path: PathBuf,
    pub(crate) export: bool,
    pub(crate) mantle: Option<PathBuf>,
    pub(crate) store: Option<PathBuf>,
    pub(crate) state_dir: Option<PathBuf>,
    pub(crate) store_prefix: Option<String>,
    pub(crate) nix_compat: bool,
    pub(crate) is_json: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DoctorOptions {
    pub(crate) mantle: Option<PathBuf>,
    pub(crate) bwrap: Option<PathBuf>,
    pub(crate) store: Option<PathBuf>,
    pub(crate) state_dir: Option<PathBuf>,
    pub(crate) is_json: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct BuildOptions {
    pub(crate) plan: PathBuf,
    pub(crate) mantle: Option<PathBuf>,
    pub(crate) bwrap: Option<PathBuf>,
    pub(crate) store: Option<PathBuf>,
    pub(crate) state_dir: Option<PathBuf>,
    pub(crate) store_prefix: PathBuf,
    pub(crate) products: Vec<String>,
    pub(crate) is_json: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ParseError {
    Usage(String),
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
struct StoreIdentityDocument<'a> {
    schema: &'static str,
    store_path: &'a str,
    store_prefix: &'a str,
    state_path: &'a str,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub(crate) struct BuildSummary {
    pub(crate) schema: &'static str,
    pub(crate) outcome: &'static str,
    pub(crate) cache: &'static str,
    pub(crate) executable_path: String,
    pub(crate) executable_identity: String,
    pub(crate) plan_path: String,
    pub(crate) plan_identity: String,
    pub(crate) receipt_identity: Option<String>,
    pub(crate) product_count: usize,
    pub(crate) products: Vec<ProductSummary>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub(crate) struct ProductSummary {
    pub(crate) name: String,
    pub(crate) artifact_identity: String,
    pub(crate) store_identity: String,
    pub(crate) nar_sha256: Option<String>,
    pub(crate) nar_size: Option<u64>,
}

/// Pure argument parser for `kiln mantle`.
pub(crate) fn parse_args(arguments: impl Iterator<Item = String>) -> Result<Action, ParseError> {
    let mut iter = arguments.peekable();
    let Some(subcommand) = iter.next() else {
        return Err(ParseError::Usage(USAGE.to_owned()));
    };
    match subcommand.as_str() {
        "--help" | "-h" | "help" => {
            if iter.next().is_some() {
                return Err(ParseError::Usage(USAGE.to_owned()));
            }
            Ok(Action::Help)
        }
        "doctor" => parse_doctor_args(iter),
        "build" => parse_build_args(iter),
        "cas-push-store" => parse_cas_push_store_args(iter),
        "cas-pull-store" => parse_cas_pull_store_args(iter),
        "add-path" => parse_add_path_args(iter),
        "pkgs" => crate::mantlepkgs_cmd::parse_pkgs_args(iter)
            .map(Action::Pkgs)
            .map_err(ParseError::Usage),
        _ => Err(ParseError::Usage(USAGE.to_owned())),
    }
}

fn parse_doctor_args(mut iter: impl Iterator<Item = String>) -> Result<Action, ParseError> {
    let mut options = DoctorOptions {
        mantle: None,
        bwrap: None,
        store: None,
        state_dir: None,
        is_json: false,
    };
    while let Some(flag) = iter.next() {
        match flag.as_str() {
            "--help" | "-h" => return Ok(Action::Help),
            "--mantle" => set_once(&mut options.mantle, next_value(&mut iter)?)?,
            "--bwrap" => set_once(&mut options.bwrap, next_value(&mut iter)?)?,
            "--store" => set_once(&mut options.store, next_value(&mut iter)?)?,
            "--state-dir" => set_once(&mut options.state_dir, next_value(&mut iter)?)?,
            "--json" => {
                if options.is_json {
                    return Err(ParseError::Usage(USAGE.to_owned()));
                }
                options.is_json = true;
            }
            _ => return Err(ParseError::Usage(USAGE.to_owned())),
        }
    }
    Ok(Action::Doctor(options))
}

fn parse_build_args(mut iter: impl Iterator<Item = String>) -> Result<Action, ParseError> {
    let mut plan: Option<PathBuf> = None;
    let mut mantle: Option<PathBuf> = None;
    let mut bwrap: Option<PathBuf> = None;
    let mut store: Option<PathBuf> = None;
    let mut state_dir: Option<PathBuf> = None;
    let mut store_prefix: Option<PathBuf> = None;
    let mut products: Vec<String> = Vec::new();
    let mut is_json = false;

    while let Some(flag) = iter.next() {
        match flag.as_str() {
            "--help" | "-h" => return Ok(Action::Help),
            "--plan" => set_once(&mut plan, next_value(&mut iter)?)?,
            "--mantle" => set_once(&mut mantle, next_value(&mut iter)?)?,
            "--bwrap" => set_once(&mut bwrap, next_value(&mut iter)?)?,
            "--store" => set_once(&mut store, next_value(&mut iter)?)?,
            "--state-dir" => set_once(&mut state_dir, next_value(&mut iter)?)?,
            "--store-prefix" => set_once(&mut store_prefix, next_value(&mut iter)?)?,
            "--product" => {
                let value = next_value(&mut iter)?;
                products.push(value);
            }
            "--json" => {
                if is_json {
                    return Err(ParseError::Usage(USAGE.to_owned()));
                }
                is_json = true;
            }
            _ => return Err(ParseError::Usage(USAGE.to_owned())),
        }
    }

    let Some(plan) = plan else {
        return Err(ParseError::Usage(USAGE.to_owned()));
    };
    if products.is_empty() {
        products.push("out".to_owned());
    }
    Ok(Action::Build(BuildOptions {
        plan,
        mantle,
        bwrap,
        store,
        state_dir,
        store_prefix: store_prefix.unwrap_or_else(|| PathBuf::from(DEFAULT_STORE_PREFIX)),
        products,
        is_json,
    }))
}

fn parse_cas_push_store_args(mut iter: impl Iterator<Item = String>) -> Result<Action, ParseError> {
    let mut to: Option<String> = None;
    let mut mantle: Option<PathBuf> = None;
    let mut store: Option<PathBuf> = None;
    let mut state_dir: Option<PathBuf> = None;
    let mut store_prefix: Option<String> = None;
    let mut nix_compat = false;
    let mut trust_unsigned = false;
    let mut is_json = false;
    let mut store_paths: Vec<String> = Vec::new();
    let mut positional_only = false;

    while let Some(arg) = iter.next() {
        if !positional_only && arg == "--" {
            positional_only = true;
            continue;
        }
        if !positional_only && arg.starts_with('-') {
            match arg.as_str() {
                "--help" | "-h" => return Ok(Action::Help),
                "--to" => set_once(&mut to, next_value(&mut iter)?)?,
                "--mantle" => set_once(&mut mantle, next_value(&mut iter)?)?,
                "--store" => set_once(&mut store, next_value(&mut iter)?)?,
                "--state-dir" => set_once(&mut state_dir, next_value(&mut iter)?)?,
                "--store-prefix" => set_once(&mut store_prefix, next_value(&mut iter)?)?,
                "--nix-compat" => set_flag_once(&mut nix_compat)?,
                "--trust-unsigned" => set_flag_once(&mut trust_unsigned)?,
                "--json" => set_flag_once(&mut is_json)?,
                _ => return Err(ParseError::Usage(USAGE.to_owned())),
            }
        } else {
            store_paths.push(arg);
        }
    }

    let Some(to) = to else {
        return Err(ParseError::Usage(USAGE.to_owned()));
    };
    if store_paths.is_empty() {
        return Err(ParseError::Usage(USAGE.to_owned()));
    }
    Ok(Action::CasPushStore(CasPushStoreOptions {
        to,
        store_paths,
        mantle,
        store,
        state_dir,
        store_prefix,
        nix_compat,
        trust_unsigned,
        is_json,
    }))
}

fn parse_cas_pull_store_args(mut iter: impl Iterator<Item = String>) -> Result<Action, ParseError> {
    let mut from: Option<String> = None;
    let mut object_blake3: Option<String> = None;
    let mut mantle: Option<PathBuf> = None;
    let mut store: Option<PathBuf> = None;
    let mut state_dir: Option<PathBuf> = None;
    let mut store_prefix: Option<String> = None;
    let mut nix_compat = false;
    let mut trusted_public_keys: Vec<String> = Vec::new();
    let mut trust_unsigned = false;
    let mut no_materialize = false;
    let mut is_json = false;

    while let Some(flag) = iter.next() {
        match flag.as_str() {
            "--help" | "-h" => return Ok(Action::Help),
            "--from" => set_once(&mut from, next_value(&mut iter)?)?,
            "--object" => set_once(&mut object_blake3, next_value(&mut iter)?)?,
            "--mantle" => set_once(&mut mantle, next_value(&mut iter)?)?,
            "--store" => set_once(&mut store, next_value(&mut iter)?)?,
            "--state-dir" => set_once(&mut state_dir, next_value(&mut iter)?)?,
            "--store-prefix" => set_once(&mut store_prefix, next_value(&mut iter)?)?,
            "--nix-compat" => set_flag_once(&mut nix_compat)?,
            "--trusted-public-key" | "--trusted-public-keys" => {
                trusted_public_keys.push(next_value(&mut iter)?);
            }
            "--trust-unsigned" => set_flag_once(&mut trust_unsigned)?,
            "--no-materialize" => set_flag_once(&mut no_materialize)?,
            "--json" => set_flag_once(&mut is_json)?,
            _ => return Err(ParseError::Usage(USAGE.to_owned())),
        }
    }

    let (Some(from), Some(object_blake3)) = (from, object_blake3) else {
        return Err(ParseError::Usage(USAGE.to_owned()));
    };
    Ok(Action::CasPullStore(CasPullStoreOptions {
        from,
        object_blake3,
        mantle,
        store,
        state_dir,
        store_prefix,
        nix_compat,
        trusted_public_keys,
        trust_unsigned,
        no_materialize,
        is_json,
    }))
}

fn parse_add_path_args(mut iter: impl Iterator<Item = String>) -> Result<Action, ParseError> {
    let mut name: Option<String> = None;
    let mut source_path: Option<PathBuf> = None;
    let mut export = false;
    let mut mantle: Option<PathBuf> = None;
    let mut store: Option<PathBuf> = None;
    let mut state_dir: Option<PathBuf> = None;
    let mut store_prefix: Option<String> = None;
    let mut nix_compat = false;
    let mut is_json = false;
    let mut positional_only = false;

    while let Some(arg) = iter.next() {
        if !positional_only && arg == "--" {
            positional_only = true;
            continue;
        }
        if !positional_only && arg.starts_with('-') {
            match arg.as_str() {
                "--help" | "-h" => return Ok(Action::Help),
                "--name" => set_once(&mut name, next_value(&mut iter)?)?,
                "--export" => set_flag_once(&mut export)?,
                "--mantle" => set_once(&mut mantle, next_value(&mut iter)?)?,
                "--store" => set_once(&mut store, next_value(&mut iter)?)?,
                "--state-dir" => set_once(&mut state_dir, next_value(&mut iter)?)?,
                "--store-prefix" => set_once(&mut store_prefix, next_value(&mut iter)?)?,
                "--nix-compat" => set_flag_once(&mut nix_compat)?,
                "--json" => set_flag_once(&mut is_json)?,
                _ => return Err(ParseError::Usage(USAGE.to_owned())),
            }
        } else {
            set_once(&mut source_path, arg)?;
        }
    }

    let (Some(name), Some(source_path)) = (name, source_path) else {
        return Err(ParseError::Usage(USAGE.to_owned()));
    };
    Ok(Action::AddPath(AddPathOptions {
        name,
        source_path,
        export,
        mantle,
        store,
        state_dir,
        store_prefix,
        nix_compat,
        is_json,
    }))
}

fn next_value(iter: &mut impl Iterator<Item = String>) -> Result<String, ParseError> {
    crate::init::next_non_flag_value(iter).ok_or_else(|| ParseError::Usage(USAGE.to_owned()))
}

fn set_once<T: From<String>>(slot: &mut Option<T>, value: String) -> Result<(), ParseError> {
    crate::init::set_option_once(slot, T::from(value), || ParseError::Usage(USAGE.to_owned()))
}

fn set_flag_once(slot: &mut bool) -> Result<(), ParseError> {
    if *slot {
        return Err(ParseError::Usage(USAGE.to_owned()));
    }
    *slot = true;
    Ok(())
}

/// Pure store/state path resolution: CLI flag > env snapshot > system default.
pub(crate) fn resolve_store_and_state(
    flag_store: Option<&Path>,
    flag_state: Option<&Path>,
    context: &crate::runtime::ProcessContext,
) -> (PathBuf, PathBuf) {
    let store = flag_store
        .map(Path::to_path_buf)
        .or_else(|| context.mantle_store.clone())
        .unwrap_or_else(|| PathBuf::from(DEFAULT_STORE_PATH));
    let state = flag_state
        .map(Path::to_path_buf)
        .or_else(|| context.mantle_state.clone())
        .unwrap_or_else(|| PathBuf::from(DEFAULT_STATE_PATH));
    (store, state)
}

/// Pure canonical store identity payload hashed by `verify_runtime`.
pub(crate) fn canonical_store_identity_bytes(
    store_path: &Path,
    store_prefix: &Path,
    state_path: &Path,
) -> Result<Vec<u8>, String> {
    let doc = StoreIdentityDocument {
        schema: "kiln.mantle-store-identity.v1",
        store_path: store_path
            .to_str()
            .ok_or_else(|| "store path must be valid UTF-8".to_owned())?,
        store_prefix: store_prefix
            .to_str()
            .ok_or_else(|| "store prefix must be valid UTF-8".to_owned())?,
        state_path: state_path
            .to_str()
            .ok_or_else(|| "state path must be valid UTF-8".to_owned())?,
    };
    serde_json::to_vec(&doc).map_err(|error| format!("store identity encode failed: {error}"))
}

/// Pure default limits for live host Mantle builds.
pub(crate) const fn default_live_limits() -> MantleAdapterLimits {
    MantleAdapterLimits {
        max_result_bytes: MAX_REPORT_BYTES,
        max_stderr_bytes: MAX_STDERR_BYTES,
        max_log_bytes: MAX_LOG_BYTES,
        max_executable_bytes: MAX_EXECUTABLE_BYTES,
        max_plan_bytes: MAX_PLAN_BYTES,
        max_store_identity_bytes: MAX_STORE_IDENTITY_BYTES,
        timeout_milliseconds: BUILD_TIMEOUT_MS,
        poll_interval_milliseconds: POLL_INTERVAL_MS,
        teardown_timeout_milliseconds: TEARDOWN_TIMEOUT_MS,
        ..MantleAdapterLimits::host_defaults()
    }
}

/// Pure summary projection of an admitted `BuildEvaluationObservation`.
pub(crate) fn summarize_observation(
    profile: &MantleProfile,
    observation: &BuildEvaluationObservation,
) -> BuildSummary {
    let outcome = match observation.outcome {
        BuildEvaluationOutcome::Success => "success",
        BuildEvaluationOutcome::Failed => "failed",
        BuildEvaluationOutcome::Cancelled => "cancelled",
        BuildEvaluationOutcome::TimedOut => "timed_out",
        BuildEvaluationOutcome::ProviderError => "provider_error",
        BuildEvaluationOutcome::Unknown => "unknown",
    };
    let cache = match observation.cache_kind {
        BuildCacheKind::None => "miss",
        BuildCacheKind::Local => "local_hit",
        BuildCacheKind::Substitution => "substitution_hit",
    };
    let products = observation
        .products
        .iter()
        .map(|product| ProductSummary {
            name: product.name.as_str().to_owned(),
            artifact_identity: product.artifact_identity.as_str().to_owned(),
            store_identity: product.store_identity.as_str().to_owned(),
            nar_sha256: product.store.as_ref().map(|store| store.nar_sha256.clone()),
            nar_size: product.store.as_ref().map(|store| store.nar_size),
        })
        .collect::<Vec<_>>();
    BuildSummary {
        schema: "kiln.mantle-build-summary.v1",
        outcome,
        cache,
        executable_path: profile.runtime.executable_path.display().to_string(),
        executable_identity: profile.runtime.executable_identity.as_str().to_owned(),
        plan_path: profile.runtime.plan_path.display().to_string(),
        plan_identity: profile.runtime.plan_identity.as_str().to_owned(),
        receipt_identity: observation
            .receipt_identity
            .as_ref()
            .map(|id| id.as_str().to_owned()),
        product_count: products.len(),
        products,
    }
}

/// Pure text renderer for `kiln mantle build`.
pub(crate) fn render_build_text(summary: &BuildSummary) -> String {
    let mut lines = vec![
        format!("outcome: {}", summary.outcome),
        format!("cache: {}", summary.cache),
        format!(
            "executable: {} (b3:{})",
            summary.executable_path, summary.executable_identity
        ),
        format!("plan: {} (b3:{})", summary.plan_path, summary.plan_identity),
    ];
    if let Some(receipt) = &summary.receipt_identity {
        lines.push(format!("receipt: b3:{receipt}"));
    }
    for product in &summary.products {
        let nar_note = match (&product.nar_sha256, product.nar_size) {
            (Some(sha), Some(size)) => format!(" nar_sha256={sha} nar_size={size}"),
            _ => String::new(),
        };
        lines.push(format!(
            "product {}: artifact=b3:{} store=b3:{}{}",
            product.name, product.artifact_identity, product.store_identity, nar_note
        ));
    }
    lines.join("\n")
}

fn domain_content_id(domain: &str, payload: &str) -> Result<ContentId, String> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(domain.as_bytes());
    hasher.update(&[0]);
    hasher.update(payload.as_bytes());
    ContentId::from_blake3_hex(hasher.finalize().to_hex().as_str())
        .map_err(|error| format!("{error:?}"))
}

fn resolve_absolute_path(
    path: &Path,
    context: &crate::runtime::ProcessContext,
) -> Result<PathBuf, String> {
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    let cwd = context.current_dir().map_err(str::to_owned)?;
    Ok(cwd.join(path))
}

fn resolve_tool(
    explicit: Option<&Path>,
    name: &str,
    context: &crate::runtime::ProcessContext,
) -> Result<PathBuf, String> {
    if let Some(path) = explicit {
        return resolve_absolute_path(path, context);
    }
    context
        .find_executable_on_path(name)
        .ok_or_else(|| format!("{name} executable not found on PATH; pass --{name} PATH"))
}

/// Imperative shell entry point for `kiln mantle`.
pub(crate) fn run(
    arguments: impl Iterator<Item = String>,
    context: &crate::runtime::ProcessContext,
) -> i32 {
    let action = match parse_args(arguments) {
        Ok(action) => action,
        Err(ParseError::Usage(usage)) => {
            eprintln!("{usage}");
            return EXIT_USAGE;
        }
    };
    match action {
        Action::Help => {
            println!("{USAGE}");
            EXIT_OK
        }
        Action::Doctor(options) => match run_doctor(&options, context) {
            Ok((output, is_ok)) => {
                println!("{output}");
                if is_ok { EXIT_OK } else { EXIT_FAILURE }
            }
            Err(message) => {
                eprintln!("kiln mantle doctor: {message}");
                EXIT_FAILURE
            }
        },
        Action::Build(options) => match run_build(&options, context) {
            Ok((output, is_ok)) => {
                println!("{output}");
                if is_ok { EXIT_OK } else { EXIT_FAILURE }
            }
            Err(message) => {
                eprintln!("kiln mantle build: {message}");
                EXIT_FAILURE
            }
        },
        Action::CasPushStore(options) => match run_cas_push_store(&options, context) {
            Ok(output) => {
                println!("{output}");
                EXIT_OK
            }
            Err(message) => {
                eprintln!("kiln mantle cas-push-store: {message}");
                EXIT_FAILURE
            }
        },
        Action::CasPullStore(options) => match run_cas_pull_store(&options, context) {
            Ok(output) => {
                println!("{output}");
                EXIT_OK
            }
            Err(message) => {
                eprintln!("kiln mantle cas-pull-store: {message}");
                EXIT_FAILURE
            }
        },
        Action::AddPath(options) => match run_add_path(&options, context) {
            Ok(output) => {
                println!("{output}");
                EXIT_OK
            }
            Err(message) => {
                eprintln!("kiln mantle add-path: {message}");
                EXIT_FAILURE
            }
        },
        Action::Pkgs(pkgs_action) => {
            match crate::mantlepkgs_cmd::run_pkgs_action(&pkgs_action, context) {
                Ok((output, is_ok)) => {
                    println!("{output}");
                    if is_ok { EXIT_OK } else { EXIT_FAILURE }
                }
                Err(message) => {
                    eprintln!("kiln mantle pkgs: {message}");
                    EXIT_FAILURE
                }
            }
        }
    }
}

fn run_doctor(
    options: &DoctorOptions,
    context: &crate::runtime::ProcessContext,
) -> Result<(String, bool), String> {
    let mantle = resolve_tool(options.mantle.as_deref(), "mantle", context)?;
    let bwrap = options
        .bwrap
        .as_deref()
        .map(|path| resolve_absolute_path(path, context))
        .transpose()?
        .or_else(|| context.find_executable_on_path("bwrap"));
    let (store, state) = resolve_store_and_state(
        options.store.as_deref(),
        options.state_dir.as_deref(),
        context,
    );
    let store = resolve_absolute_path(&store, context)?;
    let state = resolve_absolute_path(&state, context)?;

    let mut environment = Vec::new();
    if let Some(bwrap_path) = bwrap {
        environment.push((
            OsString::from("SNIX_BUILD_BWRAP"),
            bwrap_path.into_os_string(),
        ));
    }
    let outcome_policy =
        OutcomePolicy::new(vec![0], true, true).map_err(|error| format!("{error:?}"))?;
    let output = run_bounded(RunRequest {
        command: CommandSpec {
            program: mantle,
            args: vec![
                OsString::from("--json"),
                OsString::from("--store"),
                store.into_os_string(),
                OsString::from("--state-dir"),
                state.into_os_string(),
                OsString::from("doctor"),
            ],
            current_dir: PathBuf::from("/"),
            environment_mode: EnvironmentMode::Clear,
            environment,
            input: Input::Null,
        },
        limits: ExecutionLimits {
            timeout_ms: DOCTOR_TIMEOUT_MS,
            stdin_max_bytes: 1,
            stdout_max_bytes: MAX_REPORT_BYTES,
            stderr_max_bytes: MAX_STDERR_BYTES,
            poll_interval_ms: POLL_INTERVAL_MS,
            teardown_timeout_ms: TEARDOWN_TIMEOUT_MS,
        },
        termination_scope: TerminationScope::ProcessGroup,
        outcome_policy,
    })
    .map_err(|error| format!("failed to run mantle doctor: {error:?}"))?;

    if !matches!(
        output.disposition,
        Disposition::Succeeded | Disposition::ExitFailed
    ) {
        return Err(format!("mantle doctor ended with {:?}", output.disposition));
    }

    let parsed: serde_json::Value = serde_json::from_slice(&output.stdout.bytes)
        .map_err(|error| format!("invalid mantle doctor JSON: {error}"))?;
    let is_ok = parsed
        .get("ok")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
        && output.exit_code == Some(0);

    if options.is_json {
        let rendered = serde_json::to_string_pretty(&parsed)
            .map_err(|error| format!("failed to encode doctor JSON: {error}"))?;
        return Ok((rendered, is_ok));
    }

    let mut lines = Vec::new();
    if let Some(checks) = parsed.get("checks").and_then(serde_json::Value::as_array) {
        for check in checks {
            let id = check
                .get("id")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown");
            let status = check
                .get("status")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown");
            let summary = check
                .get("summary")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            lines.push(format!("[{status}] mantle.{id}: {summary}"));
        }
    }
    lines.push(format!("status: {}", if is_ok { "ok" } else { "failed" }));
    Ok((lines.join("\n"), is_ok))
}

fn run_build(
    options: &BuildOptions,
    context: &crate::runtime::ProcessContext,
) -> Result<(String, bool), String> {
    let mantle = resolve_tool(options.mantle.as_deref(), "mantle", context)?;
    let bwrap = options
        .bwrap
        .as_deref()
        .map(|path| resolve_absolute_path(path, context))
        .transpose()?
        .or_else(|| context.find_executable_on_path("bwrap"));
    let plan_path = resolve_absolute_path(&options.plan, context)?;
    let (store, state) = resolve_store_and_state(
        options.store.as_deref(),
        options.state_dir.as_deref(),
        context,
    );
    let store_path = resolve_absolute_path(&store, context)?;
    let state_path = resolve_absolute_path(&state, context)?;
    let store_prefix = resolve_absolute_path(&options.store_prefix, context)?;

    std::fs::create_dir_all(&store_path)
        .map_err(|error| format!("cannot prepare store dir {}: {error}", store_path.display()))?;
    std::fs::create_dir_all(&state_path)
        .map_err(|error| format!("cannot prepare state dir {}: {error}", state_path.display()))?;

    let store_identity_path = state_path.join(STORE_IDENTITY_FILENAME);
    let identity_bytes = canonical_store_identity_bytes(&store_path, &store_prefix, &state_path)?;
    std::fs::write(&store_identity_path, &identity_bytes).map_err(|error| {
        format!(
            "cannot write store identity {}: {error}",
            store_identity_path.display()
        )
    })?;

    let runtime = BoundedMantleRuntime;
    let limits = default_live_limits();
    let executable_identity = runtime
        .file_identity(&mantle, limits.max_executable_bytes)
        .map_err(|error| format!("cannot hash mantle executable: {error:?}"))?;
    let plan_identity = runtime
        .file_identity(&plan_path, limits.max_plan_bytes)
        .map_err(|error| format!("cannot hash mantle plan: {error:?}"))?;
    let store_identity = runtime
        .file_identity(&store_identity_path, limits.max_store_identity_bytes)
        .map_err(|error| format!("cannot hash store identity: {error:?}"))?;

    let policy_identity = domain_content_id(
        POLICY_DOMAIN,
        &format!(
            "{}:{}:{}",
            store_prefix.display(),
            store_path.display(),
            state_path.display()
        ),
    )?;
    let builder_identity = domain_content_id(BUILDER_DOMAIN, executable_identity.as_str())?;
    let worker_identity = domain_content_id(WORKER_DOMAIN, PROFILE_ID)?;

    let binding = MantleRuntimeBinding {
        executable_path: mantle,
        executable_identity: executable_identity.clone(),
        plan_path: plan_path.clone(),
        plan_identity: plan_identity.clone(),
        policy_identity: policy_identity.clone(),
        store_prefix,
        store_path,
        state_path,
        store_identity_path,
        builder_identity,
        worker_identity,
        store_identity,
        bwrap_executable: bwrap,
    };
    let profile_id = ProviderProfileId::new(PROFILE_ID).map_err(|error| format!("{error:?}"))?;
    let profile =
        MantleProfile::operator_host(profile_id.clone(), DEFAULT_REVISION_LABEL, binding, limits)
            .map_err(|error| format!("invalid mantle profile: {error:?}"))?;

    let required_products = options
        .products
        .iter()
        .map(|name| Alias::new(name.as_str()).map_err(|error| format!("{error:?}")))
        .collect::<Result<Vec<_>, _>>()?;
    let idempotency_key = domain_content_id(
        IDEMPOTENCY_DOMAIN,
        &format!(
            "{}:{}",
            plan_identity.as_str(),
            executable_identity.as_str()
        ),
    )?;
    let effect_plan = BuildEffectPlan {
        effect_id: EffectId::new("kiln-mantle-cli-build").map_err(|error| format!("{error:?}"))?,
        attempt_id: AttemptId::new("attempt-live-1").map_err(|error| format!("{error:?}"))?,
        idempotency_key,
        candidate_id: CandidateId::new("candidate-live").map_err(|error| format!("{error:?}"))?,
        pipeline_revision: PipelineRevisionId::new("mantle-cli-live")
            .map_err(|error| format!("{error:?}"))?,
        plan_identity,
        policy_identity,
        provider_profile: profile_id,
        platform: Alias::new(PLATFORM_LINUX_X86_64).map_err(|error| format!("{error:?}"))?,
        required_products,
        constraints: None,
    };

    let mut adapter = MantleAdapter::new_operator_host(profile.clone(), runtime)
        .map_err(|error| format!("adapter admission failed: {error:?}"))?;
    let observation = adapter
        .dispatch(&effect_plan)
        .map_err(|error| format!("mantle dispatch failed: {error:?}"))?;

    let summary = summarize_observation(&profile, &observation);
    let is_ok = observation.outcome == BuildEvaluationOutcome::Success;
    let rendered = if options.is_json {
        serde_json::to_string_pretty(&summary)
            .map_err(|error| format!("failed to encode build summary: {error}"))?
    } else {
        render_build_text(&summary)
    };
    Ok((rendered, is_ok))
}

fn cas_transfer_limits() -> ExecutionLimits {
    ExecutionLimits {
        timeout_ms: BUILD_TIMEOUT_MS,
        stdin_max_bytes: 1,
        stdout_max_bytes: MAX_CAS_JSON_OUTPUT_BYTES,
        stderr_max_bytes: MAX_STDERR_BYTES,
        poll_interval_ms: POLL_INTERVAL_MS,
        teardown_timeout_ms: TEARDOWN_TIMEOUT_MS,
    }
}

fn resolve_cas_store_options(
    flag_store: Option<&Path>,
    flag_state: Option<&Path>,
    store_prefix: Option<&str>,
    nix_compat: bool,
    context: &crate::runtime::ProcessContext,
) -> Result<MantleCasStoreOptions, String> {
    let store_dir = flag_store
        .map(|path| resolve_absolute_path(path, context))
        .transpose()?
        .or_else(|| context.mantle_store.clone());
    let state_dir = flag_state
        .map(|path| resolve_absolute_path(path, context))
        .transpose()?
        .or_else(|| context.mantle_state.clone());
    Ok(MantleCasStoreOptions {
        store_dir,
        state_dir,
        store_prefix: store_prefix.map(str::to_owned),
        nix_compat,
    })
}

fn prepare_cas_transfer<'a>(
    peer_raw: &str,
    mantle: Option<&Path>,
    store: Option<&Path>,
    state_dir: Option<&Path>,
    store_prefix: Option<&str>,
    nix_compat: bool,
    context: &'a crate::runtime::ProcessContext,
) -> Result<
    (
        DirectLanIrohPeer,
        PathBuf,
        &'a Path,
        kiln_adapter_mantle::MantleCasStoreOptions,
    ),
    String,
> {
    let peer = DirectLanIrohPeer::parse(peer_raw).map_err(|err| err.to_string())?;
    let mantle_bin = resolve_tool(mantle, "mantle", context)?;
    let cwd = context.current_dir().map_err(str::to_owned)?;
    let store_opts =
        resolve_cas_store_options(store, state_dir, store_prefix, nix_compat, context)?;
    Ok((peer, mantle_bin, cwd, store_opts))
}

fn run_cas_push_store(
    options: &CasPushStoreOptions,
    context: &crate::runtime::ProcessContext,
) -> Result<String, String> {
    let (peer, mantle, cwd, store) = prepare_cas_transfer(
        &options.to,
        options.mantle.as_deref(),
        options.store.as_deref(),
        options.state_dir.as_deref(),
        options.store_prefix.as_deref(),
        options.nix_compat,
        context,
    )?;
    let request = MantleCasPushStoreRequest {
        peer,
        store_paths: options.store_paths.clone(),
        store,
        trust_unsigned: options.trust_unsigned,
    };
    let mut runtime = BoundedMantleRuntime;
    let summary =
        mantle_cas_push_store(&mut runtime, &mantle, cwd, cas_transfer_limits(), &request)
            .map_err(|err| err.to_string())?;
    if options.is_json {
        serde_json::to_string_pretty(&summary)
            .map_err(|err| format!("failed to encode cas-push-store summary: {err}"))
    } else {
        Ok(format!(
            "status: {}\npeer: {}\nobject: {}\nbytes: {}\nexported_paths: {}",
            summary.status, summary.peer, summary.object, summary.bytes, summary.exported_paths
        ))
    }
}

fn run_cas_pull_store(
    options: &CasPullStoreOptions,
    context: &crate::runtime::ProcessContext,
) -> Result<String, String> {
    let (peer, mantle, cwd, store) = prepare_cas_transfer(
        &options.from,
        options.mantle.as_deref(),
        options.store.as_deref(),
        options.state_dir.as_deref(),
        options.store_prefix.as_deref(),
        options.nix_compat,
        context,
    )?;
    let request = MantleCasPullStoreRequest {
        peer,
        object_blake3: options.object_blake3.clone(),
        store,
        trusted_public_keys: options.trusted_public_keys.clone(),
        trust_unsigned: options.trust_unsigned,
        no_materialize: options.no_materialize,
    };
    let mut runtime = BoundedMantleRuntime;
    let summary =
        mantle_cas_pull_store(&mut runtime, &mantle, cwd, cas_transfer_limits(), &request)
            .map_err(|err| err.to_string())?;
    if options.is_json {
        serde_json::to_string_pretty(&summary)
            .map_err(|err| format!("failed to encode cas-pull-store summary: {err}"))
    } else {
        Ok(format!(
            "status: {}\nobject: {}\nbytes: {}\nimported: {}\nskipped_present: {}",
            summary.status,
            summary.object,
            summary.bytes,
            summary.imported,
            summary.skipped_present
        ))
    }
}

fn run_add_path(
    options: &AddPathOptions,
    context: &crate::runtime::ProcessContext,
) -> Result<String, String> {
    kiln_adapter_mantle::validate_local_path(&options.source_path)
        .map_err(|err| err.to_string())?;
    let mantle = resolve_tool(options.mantle.as_deref(), "mantle", context)?;
    let cwd = context.current_dir().map_err(str::to_owned)?;
    let source_path = resolve_absolute_path(&options.source_path, context)?;
    let store = resolve_cas_store_options(
        options.store.as_deref(),
        options.state_dir.as_deref(),
        options.store_prefix.as_deref(),
        options.nix_compat,
        context,
    )?;
    let request = MantleStoreAddPathRequest {
        name: options.name.clone(),
        source_path,
        export: options.export,
        store,
    };
    let mut runtime = BoundedMantleRuntime;
    let summary =
        mantle_store_add_path(&mut runtime, &mantle, cwd, cas_transfer_limits(), &request)
            .map_err(|err| err.to_string())?;
    if options.is_json {
        serde_json::to_string_pretty(&summary)
            .map_err(|err| format!("failed to encode add-path summary: {err}"))
    } else {
        Ok(summary.store_path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_context(store: Option<&str>, state: Option<&str>) -> crate::runtime::ProcessContext {
        crate::runtime::ProcessContext {
            current_exe: None,
            current_dir: Ok(PathBuf::from("/tmp")),
            path_var: None,
            mantle_store: store.map(PathBuf::from),
            mantle_state: state.map(PathBuf::from),
        }
    }

    #[test]
    fn parses_doctor_and_build_arguments() {
        assert_eq!(
            parse_args(["doctor", "--json"].into_iter().map(str::to_owned)),
            Ok(Action::Doctor(DoctorOptions {
                mantle: None,
                bwrap: None,
                store: None,
                state_dir: None,
                is_json: true,
            }))
        );
        assert_eq!(
            parse_args(
                [
                    "build",
                    "--plan",
                    "/etc/kiln/canary.ncl",
                    "--store",
                    "/srv/store",
                    "--state-dir",
                    "/srv/state",
                    "--product",
                    "out",
                    "--json",
                ]
                .into_iter()
                .map(str::to_owned)
            ),
            Ok(Action::Build(BuildOptions {
                plan: PathBuf::from("/etc/kiln/canary.ncl"),
                mantle: None,
                bwrap: None,
                store: Some(PathBuf::from("/srv/store")),
                state_dir: Some(PathBuf::from("/srv/state")),
                store_prefix: PathBuf::from(DEFAULT_STORE_PREFIX),
                products: vec!["out".to_owned()],
                is_json: true,
            }))
        );
    }

    #[test]
    fn rejects_invalid_mantle_arguments() {
        for bad in [
            vec![],
            vec!["unknown"],
            vec!["build"],
            vec!["build", "--plan"],
            vec!["build", "--plan", "a.ncl", "--plan", "b.ncl"],
            vec!["doctor", "--json", "--json"],
            vec!["doctor", "--bogus"],
        ] {
            assert!(
                matches!(
                    parse_args(bad.iter().copied().map(str::to_owned)),
                    Err(ParseError::Usage(_))
                ),
                "expected usage error"
            );
        }
    }

    #[test]
    fn resolves_store_and_state_with_precedence() {
        let env_ctx = test_context(Some("/env/store"), Some("/env/state"));
        assert_eq!(
            resolve_store_and_state(None, None, &env_ctx),
            (PathBuf::from("/env/store"), PathBuf::from("/env/state"))
        );
        assert_eq!(
            resolve_store_and_state(
                Some(Path::new("/flag/store")),
                Some(Path::new("/flag/state")),
                &env_ctx
            ),
            (PathBuf::from("/flag/store"), PathBuf::from("/flag/state"))
        );
        let default_ctx = test_context(None, None);
        assert_eq!(
            resolve_store_and_state(None, None, &default_ctx),
            (
                PathBuf::from(DEFAULT_STORE_PATH),
                PathBuf::from(DEFAULT_STATE_PATH)
            )
        );
    }

    #[test]
    fn renders_deterministic_store_identity_bytes() -> Result<(), String> {
        let bytes = canonical_store_identity_bytes(
            Path::new("/var/lib/kiln-mantle/store"),
            Path::new("/mantle/store"),
            Path::new("/var/lib/kiln-mantle/state"),
        )?;
        let parsed: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
        assert_eq!(
            parsed.get("schema").and_then(serde_json::Value::as_str),
            Some("kiln.mantle-store-identity.v1")
        );
        assert_eq!(
            parsed.get("store_path").and_then(serde_json::Value::as_str),
            Some("/var/lib/kiln-mantle/store")
        );
        Ok(())
    }

    #[test]
    fn parses_cas_transfer_and_add_path_arguments() {
        let peer = "iroh://0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef@192.168.1.252:7781";
        let object = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        assert_eq!(
            parse_args(
                [
                    "cas-push-store",
                    "--to",
                    peer,
                    "--nix-compat",
                    "--json",
                    "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-gen",
                ]
                .into_iter()
                .map(str::to_owned)
            ),
            Ok(Action::CasPushStore(CasPushStoreOptions {
                to: peer.to_owned(),
                store_paths: vec!["/nix/store/0123456789abcdfghijklmnpqrsvwxyz-gen".to_owned()],
                mantle: None,
                store: None,
                state_dir: None,
                store_prefix: None,
                nix_compat: true,
                trust_unsigned: false,
                is_json: true,
            }))
        );

        assert_eq!(
            parse_args(
                [
                    "cas-pull-store",
                    "--from",
                    peer,
                    "--object",
                    object,
                    "--trusted-public-key",
                    "onix-1:QUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUE=",
                    "--no-materialize",
                    "--json",
                ]
                .into_iter()
                .map(str::to_owned)
            ),
            Ok(Action::CasPullStore(CasPullStoreOptions {
                from: peer.to_owned(),
                object_blake3: object.to_owned(),
                mantle: None,
                store: None,
                state_dir: None,
                store_prefix: None,
                nix_compat: false,
                trusted_public_keys: vec![
                    "onix-1:QUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUE=".to_owned()
                ],
                trust_unsigned: false,
                no_materialize: true,
                is_json: true,
            }))
        );

        assert_eq!(
            parse_args(
                [
                    "add-path",
                    "--name",
                    "radicle-source",
                    "--export",
                    "--nix-compat",
                    "--json",
                    "/srv/src",
                ]
                .into_iter()
                .map(str::to_owned)
            ),
            Ok(Action::AddPath(AddPathOptions {
                name: "radicle-source".to_owned(),
                source_path: PathBuf::from("/srv/src"),
                export: true,
                mantle: None,
                store: None,
                state_dir: None,
                store_prefix: None,
                nix_compat: true,
                is_json: true,
            }))
        );
    }

    #[test]
    fn rejects_invalid_cas_transfer_and_add_path_arguments() {
        for bad in [
            vec!["cas-push-store"],
            vec!["cas-push-store", "--to", "iroh://abc@192.168.1.252:7781"],
            vec!["cas-pull-store", "--from", "iroh://abc@192.168.1.252:7781"],
            vec!["cas-pull-store", "--object", "deadbeef"],
            vec!["add-path", "--name", "foo"],
            vec!["add-path", "/srv/src"],
            vec!["add-path", "--name", "foo", "/srv/a", "/srv/b"],
        ] {
            assert!(
                matches!(
                    parse_args(bad.iter().copied().map(str::to_owned)),
                    Err(ParseError::Usage(_))
                ),
                "expected usage error for {bad:?}"
            );
        }
    }

    #[test]
    fn cas_push_and_add_path_fail_closed_before_spawning_on_cgnat_or_traversal() {
        let ctx = test_context(None, None);
        let cgnat_err = run_cas_push_store(
            &CasPushStoreOptions {
                to: "iroh://3b6a27bcceb6a42d62a3a8d02a6f0d73653215771de243a63ac048a18b59da29@100.100.103.95:7781".to_owned(),
                store_paths: vec!["/nix/store/0123456789abcdfghijklmnpqrsvwxyz-gen".to_owned()],
                mantle: Some(PathBuf::from("/nonexistent/mantle")),
                store: None,
                state_dir: None,
                store_prefix: None,
                nix_compat: true,
                trust_unsigned: false,
                is_json: true,
            },
            &ctx,
        );
        assert!(
            matches!(cgnat_err, Err(ref msg) if msg.contains("CGNAT")),
            "expected CGNAT rejection, got {cgnat_err:?}"
        );

        let traversal_err = run_add_path(
            &AddPathOptions {
                name: "radicle-source".to_owned(),
                source_path: PathBuf::from("../escape"),
                export: false,
                mantle: Some(PathBuf::from("/nonexistent/mantle")),
                store: None,
                state_dir: None,
                store_prefix: None,
                nix_compat: true,
                is_json: true,
            },
            &ctx,
        );
        assert!(
            matches!(traversal_err, Err(ref msg) if msg.contains("traversal")),
            "expected traversal rejection, got {traversal_err:?}"
        );
    }
}
