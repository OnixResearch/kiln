//! CLI subcommands for Wave 47 closed-loop bug immunity:
//!
//! - `kiln-fleet mneme-compile-guards --store <PLAYBOOK_JSON> --out <COMPILED_JSON> [--no-promote-legacy] [--json]`
//! - `kiln-fleet mneme-record-incident --store <PLAYBOOK_JSON> (--from-chaoscontrol <REPORT_JSON> | --rule-id <ID> --pattern <STR> --rationale <TEXT> [--scope <GLOB>] [--replacement <HINT>] [--seed <N>] [--severity <error|warning>]) [--compile-out <COMPILED_JSON>] [--json]`

use std::io::Read as _;
use std::path::{Path, PathBuf};

use kiln_review_core::{
    CompiledGuardRule, CompiledMnemeGuardPack, MNEME_COMPILED_GUARDS_SCHEMA_V1,
    MNEME_PLAYBOOK_ENTRY_SCHEMA_V1, ManualIncidentSpec, MnemePlaybookFailureEntry,
    build_manual_incident_entry, compile_mneme_guards, compile_mneme_guards_with_options,
    incident_from_chaoscontrol_report, merge_playbook_entries,
};
use serde::{Deserialize, Serialize};

use crate::base::atomic_file::{AtomicPublishSpec, DEFAULT_STAGE_ATTEMPTS, publish_atomic_bytes};

use super::pre_commit_vein_gate::{MnemePlaybookPayloadV1, write_playbook_payload};

/// Schema identifier for `kiln-fleet mneme-record-incident --json` output.
pub const MNEME_RECORD_INCIDENT_SCHEMA_V1: &str = "kiln.mneme-record-incident.v1";

/// Default path under `$HOME` where compiled Mneme guards are auto-discovered by
/// `kiln-fleet pre-commit-vein-gate`.
pub const DEFAULT_MNEME_GUARDS_CACHE_REL: &str = ".cache/vein/mneme-compiled-guards.json";

const MAX_INPUT_FILE_BYTES: usize = 16 * 1024 * 1024;
const MAX_COMPILED_PACK_BYTES: usize = 4 * 1024 * 1024;
const GUARD_FILE_MODE: u32 = 0o644;

const COMPILE_GUARDS_USAGE: &str = "usage:
  kiln-fleet mneme-compile-guards --store PLAYBOOK_JSON --out COMPILED_JSON [--no-promote-legacy] [--json]";

const RECORD_INCIDENT_USAGE: &str = "usage:
  kiln-fleet mneme-record-incident --store PLAYBOOK_JSON (--from-chaoscontrol REPORT_JSON | --rule-id ID --pattern STR --rationale TEXT [--scope GLOB] [--replacement HINT] [--seed N] [--severity error|warning]) [--compile-out COMPILED_JSON] [--json]";

/// Parsed CLI options for `kiln-fleet mneme-compile-guards`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MnemeCompileGuardsOptions {
    pub store: PathBuf,
    pub out: PathBuf,
    pub promote_legacy: bool,
    pub json: bool,
}

/// Deterministic JSON output for `kiln-fleet mneme-compile-guards --json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MnemeCompileGuardsOutput {
    pub schema: String,
    pub compiled_blake3: String,
    pub source_playbook_entries: usize,
    pub rule_count: usize,
    pub store_path: String,
    pub out_path: String,
    pub rules: Vec<CompiledGuardRule>,
}

/// Source mode for `kiln-fleet mneme-record-incident`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IncidentInputSource {
    FromChaosControl(PathBuf),
    Manual {
        rule_id: String,
        pattern: String,
        rationale: String,
        scope: Option<String>,
        replacement: Option<String>,
        seed: Option<u64>,
        severity: Option<String>,
    },
}

/// Parsed CLI options for `kiln-fleet mneme-record-incident`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MnemeRecordIncidentOptions {
    pub store: PathBuf,
    pub source: IncidentInputSource,
    pub compile_out: Option<PathBuf>,
    pub json: bool,
}

/// Deterministic JSON output for `kiln-fleet mneme-record-incident --json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MnemeRecordIncidentOutput {
    pub schema: String,
    pub store_path: String,
    pub total_store_entries: usize,
    pub entry: MnemePlaybookFailureEntry,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compiled_out_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compiled_blake3: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compiled_rule_count: Option<usize>,
}

