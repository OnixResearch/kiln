//! Mantlepkgs catalog CLI (`kiln mantle pkgs <status|validate|generate|verify|plan|prepare-sources|build>`).
//!
//! Pure argument parser + offline lockfile status verifier + thin imperative
//! shell over `kiln_adapter_mantle::mantlepkgs` (`BoundedMantleRuntime`).

use std::path::{Path, PathBuf};

use bounded_exec::ExecutionLimits;
use kiln_adapter_mantle::{
    BoundedMantleRuntime, MANTLEPKGS_SYSTEM_X86_64_LINUX, MANTLEPKGS_TARGET_STORE_PREFIX,
    MAX_MANTLEPKGS_JSON_BYTES, MantlepkgsBuildRequest, MantlepkgsCatalogLock, MantlepkgsCliOptions,
    MantlepkgsGenerateRequest, MantlepkgsPlanRequest, MantlepkgsPrepareSourcesRequest,
    MantlepkgsValidateRequest, MantlepkgsVerifyRequest, mantlepkgs_build, mantlepkgs_generate,
    mantlepkgs_plan, mantlepkgs_prepare_sources, mantlepkgs_validate, mantlepkgs_verify_catalog,
    parse_and_validate_catalog_lock_json,
};

const DEFAULT_LOCK_PATH: &str = "mantlepkgs/kiln-catalog.lock.json";
const MAX_LOCK_BYTES: u64 = 16 * 1024 * 1024;
const MAX_POLICY_BYTES: u64 = 1024 * 1024;
const DEFAULT_TIMEOUT_MS: u64 = 300_000;
const POLL_INTERVAL_MS: u64 = 10;
const TEARDOWN_TIMEOUT_MS: u64 = 1_000;
const MAX_STDERR_BYTES: usize = 1_048_576;

pub(crate) const USAGE: &str = "\
usage: kiln mantle pkgs <status|validate|generate|verify|plan|prepare-sources|build> [options]