/// Entry point for `kiln-fleet mneme-compile-guards`.
pub(super) fn handle_compile_guards(arguments: &[String]) -> Result<i32, super::args::Usage> {
    if arguments
        .first()
        .is_some_and(|arg| matches!(arg.as_str(), "--help" | "-h" | "help"))
    {
        println!("{COMPILE_GUARDS_USAGE}");
        return Ok(super::EXIT_OK);
    }

    let options = parse_compile_options(arguments)?;
    let mut stdout = std::io::stdout().lock();
    let mut stderr = std::io::stderr().lock();
    Ok(execute_compile_guards(&options, &mut stdout, &mut stderr))
}

/// Entry point for `kiln-fleet mneme-record-incident`.
pub(super) fn handle_record_incident(arguments: &[String]) -> Result<i32, super::args::Usage> {
    if arguments
        .first()
        .is_some_and(|arg| matches!(arg.as_str(), "--help" | "-h" | "help"))
    {
        println!("{RECORD_INCIDENT_USAGE}");
        return Ok(super::EXIT_OK);
    }

    let options = parse_record_options(arguments)?;
    let mut stdout = std::io::stdout().lock();
    let mut stderr = std::io::stderr().lock();
    Ok(execute_record_incident(&options, &mut stdout, &mut stderr))
}

fn parse_compile_options(
    arguments: &[String],
) -> Result<MnemeCompileGuardsOptions, super::args::Usage> {
    let mut store: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut promote_legacy = true;
    let mut json = false;

    let mut index = 0usize;
    while let Some(arg) = arguments.get(index) {
        index = index.saturating_add(1);
        match arg.as_str() {
            "--store" => {
                let value = next_value(arguments, &mut index, "--store")?;
                if store.replace(PathBuf::from(value)).is_some() {
                    return Err(super::args::Usage("--store is repeated".to_owned()));
                }
            }
            "--out" => {
                let value = next_value(arguments, &mut index, "--out")?;
                if out.replace(PathBuf::from(value)).is_some() {
                    return Err(super::args::Usage("--out is repeated".to_owned()));
                }
            }
            "--no-promote-legacy" => {
                promote_legacy = false;
            }
            "--json" => {
                json = true;
            }
            other => {
                return Err(super::args::Usage(format!("unknown argument {other}")));
            }
        }
    }

    let store = store.ok_or_else(|| super::args::Usage("--store is required".to_owned()))?;
    let out = out.ok_or_else(|| super::args::Usage("--out is required".to_owned()))?;
    Ok(MnemeCompileGuardsOptions {
        store,
        out,
        promote_legacy,
        json,
    })
}

fn parse_record_options(
    arguments: &[String],
) -> Result<MnemeRecordIncidentOptions, super::args::Usage> {
    let mut store: Option<PathBuf> = None;
    let mut from_chaoscontrol: Option<PathBuf> = None;
    let mut rule_id: Option<String> = None;
    let mut pattern: Option<String> = None;
    let mut rationale: Option<String> = None;
    let mut scope: Option<String> = None;
    let mut replacement: Option<String> = None;
    let mut seed: Option<u64> = None;
    let mut severity: Option<String> = None;
    let mut compile_out: Option<PathBuf> = None;
    let mut json = false;

    let mut index = 0usize;
    while let Some(arg) = arguments.get(index) {
        index = index.saturating_add(1);
        match arg.as_str() {
            "--store" => {
                let value = next_value(arguments, &mut index, "--store")?;
                if store.replace(PathBuf::from(value)).is_some() {
                    return Err(super::args::Usage("--store is repeated".to_owned()));
                }
            }
            "--from-chaoscontrol" => {
                let value = next_value(arguments, &mut index, "--from-chaoscontrol")?;
                if from_chaoscontrol.replace(PathBuf::from(value)).is_some() {
                    return Err(super::args::Usage(
                        "--from-chaoscontrol is repeated".to_owned(),
                    ));
                }
            }
            "--rule-id" => {
                let value = next_value(arguments, &mut index, "--rule-id")?;
                if rule_id.replace(value.to_owned()).is_some() {
                    return Err(super::args::Usage("--rule-id is repeated".to_owned()));
                }
            }
            "--pattern" => {
                let value = next_value(arguments, &mut index, "--pattern")?;
                if pattern.replace(value.to_owned()).is_some() {
                    return Err(super::args::Usage("--pattern is repeated".to_owned()));
                }
            }
            "--rationale" => {
                let value = next_value(arguments, &mut index, "--rationale")?;
                if rationale.replace(value.to_owned()).is_some() {
                    return Err(super::args::Usage("--rationale is repeated".to_owned()));
                }
            }
            "--scope" => {
                let value = next_value(arguments, &mut index, "--scope")?;
                if scope.replace(value.to_owned()).is_some() {
                    return Err(super::args::Usage("--scope is repeated".to_owned()));
                }
            }
            "--replacement" => {
                let value = next_value(arguments, &mut index, "--replacement")?;
                if replacement.replace(value.to_owned()).is_some() {
                    return Err(super::args::Usage("--replacement is repeated".to_owned()));
                }
            }
            "--seed" => {
                let value = next_value(arguments, &mut index, "--seed")?;
                let parsed = value.parse::<u64>().map_err(|_| {
                    super::args::Usage("--seed must be a non-negative integer".to_owned())
                })?;
                if seed.replace(parsed).is_some() {
                    return Err(super::args::Usage("--seed is repeated".to_owned()));
                }
            }
            "--severity" => {
                let value = next_value(arguments, &mut index, "--severity")?;
                if !matches!(value, "error" | "warning") {
                    return Err(super::args::Usage(
                        "--severity must be `error` or `warning`".to_owned(),
                    ));
                }
                if severity.replace(value.to_owned()).is_some() {
                    return Err(super::args::Usage("--severity is repeated".to_owned()));
                }
            }
            "--compile-out" => {
                let value = next_value(arguments, &mut index, "--compile-out")?;
                if compile_out.replace(PathBuf::from(value)).is_some() {
                    return Err(super::args::Usage("--compile-out is repeated".to_owned()));
                }
            }
            "--json" => {
                json = true;
            }
            other => {
                return Err(super::args::Usage(format!("unknown argument {other}")));
            }
        }
    }

    let store = store.ok_or_else(|| super::args::Usage("--store is required".to_owned()))?;

    let source = if let Some(report_path) = from_chaoscontrol {
        if rule_id.is_some() || pattern.is_some() || rationale.is_some() {
            return Err(super::args::Usage(
                "cannot combine --from-chaoscontrol with manual --rule-id/--pattern/--rationale"
                    .to_owned(),
            ));
        }
        IncidentInputSource::FromChaosControl(report_path)
    } else {
        let rule_id = rule_id.ok_or_else(|| {
            super::args::Usage(
                "either --from-chaoscontrol or --rule-id + --pattern + --rationale is required"
                    .to_owned(),
            )
        })?;
        let pattern = pattern
            .ok_or_else(|| super::args::Usage("--pattern is required in manual mode".to_owned()))?;
        let rationale = rationale.ok_or_else(|| {
            super::args::Usage("--rationale is required in manual mode".to_owned())
        })?;
        IncidentInputSource::Manual {
            rule_id,
            pattern,
            rationale,
            scope,
            replacement,
            seed,
            severity,
        }
    };

    Ok(MnemeRecordIncidentOptions {
        store,
        source,
        compile_out,
        json,
    })
}

fn next_value<'a>(
    arguments: &'a [String],
    index: &mut usize,
    flag: &str,
) -> Result<&'a str, super::args::Usage> {
    let value = arguments
        .get(*index)
        .ok_or_else(|| super::args::Usage(format!("{flag} needs a value")))?;
    if value.starts_with("--") {
        return Err(super::args::Usage(format!("{flag} needs a value")));
    }
    *index = index.saturating_add(1);
    Ok(value.as_str())
}

/// Executes `mneme-compile-guards` and writes JSON or human output.
pub fn execute_compile_guards(
    options: &MnemeCompileGuardsOptions,
    stdout: &mut dyn std::io::Write,
    stderr: &mut dyn std::io::Write,
) -> i32 {
    match run_compile_guards(options) {
        Ok(output) => {
            if options.json {
                match serde_json::to_string_pretty(&output) {
                    Ok(rendered) => {
                        if writeln!(stdout, "{rendered}").is_err() {
                            return super::EXIT_REFUSED;
                        }
                    }
                    Err(err) => {
                        let _ =
                            writeln!(stderr, "mneme-compile-guards: failed to render JSON: {err}");
                        return super::EXIT_REFUSED;
                    }
                }
            } else {
                let short = output
                    .compiled_blake3
                    .get(..12)
                    .unwrap_or(&output.compiled_blake3);
                let _ = writeln!(
                    stdout,
                    "mneme-compile-guards: compiled {} rule(s) from {} playbook entry/entries -> {} (blake3={short})",
                    output.rule_count, output.source_playbook_entries, output.out_path
                );
            }
            super::EXIT_OK
        }
        Err(error) => {
            if options.json {
                let payload = serde_json::json!({
                    "schema": MNEME_COMPILED_GUARDS_SCHEMA_V1,
                    "ok": false,
                    "error": error,
                });
                let _ = writeln!(stderr, "{payload}");
            } else {
                let _ = writeln!(stderr, "mneme-compile-guards: error: {error}");
            }
            super::EXIT_REFUSED
        }
    }
}