subcommands:
  status [--lock PATH] [--json]
      validate Kiln's committed Mantlepkgs catalog lock and bound policy digests (zero Nix)
  validate --manifest PATH [--mantle PATH] [--json]
      validate a typed Mantlepkgs Nickel manifest without running Nix
  generate --manifest PATH --nix-program PATH --output-root DIR [--mantle PATH] [--json]
      run the explicit locked Nixpkgs producer and publish one Mantlepkgs catalog generation
  verify --generation DIR [--mantle PATH] [--json]
      verify a published Mantlepkgs catalog generation and every bound artifact (zero Nix)
  plan --generation DIR --package NAME [--system SYS] --plan-out PATH --import-receipt-out PATH
       [--mantle PATH] [--json]
      compile one verified catalog package into a foreign executable plan (zero Nix)
  prepare-sources --generation DIR --package NAME [--system SYS] --out PATH [--mantle PATH] [--json]
      bind recorded fixed-output seeds for one verified catalog package
  build --generation DIR --package NAME [--system SYS] --source-bundle PATH
        --source-bundle-blake3 HEX --plan-out PATH --import-receipt-out PATH --receipt-out PATH
        [--signing-key PATH] [--jobs N] [--offline] [--mantle PATH] [--json]
      rebuild one verified catalog package without Nix and without substitution";

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum PkgsAction {
    Help,
    Status {
        lock: PathBuf,
        is_json: bool,
    },
    Validate {
        manifest: PathBuf,
        mantle: Option<PathBuf>,
        is_json: bool,
    },
    Generate {
        manifest: PathBuf,
        nix_program: PathBuf,
        output_root: PathBuf,
        mantle: Option<PathBuf>,
        is_json: bool,
    },
    Verify {
        generation: PathBuf,
        mantle: Option<PathBuf>,
        is_json: bool,
    },
    Plan {
        generation: PathBuf,
        package: String,
        system: String,
        plan_out: PathBuf,
        import_receipt_out: PathBuf,
        mantle: Option<PathBuf>,
        is_json: bool,
    },
    PrepareSources {
        generation: PathBuf,
        package: String,
        system: String,
        out: PathBuf,
        mantle: Option<PathBuf>,
        is_json: bool,
    },
    Build {
        generation: PathBuf,
        package: String,
        system: String,
        source_bundle: PathBuf,
        source_bundle_blake3: String,
        plan_out: PathBuf,
        import_receipt_out: PathBuf,
        receipt_out: PathBuf,
        signing_key: Option<PathBuf>,
        jobs: Option<u32>,
        offline: bool,
        mantle: Option<PathBuf>,
        is_json: bool,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub(crate) struct LockCohortStatus {
    pub(crate) cohort: String,
    pub(crate) manifest_path: String,
    pub(crate) manifest_digest_blake3: String,
    pub(crate) catalog_identity_blake3: Option<String>,
    pub(crate) buildable_count: usize,
    pub(crate) blocked_count: usize,
    pub(crate) pending_count: usize,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub(crate) struct LockStatusSummary {
    pub(crate) schema: &'static str,
    pub(crate) lock_path: String,
    pub(crate) nixpkgs_revision: String,
    pub(crate) target_store_prefix: String,
    pub(crate) translation_policy_verified: bool,
    pub(crate) execution_profile_verified: bool,
    pub(crate) cohorts: Vec<LockCohortStatus>,
}

fn next_val(iter: &mut impl Iterator<Item = String>) -> Result<String, String> {
    crate::init::next_non_flag_value(iter).ok_or_else(|| USAGE.to_owned())
}

fn set_path_once(slot: &mut Option<PathBuf>, val: String) -> Result<(), String> {
    if slot.is_some() {
        return Err(USAGE.to_owned());
    }
    *slot = Some(PathBuf::from(val));
    Ok(())
}

fn set_str_once(slot: &mut Option<String>, val: String) -> Result<(), String> {
    if slot.is_some() {
        return Err(USAGE.to_owned());
    }
    *slot = Some(val);
    Ok(())
}

fn set_bool_once(slot: &mut bool) -> Result<(), String> {
    if *slot {
        return Err(USAGE.to_owned());
    }
    *slot = true;
    Ok(())
}

/// Pure argument parser for `kiln mantle pkgs`.
pub(crate) fn parse_pkgs_args(
    mut iter: impl Iterator<Item = String>,
) -> Result<PkgsAction, String> {
    let Some(sub) = iter.next() else {
        return Err(USAGE.to_owned());
    };
    match sub.as_str() {
        "--help" | "-h" | "help" => Ok(PkgsAction::Help),
        "status" => {
            let mut lock: Option<PathBuf> = None;
            let mut is_json = false;
            while let Some(flag) = iter.next() {
                match flag.as_str() {
                    "--help" | "-h" => return Ok(PkgsAction::Help),
                    "--lock" => set_path_once(&mut lock, next_val(&mut iter)?)?,
                    "--json" => set_bool_once(&mut is_json)?,
                    _ => return Err(USAGE.to_owned()),
                }
            }
            Ok(PkgsAction::Status {
                lock: lock.unwrap_or_else(|| PathBuf::from(DEFAULT_LOCK_PATH)),
                is_json,
            })
        }
        "validate" => {
            let mut manifest: Option<PathBuf> = None;
            let mut mantle: Option<PathBuf> = None;
            let mut is_json = false;
            while let Some(flag) = iter.next() {
                match flag.as_str() {
                    "--help" | "-h" => return Ok(PkgsAction::Help),
                    "--manifest" => set_path_once(&mut manifest, next_val(&mut iter)?)?,
                    "--mantle" => set_path_once(&mut mantle, next_val(&mut iter)?)?,
                    "--json" => set_bool_once(&mut is_json)?,
                    _ => return Err(USAGE.to_owned()),
                }
            }
            let manifest = manifest.ok_or_else(|| USAGE.to_owned())?;
            Ok(PkgsAction::Validate {
                manifest,
                mantle,
                is_json,
            })
        }
        "generate" => {
            let mut manifest: Option<PathBuf> = None;
            let mut nix_program: Option<PathBuf> = None;
            let mut output_root: Option<PathBuf> = None;
            let mut mantle: Option<PathBuf> = None;
            let mut is_json = false;
            while let Some(flag) = iter.next() {
                match flag.as_str() {
                    "--help" | "-h" => return Ok(PkgsAction::Help),
                    "--manifest" => set_path_once(&mut manifest, next_val(&mut iter)?)?,
                    "--nix-program" => set_path_once(&mut nix_program, next_val(&mut iter)?)?,
                    "--output-root" => set_path_once(&mut output_root, next_val(&mut iter)?)?,
                    "--mantle" => set_path_once(&mut mantle, next_val(&mut iter)?)?,
                    "--json" => set_bool_once(&mut is_json)?,
                    _ => return Err(USAGE.to_owned()),
                }
            }
            let (Some(manifest), Some(nix_program), Some(output_root)) =
                (manifest, nix_program, output_root)
            else {
                return Err(USAGE.to_owned());
            };
            Ok(PkgsAction::Generate {
                manifest,
                nix_program,
                output_root,
                mantle,
                is_json,
            })
        }
        "verify" => {
            let mut generation: Option<PathBuf> = None;
            let mut mantle: Option<PathBuf> = None;
            let mut is_json = false;
            while let Some(flag) = iter.next() {
                match flag.as_str() {
                    "--help" | "-h" => return Ok(PkgsAction::Help),
                    "--generation" => set_path_once(&mut generation, next_val(&mut iter)?)?,
                    "--mantle" => set_path_once(&mut mantle, next_val(&mut iter)?)?,
                    "--json" => set_bool_once(&mut is_json)?,
                    _ => return Err(USAGE.to_owned()),
                }
            }
            let generation = generation.ok_or_else(|| USAGE.to_owned())?;
            Ok(PkgsAction::Verify {
                generation,
                mantle,
                is_json,
            })
        }
        "plan" => {
            let mut generation: Option<PathBuf> = None;
            let mut package: Option<String> = None;
            let mut system: Option<String> = None;
            let mut plan_out: Option<PathBuf> = None;
            let mut import_receipt_out: Option<PathBuf> = None;
            let mut mantle: Option<PathBuf> = None;
            let mut is_json = false;
            while let Some(flag) = iter.next() {
                match flag.as_str() {
                    "--help" | "-h" => return Ok(PkgsAction::Help),
                    "--generation" => set_path_once(&mut generation, next_val(&mut iter)?)?,
                    "--package" => set_str_once(&mut package, next_val(&mut iter)?)?,
                    "--system" => set_str_once(&mut system, next_val(&mut iter)?)?,
                    "--plan-out" => set_path_once(&mut plan_out, next_val(&mut iter)?)?,
                    "--import-receipt-out" => {
                        set_path_once(&mut import_receipt_out, next_val(&mut iter)?)?
                    }
                    "--mantle" => set_path_once(&mut mantle, next_val(&mut iter)?)?,
                    "--json" => set_bool_once(&mut is_json)?,
                    _ => return Err(USAGE.to_owned()),
                }
            }
            let (Some(generation), Some(package), Some(plan_out), Some(import_receipt_out)) =
                (generation, package, plan_out, import_receipt_out)
            else {
                return Err(USAGE.to_owned());
            };
            Ok(PkgsAction::Plan {
                generation,
                package,
                system: system.unwrap_or_else(|| MANTLEPKGS_SYSTEM_X86_64_LINUX.to_owned()),
                plan_out,
                import_receipt_out,
                mantle,
                is_json,
            })
        }
        "prepare-sources" => {
            let mut generation: Option<PathBuf> = None;
            let mut package: Option<String> = None;
            let mut system: Option<String> = None;
            let mut out: Option<PathBuf> = None;
            let mut mantle: Option<PathBuf> = None;
            let mut is_json = false;
            while let Some(flag) = iter.next() {
                match flag.as_str() {
                    "--help" | "-h" => return Ok(PkgsAction::Help),
                    "--generation" => set_path_once(&mut generation, next_val(&mut iter)?)?,
                    "--package" => set_str_once(&mut package, next_val(&mut iter)?)?,
                    "--system" => set_str_once(&mut system, next_val(&mut iter)?)?,
                    "--out" => set_path_once(&mut out, next_val(&mut iter)?)?,
                    "--mantle" => set_path_once(&mut mantle, next_val(&mut iter)?)?,
                    "--json" => set_bool_once(&mut is_json)?,
                    _ => return Err(USAGE.to_owned()),
                }
            }
            let (Some(generation), Some(package), Some(out)) = (generation, package, out) else {
                return Err(USAGE.to_owned());
            };
            Ok(PkgsAction::PrepareSources {
                generation,
                package,
                system: system.unwrap_or_else(|| MANTLEPKGS_SYSTEM_X86_64_LINUX.to_owned()),
                out,
                mantle,
                is_json,
            })
        }
        "build" => {
            let mut generation: Option<PathBuf> = None;
            let mut package: Option<String> = None;
            let mut system: Option<String> = None;
            let mut source_bundle: Option<PathBuf> = None;
            let mut source_bundle_blake3: Option<String> = None;
            let mut plan_out: Option<PathBuf> = None;
            let mut import_receipt_out: Option<PathBuf> = None;
            let mut receipt_out: Option<PathBuf> = None;
            let mut signing_key: Option<PathBuf> = None;
            let mut jobs: Option<u32> = None;
            let mut offline = false;
            let mut mantle: Option<PathBuf> = None;
            let mut is_json = false;
            while let Some(flag) = iter.next() {
                match flag.as_str() {
                    "--help" | "-h" => return Ok(PkgsAction::Help),
                    "--generation" => set_path_once(&mut generation, next_val(&mut iter)?)?,
                    "--package" => set_str_once(&mut package, next_val(&mut iter)?)?,
                    "--system" => set_str_once(&mut system, next_val(&mut iter)?)?,
                    "--source-bundle" => set_path_once(&mut source_bundle, next_val(&mut iter)?)?,
                    "--source-bundle-blake3" => {
                        set_str_once(&mut source_bundle_blake3, next_val(&mut iter)?)?
                    }
                    "--plan-out" => set_path_once(&mut plan_out, next_val(&mut iter)?)?,
                    "--import-receipt-out" => {
                        set_path_once(&mut import_receipt_out, next_val(&mut iter)?)?
                    }
                    "--receipt-out" => set_path_once(&mut receipt_out, next_val(&mut iter)?)?,
                    "--signing-key" => set_path_once(&mut signing_key, next_val(&mut iter)?)?,
                    "--jobs" => {
                        let raw = next_val(&mut iter)?;
                        let parsed = raw
                            .parse::<u32>()
                            .map_err(|_| format!("invalid --jobs value: {raw}"))?;
                        if jobs.replace(parsed).is_some() {
                            return Err(USAGE.to_owned());
                        }
                    }
                    "--offline" => set_bool_once(&mut offline)?,
                    "--mantle" => set_path_once(&mut mantle, next_val(&mut iter)?)?,
                    "--json" => set_bool_once(&mut is_json)?,
                    _ => return Err(USAGE.to_owned()),
                }
            }
            let (
                Some(generation),
                Some(package),
                Some(source_bundle),
                Some(source_bundle_blake3),
                Some(plan_out),
                Some(import_receipt_out),
                Some(receipt_out),
            ) = (
                generation,
                package,
                source_bundle,
                source_bundle_blake3,
                plan_out,
                import_receipt_out,
                receipt_out,
            )
            else {
                return Err(USAGE.to_owned());
            };
            Ok(PkgsAction::Build {
                generation,
                package,
                system: system.unwrap_or_else(|| MANTLEPKGS_SYSTEM_X86_64_LINUX.to_owned()),
                source_bundle,
                source_bundle_blake3,
                plan_out,
                import_receipt_out,
                receipt_out,
                signing_key,
                jobs,
                offline,
                mantle,
                is_json,
            })
        }
        _ => Err(USAGE.to_owned()),
    }
}

fn mantlepkgs_limits() -> ExecutionLimits {
    ExecutionLimits {
        timeout_ms: DEFAULT_TIMEOUT_MS,
        stdin_max_bytes: 1,
        stdout_max_bytes: MAX_MANTLEPKGS_JSON_BYTES,
        stderr_max_bytes: MAX_STDERR_BYTES,
        poll_interval_ms: POLL_INTERVAL_MS,
        teardown_timeout_ms: TEARDOWN_TIMEOUT_MS,
    }
}

fn read_bounded_bytes(path: &Path, max_bytes: u64) -> Result<Vec<u8>, String> {
    let meta =
        std::fs::metadata(path).map_err(|err| format!("cannot stat {}: {err}", path.display()))?;
    if meta.len() > max_bytes {
        return Err(format!(
            "{} exceeds size limit {} bytes",
            path.display(),
            max_bytes
        ));
    }
    std::fs::read(path).map_err(|err| format!("cannot read {}: {err}", path.display()))
}

fn verify_policy_file_digest(
    base: &Path,
    rel: &str,
    expected_blake3: &str,
) -> Result<bool, String> {
    let candidate = base.join(rel);
    let bytes = read_bounded_bytes(&candidate, MAX_POLICY_BYTES)?;
    let actual = blake3::hash(&bytes).to_hex().to_string();
    Ok(actual == expected_blake3)
}

fn summarize_lock(
    lock: &MantlepkgsCatalogLock,
    lock_path: &Path,
    translation_ok: bool,
    execution_ok: bool,
) -> LockStatusSummary {
    let cohorts = lock
        .cohorts
        .iter()
        .map(|cohort| {
            let mut buildable_count: usize = 0;
            let mut blocked_count: usize = 0;
            let mut pending_count: usize = 0;
            for pkg in &cohort.packages {
                match pkg.status.as_str() {
                    "buildable" => buildable_count = buildable_count.saturating_add(1),
                    "blocked" => blocked_count = blocked_count.saturating_add(1),
                    _ => pending_count = pending_count.saturating_add(1),
                }
            }
            LockCohortStatus {
                cohort: cohort.cohort.clone(),
                manifest_path: cohort.manifest_path.clone(),
                manifest_digest_blake3: cohort.manifest_digest_blake3.clone(),
                catalog_identity_blake3: cohort.catalog_identity_blake3.clone(),
                buildable_count,
                blocked_count,
                pending_count,
            }
        })
        .collect();
    LockStatusSummary {
        schema: "kiln.mantlepkgs-status.v1",
        lock_path: lock_path.display().to_string(),
        nixpkgs_revision: lock.nixpkgs_revision.clone(),
        target_store_prefix: lock.target_store_prefix.clone(),
        translation_policy_verified: translation_ok,
        execution_profile_verified: execution_ok,
        cohorts,
    }
}

fn resolve_tool_path(
    explicit: Option<&Path>,
    context: &crate::runtime::ProcessContext,
) -> Result<PathBuf, String> {
    if let Some(path) = explicit {
        if path.is_absolute() {
            return Ok(path.to_path_buf());
        }
        let cwd = context.current_dir().map_err(str::to_owned)?;
        return Ok(cwd.join(path));
    }
    context
        .find_executable_on_path("mantle")
        .ok_or_else(|| "mantle executable not found on PATH; pass --mantle PATH".to_owned())
}

/// Execute a parsed [`PkgsAction`], returning formatted output and success status.
pub(crate) fn run_pkgs_action(
    action: &PkgsAction,
    context: &crate::runtime::ProcessContext,
) -> Result<(String, bool), String> {
    let cwd = context.current_dir().map_err(str::to_owned)?;
    match action {
        PkgsAction::Help => Ok((USAGE.to_owned(), true)),
        PkgsAction::Status { lock, is_json } => {
            let lock_path = if lock.is_absolute() {
                lock.clone()
            } else {
                cwd.join(lock)
            };
            let bytes = read_bounded_bytes(&lock_path, MAX_LOCK_BYTES)?;
            let parsed =
                parse_and_validate_catalog_lock_json(&bytes).map_err(|err| err.to_string())?;
            // Resolve policy paths relative to repo root (parent of `mantlepkgs/`).
            let base = lock_path.parent().and_then(Path::parent).unwrap_or(&cwd);
            let translation_ok = verify_policy_file_digest(
                base,
                &parsed.translation_policy_path,
                &parsed.translation_policy_blake3,
            )?;
            let execution_ok = verify_policy_file_digest(
                base,
                &parsed.execution_profile_path,
                &parsed.execution_profile_blake3,
            )?;
            let summary = summarize_lock(&parsed, &lock_path, translation_ok, execution_ok);
            let all_ok = translation_ok && execution_ok;
            if *is_json {
                let encoded = serde_json::to_string_pretty(&summary)
                    .map_err(|err| format!("failed to encode status JSON: {err}"))?;
                return Ok((encoded, all_ok));
            }
            let mut lines = vec![
                format!("lock: {}", summary.lock_path),
                format!("nixpkgs_revision: {}", summary.nixpkgs_revision),
                format!("target_store_prefix: {}", summary.target_store_prefix),
                format!(
                    "policies: translation={} execution={}",
                    if translation_ok { "ok" } else { "mismatch" },
                    if execution_ok { "ok" } else { "mismatch" }
                ),
            ];
            for cohort in &summary.cohorts {
                let catalog_id = cohort
                    .catalog_identity_blake3
                    .as_deref()
                    .unwrap_or("unmaterialized");
                lines.push(format!(
                    "cohort {}: manifest=b3:{} catalog={} buildable={} blocked={} pending={}",
                    cohort.cohort,
                    cohort.manifest_digest_blake3,
                    catalog_id,
                    cohort.buildable_count,
                    cohort.blocked_count,
                    cohort.pending_count
                ));
            }
            Ok((lines.join("\n"), all_ok))
        }
        PkgsAction::Validate {
            manifest,
            mantle,
            is_json,
        } => {
            let exe = resolve_tool_path(mantle.as_deref(), context)?;
            let mut runtime = BoundedMantleRuntime;
            let req = MantlepkgsValidateRequest {
                manifest: manifest.clone(),
                options: MantlepkgsCliOptions {
                    store: None,
                    state_dir: None,
                    store_prefix: Some(MANTLEPKGS_TARGET_STORE_PREFIX.to_owned()),
                    json: *is_json,
                },
            };
            let obs = mantlepkgs_validate(&mut runtime, &exe, cwd, &req, mantlepkgs_limits())
                .map_err(|err| err.to_string())?;
            Ok((obs.stdout.trim_end().to_owned(), true))
        }
        PkgsAction::Generate {
            manifest,
            nix_program,
            output_root,
            mantle,
            is_json,
        } => {
            let exe = resolve_tool_path(mantle.as_deref(), context)?;
            let mut runtime = BoundedMantleRuntime;
            let req = MantlepkgsGenerateRequest {
                manifest: manifest.clone(),
                nix_program: nix_program.clone(),
                output_root: output_root.clone(),
                options: MantlepkgsCliOptions {
                    store: None,
                    state_dir: None,
                    store_prefix: Some(MANTLEPKGS_TARGET_STORE_PREFIX.to_owned()),
                    json: *is_json,
                },
            };
            let obs = mantlepkgs_generate(&mut runtime, &exe, cwd, &req, mantlepkgs_limits())
                .map_err(|err| err.to_string())?;
            Ok((obs.stdout.trim_end().to_owned(), true))
        }
        PkgsAction::Verify {
            generation,
            mantle,
            is_json,
        } => {
            let exe = resolve_tool_path(mantle.as_deref(), context)?;
            let mut runtime = BoundedMantleRuntime;
            let req = MantlepkgsVerifyRequest {
                generation: generation.clone(),
                options: MantlepkgsCliOptions {
                    store: None,
                    state_dir: None,
                    store_prefix: Some(MANTLEPKGS_TARGET_STORE_PREFIX.to_owned()),
                    json: true,
                },
            };
            let catalog =
                mantlepkgs_verify_catalog(&mut runtime, &exe, cwd, &req, mantlepkgs_limits())
                    .map_err(|err| err.to_string())?;
            if *is_json {
                let encoded = serde_json::to_string_pretty(&catalog)
                    .map_err(|err| format!("failed to encode catalog JSON: {err}"))?;
                return Ok((encoded, true));
            }
            Ok((
                format!(
                    "verified mantlepkgs catalog b3:{} packages={} shared_nodes={} target_prefix={}",
                    catalog.catalog_identity_blake3,
                    catalog.packages.len(),
                    catalog.shared_node_count,
                    catalog.target_store_prefix
                ),
                true,
            ))
        }
        PkgsAction::Plan {
            generation,
            package,
            system,
            plan_out,
            import_receipt_out,
            mantle,
            is_json,
        } => {
            let exe = resolve_tool_path(mantle.as_deref(), context)?;
            let mut runtime = BoundedMantleRuntime;
            let req = MantlepkgsPlanRequest {
                generation: generation.clone(),
                package: package.clone(),
                system: system.clone(),
                plan_out: plan_out.clone(),
                import_receipt_out: import_receipt_out.clone(),
                options: MantlepkgsCliOptions {
                    store: None,
                    state_dir: None,
                    store_prefix: Some(MANTLEPKGS_TARGET_STORE_PREFIX.to_owned()),
                    json: *is_json,
                },
            };
            let obs = mantlepkgs_plan(&mut runtime, &exe, cwd, &req, mantlepkgs_limits())
                .map_err(|err| err.to_string())?;
            Ok((obs.stdout.trim_end().to_owned(), true))
        }
        PkgsAction::PrepareSources {
            generation,
            package,
            system,
            out,
            mantle,
            is_json,
        } => {
            let exe = resolve_tool_path(mantle.as_deref(), context)?;
            let mut runtime = BoundedMantleRuntime;
            let req = MantlepkgsPrepareSourcesRequest {
                generation: generation.clone(),
                package: package.clone(),
                system: system.clone(),
                out: out.clone(),
                options: MantlepkgsCliOptions {
                    store: None,
                    state_dir: None,
                    store_prefix: Some(MANTLEPKGS_TARGET_STORE_PREFIX.to_owned()),
                    json: *is_json,
                },
            };
            let obs =
                mantlepkgs_prepare_sources(&mut runtime, &exe, cwd, &req, mantlepkgs_limits())
                    .map_err(|err| err.to_string())?;
            Ok((obs.stdout.trim_end().to_owned(), true))
        }
        PkgsAction::Build {
            generation,
            package,
            system,
            source_bundle,
            source_bundle_blake3,
            plan_out,
            import_receipt_out,
            receipt_out,
            signing_key,
            jobs,
            offline,
            mantle,
            is_json,
        } => {
            let exe = resolve_tool_path(mantle.as_deref(), context)?;
            let mut runtime = BoundedMantleRuntime;
            let req = MantlepkgsBuildRequest {
                generation: generation.clone(),
                package: package.clone(),
                system: system.clone(),
                source_bundle: source_bundle.clone(),
                source_bundle_blake3: source_bundle_blake3.clone(),
                plan_out: plan_out.clone(),
                import_receipt_out: import_receipt_out.clone(),
                receipt_out: receipt_out.clone(),
                signing_key: signing_key.clone(),
                jobs: *jobs,
                offline: *offline,
                options: MantlepkgsCliOptions {
                    store: None,
                    state_dir: None,
                    store_prefix: Some(MANTLEPKGS_TARGET_STORE_PREFIX.to_owned()),
                    json: *is_json,
                },
            };
            let obs = mantlepkgs_build(&mut runtime, &exe, cwd, &req, mantlepkgs_limits())
                .map_err(|err| err.to_string())?;
            Ok((obs.stdout.trim_end().to_owned(), true))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vec_args(items: &[&str]) -> std::vec::IntoIter<String> {
        items
            .iter()
            .map(|s| (*s).to_owned())
            .collect::<Vec<_>>()
            .into_iter()
    }

    #[test]
    fn parses_status_verify_and_plan_subcommands() {
        let status = parse_pkgs_args(vec_args(&["status", "--json"])).expect("parse status");
        assert_eq!(
            status,
            PkgsAction::Status {
                lock: PathBuf::from(DEFAULT_LOCK_PATH),
                is_json: true,
            }
        );

        let verify = parse_pkgs_args(vec_args(&["verify", "--generation", "/tmp/gen"]))
            .expect("parse verify");
        assert!(matches!(verify, PkgsAction::Verify { .. }));

        let plan = parse_pkgs_args(vec_args(&[
            "plan",
            "--generation",
            "/tmp/gen",
            "--package",
            "zlib",
            "--plan-out",
            "/tmp/p.json",
            "--import-receipt-out",
            "/tmp/i.json",
        ]))
        .expect("parse plan");
        assert!(matches!(plan, PkgsAction::Plan { .. }));

        assert!(parse_pkgs_args(vec_args(&["unknown"])).is_err());
    }
}