fn run_compile_guards(
    options: &MnemeCompileGuardsOptions,
) -> Result<MnemeCompileGuardsOutput, String> {
    let entries = load_playbook_store_entries(&options.store)?;
    let pack = compile_mneme_guards_with_options(&entries, options.promote_legacy);
    write_compiled_guard_pack(&options.out, &pack)?;
    Ok(MnemeCompileGuardsOutput {
        schema: pack.schema,
        compiled_blake3: pack.compiled_blake3,
        source_playbook_entries: pack.source_playbook_entries,
        rule_count: pack.rules.len(),
        store_path: options.store.display().to_string(),
        out_path: options.out.display().to_string(),
        rules: pack.rules,
    })
}

/// Executes `mneme-record-incident` and writes JSON or human output.
pub fn execute_record_incident(
    options: &MnemeRecordIncidentOptions,
    stdout: &mut dyn std::io::Write,
    stderr: &mut dyn std::io::Write,
) -> i32 {
    match run_record_incident(options) {
        Ok(output) => {
            if options.json {
                match serde_json::to_string_pretty(&output) {
                    Ok(rendered) => {
                        if writeln!(stdout, "{rendered}").is_err() {
                            return super::EXIT_REFUSED;
                        }
                    }
                    Err(err) => {
                        let _ = writeln!(
                            stderr,
                            "mneme-record-incident: failed to render JSON: {err}"
                        );
                        return super::EXIT_REFUSED;
                    }
                }
            } else {
                let guard_id = output
                    .entry
                    .executable_guard
                    .as_ref()
                    .map_or("<none>", |guard| guard.rule_id.as_str());
                let _ = writeln!(
                    stdout,
                    "mneme-record-incident: recorded `{guard_id}` into {} ({} total entries)",
                    output.store_path, output.total_store_entries
                );
                if let (Some(out_path), Some(blake3), Some(count)) = (
                    &output.compiled_out_path,
                    &output.compiled_blake3,
                    output.compiled_rule_count,
                ) {
                    let short = blake3.get(..12).unwrap_or(blake3);
                    let _ = writeln!(
                        stdout,
                        "  compiled: {} rule(s) -> {} (blake3={short})",
                        count, out_path
                    );
                }
            }
            super::EXIT_OK
        }
        Err(error) => {
            if options.json {
                let payload = serde_json::json!({
                    "schema": MNEME_RECORD_INCIDENT_SCHEMA_V1,
                    "ok": false,
                    "error": error,
                });
                let _ = writeln!(stderr, "{payload}");
            } else {
                let _ = writeln!(stderr, "mneme-record-incident: error: {error}");
            }
            super::EXIT_REFUSED
        }
    }
}

fn run_record_incident(
    options: &MnemeRecordIncidentOptions,
) -> Result<MnemeRecordIncidentOutput, String> {
    let entry = match &options.source {
        IncidentInputSource::FromChaosControl(report_path) => {
            let raw = read_bounded_utf8(report_path)?;
            incident_from_chaoscontrol_report(&raw)?
        }
        IncidentInputSource::Manual {
            rule_id,
            pattern,
            rationale,
            scope,
            replacement,
            seed,
            severity,
        } => build_manual_incident_entry(&ManualIncidentSpec {
            rule_id,
            match_pattern: pattern,
            rationale,
            scope_glob: scope.as_deref(),
            replacement_hint: replacement.as_deref(),
            seed: *seed,
            severity: severity.as_deref(),
        })?,
    };

    let existing = if options.store.exists() {
        load_playbook_store_entries(&options.store)?
    } else {
        Vec::new()
    };
    let merged_entries = merge_playbook_entries(&existing, std::slice::from_ref(&entry));
    let payload = MnemePlaybookPayloadV1 {
        schema: MNEME_PLAYBOOK_ENTRY_SCHEMA_V1.to_owned(),
        gate_digest: entry.entry_digest.clone(),
        diff_base: "incident".to_owned(),
        entry_count: merged_entries.len(),
        entries: merged_entries.clone(),
    };
    write_playbook_payload(&options.store, &payload)?;

    let (compiled_out_path, compiled_blake3, compiled_rule_count) =
        if let Some(ref out_path) = options.compile_out {
            let pack = compile_mneme_guards(&merged_entries);
            write_compiled_guard_pack(out_path, &pack)?;
            (
                Some(out_path.display().to_string()),
                Some(pack.compiled_blake3),
                Some(pack.rules.len()),
            )
        } else {
            (None, None, None)
        };

    Ok(MnemeRecordIncidentOutput {
        schema: MNEME_RECORD_INCIDENT_SCHEMA_V1.to_owned(),
        store_path: options.store.display().to_string(),
        total_store_entries: merged_entries.len(),
        entry,
        compiled_out_path,
        compiled_blake3,
        compiled_rule_count,
    })
}

/// Loads playbook entries from either a `MnemePlaybookPayloadV1` envelope or a
/// bare JSON array of [`MnemePlaybookFailureEntry`] records.
pub(super) fn load_playbook_store_entries(
    store_path: &Path,
) -> Result<Vec<MnemePlaybookFailureEntry>, String> {
    let raw = read_bounded_utf8(store_path)?;
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    if let Ok(payload) = serde_json::from_str::<MnemePlaybookPayloadV1>(&raw) {
        return Ok(payload.entries);
    }
    serde_json::from_str::<Vec<MnemePlaybookFailureEntry>>(&raw).map_err(|err| {
        format!(
            "failed to parse playbook store {}: {err}",
            store_path.display()
        )
    })
}

/// Loads and validates a `mneme-compiled-guards.v1` JSON file from disk.
pub(super) fn load_compiled_guard_pack(path: &Path) -> Result<CompiledMnemeGuardPack, String> {
    let raw = read_bounded_utf8(path)?;
    let pack: CompiledMnemeGuardPack = serde_json::from_str(&raw).map_err(|err| {
        format!(
            "failed to parse compiled mneme guards {}: {err}",
            path.display()
        )
    })?;
    if pack.schema != MNEME_COMPILED_GUARDS_SCHEMA_V1 {
        return Err(format!(
            "unexpected compiled mneme guards schema `{}` in {} (expected `{}`)",
            pack.schema,
            path.display(),
            MNEME_COMPILED_GUARDS_SCHEMA_V1
        ));
    }
    Ok(pack)
}

/// Atomically publishes a [`CompiledMnemeGuardPack`] via temp-file + fsync + rename.
pub(super) fn write_compiled_guard_pack(
    path: &Path,
    pack: &CompiledMnemeGuardPack,
) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create {}: {err}", parent.display()))?;
    }
    let mut encoded = serde_json::to_string_pretty(pack)
        .map_err(|err| format!("failed to serialize compiled mneme guards: {err}"))?;
    encoded.push('\n');

    let spec = AtomicPublishSpec {
        stage_prefix: ".mneme-compiled-guards",
        stage_seq: None,
        file_mode: GUARD_FILE_MODE,
        stage_attempts: DEFAULT_STAGE_ATTEMPTS,
        max_payload_bytes: MAX_COMPILED_PACK_BYTES,
        max_payload_label: u64::try_from(MAX_COMPILED_PACK_BYTES).unwrap_or(u64::MAX),
        invalid_leaf_prefix: "compiled guards path",
        open_dir_prefix: "failed to open compiled guards directory",
        prepare_dir_prefix: "failed to prepare compiled guards directory",
        persist_prefix: "failed to persist compiled mneme guards",
    };
    publish_atomic_bytes(path, encoded.as_bytes(), &spec)
}

/// Returns `~/.cache/vein/mneme-compiled-guards.json` when `$HOME` is set.
pub(super) fn default_mneme_guards_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    if home.is_empty() {
        return None;
    }
    Some(PathBuf::from(home).join(DEFAULT_MNEME_GUARDS_CACHE_REL))
}

fn read_bounded_utf8(path: &Path) -> Result<String, String> {
    let file = std::fs::File::open(path)
        .map_err(|err| format!("failed to open {}: {err}", path.display()))?;
    let limit = u64::try_from(MAX_INPUT_FILE_BYTES).unwrap_or(u64::MAX);
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
    if bytes.len() > MAX_INPUT_FILE_BYTES {
        return Err(format!(
            "{} exceeds {MAX_INPUT_FILE_BYTES} byte bound",
            path.display()
        ));
    }
    String::from_utf8(bytes).map_err(|_| format!("{} is not valid UTF-8", path.display()))
}
