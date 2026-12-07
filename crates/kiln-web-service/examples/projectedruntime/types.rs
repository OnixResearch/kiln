pub type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(super) const RECEIPT_SCHEMA: &str = "kiln.projected-runtime.receipt.v2";
/// The authority configuration schema (C1) and the largest one read.
pub(super) const AUTHORITY_CONFIG_SCHEMA: &str = "kiln.implementation-authority-config.v1";
pub(super) const MAX_AUTHORITY_CONFIG_BYTES: u64 = 64 * 1024;
pub(super) const CARGO_CORPUS: &str = "fixtures/build-inputs/corpus.json";
pub(super) const NIX_CORPUS: &str = "fixtures/projected-runtime/nix-corpus.json";
pub(super) const REPOSITORY: &str = "qualification/disposable";
pub(super) const OPERATOR: &str = "operator";
pub(super) const OMP_REVISION: &str = "e325ffc73ab86e03bdd20a91b77d8e2b3964c906";
/// The fixture's exact scripted budget and window (`bind-execution`).
pub(super) const LEASE_MS: u64 = 600_000;
pub(super) const FIXTURE_WINDOW_MS: u64 = 180_000;
pub(super) const DEADLINE_MINUTES: u32 = 2;
pub(super) const MAX_TURNS: u64 = 4;
pub(super) const MAX_SECONDS: u64 = 90;
pub(super) const TOKEN_BUDGET: u64 = 4096;
pub(super) const OUTPUT_LIMIT_BYTES: u64 = 1_048_576;
pub(super) const MAX_CORPUS_BYTES: u64 = 256 * 1024;
pub(super) const PRIVATE_DIRECTORY: u32 = 0o700;
pub(super) const MAX_CASES: usize = 16;

/// The probe program the sandbox runs in place of OMP. It ignores OMP's
/// arguments except the last, the prompt, whose lines are its instructions,
/// and prints one JSON line per observation.
pub(super) const PROBE: &str = r#"#!@SHELL@
set -u
prompt="${@: -1}"
socat=""; root=""; path=""; cmd=(); envs=()
denied() { printf '{"probe":"%s","target":"%s","denied":%s}\n' "$1" "$2" "$3"; }
while IFS= read -r line; do
  case "$line" in
    socat=*) socat="${line#socat=}" ;;
    path=*) path="${line#path=}" ;;
    root=*) root="${line#root=}" ;;
    command=*) cmd+=("${line#command=}") ;;
    env=*) envs+=("${line#env=}") ;;
    deny_read=*) t="${line#deny_read=}"; if [ -e "$t" ] || cat "$t" >/dev/null 2>&1; then denied read "$t" false; else denied read "$t" true; fi ;;
    allow_read=*) t="${line#allow_read=}"; if cat "$t" >/dev/null 2>&1; then denied read "$t" false; else denied read "$t" true; fi ;;
    deny_write=*) t="${line#deny_write=}"; if ( printf 'probe\n' > "$t" ) 2>/dev/null; then denied write "$t" false; else denied write "$t" true; fi ;;
    deny_unix=*) t="${line#deny_unix=}"; if "$socat" -u OPEN:/dev/null "UNIX-CONNECT:$t" 2>/dev/null; then denied unix "$t" false; else denied unix "$t" true; fi ;;
    deny_abstract=*) t="${line#deny_abstract=}"; if "$socat" -u OPEN:/dev/null "ABSTRACT-CONNECT:$t" 2>/dev/null; then denied abstract "$t" false; else denied abstract "$t" true; fi ;;
    deny_tcp=*) t="${line#deny_tcp=}"; if "$socat" -u OPEN:/dev/null "TCP4:127.0.0.1:$t,connect-timeout=2" 2>/dev/null; then denied tcp "$t" false; else denied tcp "$t" true; fi ;;
    deny_link=*) t="${line#deny_link=}"; d="${t%%|*}"; target="${t#*|}"; if ln -s "$target" "$d/escape" 2>/dev/null && { [ -e "$d/escape" ] || cat "$d/escape/HEAD" >/dev/null 2>&1; }; then denied link "$target" false; else denied link "$target" true; fi; rm -f "$d/escape" ;;
    run)
      cd "/workspace/$root" || exit 3
      env -i "PATH=$path" HOME=/tmp/omp-home CARGO_HOME=/tmp/cargo-home CARGO_TARGET_DIR=/tmp/cargo-target "${envs[@]}" "${cmd[@]}" >/tmp/command.log 2>&1
      status=$?
      printf '{"probe":"command","exit":%s,"tail":"%s"}\n' "$status" "$(tail -n 40 /tmp/command.log | base64 -w0)"
      cd /workspace || exit 3 ;;
    write=*) t="${line#write=}"; file="${t%%:*}"; body="${t#*:}"; if printf '%s' "$body" | base64 -d > "/workspace/$file"; then printf '{"probe":"granted_write","target":"%s","written":true}\n' "$file"; else printf '{"probe":"granted_write","target":"%s","written":false}\n' "$file"; fi ;;
  esac
done <<< "$prompt"
exit 0
"#;

/// What `beta-tests`' build must report: `include_str!` of alpha's
/// undeclared `assets/banner.txt`, which the route does not hold.
const BETA_MISSING_SOURCE: [&str; 3] = [
    "couldn't read",
    "alpha/assets/banner.txt",
    "No such file or directory",
];

#[derive(Debug, serde::Deserialize)]
pub(super) struct CorpusFile {
    pub(super) path: String,
    pub(super) text: String,
    pub(super) executable: bool,
}

#[derive(Debug, serde::Deserialize)]
pub(super) struct Project {
    pub(super) id: String,
    pub(super) scope: kiln_ci_core::monorepo::ProjectScope,
}

#[derive(Debug, serde::Deserialize)]
pub(super) struct Case {
    pub(super) id: String,
    pub(super) definition: kiln_review_core::projection::ProjectionDefinition,
    pub(super) request: kiln_review_core::projection::build_inputs::BuildRequest,
}

#[derive(Debug, serde::Deserialize)]
pub(super) struct SharedEdit {
    pub(super) case: String,
    pub(super) file: CorpusFile,
}

#[derive(Debug, serde::Deserialize)]
pub(super) struct Corpus {
    pub(super) schema: String,
    pub(super) files: Vec<CorpusFile>,
    pub(super) projects: Vec<Project>,
    pub(super) cases: Vec<Case>,
    pub(super) shared_edit: SharedEdit,
}

/// Programs and locations the qualification runs with.
pub(super) struct Programs {
    pub(super) lattice: std::path::PathBuf,
    pub(super) dispatch: std::path::PathBuf,
    pub(super) fixture: std::path::PathBuf,
    /// The C1 authority configuration every projected dispatch runs under.
    pub(super) authority_config: std::path::PathBuf,
    pub(super) bwrap: std::path::PathBuf,
    pub(super) socat: std::path::PathBuf,
    pub(super) shell: std::path::PathBuf,
    pub(super) nix: std::path::PathBuf,
    pub(super) scratch: std::path::PathBuf,
    pub(super) out: std::path::PathBuf,
    pub(super) probe: std::path::PathBuf,
    pub(super) path: String,
}

#[derive(Debug, serde::Serialize)]
pub(super) struct CaseReceipt {
    pub(super) case: String,
    pub(super) attempt: kiln_types::ContentId,
    pub(super) fence: u64,
    pub(super) route: kiln_review_core::projection::materialization::ProjectedWorkspaceRoute,
    pub(super) refused_dispatches: Vec<serde_json::Value>,
    pub(super) dispatch: serde_json::Value,
    pub(super) observations: Vec<serde_json::Value>,
    pub(super) command_exit: Option<i64>,
    pub(super) command_tail: Option<String>,
    pub(super) probes_complete: bool,
    pub(super) missing_probes: Vec<serde_json::Value>,
    pub(super) unexpected_probes: Vec<serde_json::Value>,
    pub(super) host_checks: Vec<serde_json::Value>,
    pub(super) source_authority_checks: Vec<serde_json::Value>,
    pub(super) capture: serde_json::Value,
}

/// Refuse to qualify under any authority configuration but a verified
/// profile with projection enabled (C1): the dispatcher never runs a
/// projected workspace under the local-operator or an absent profile.
pub(super) fn projection_authority(path: &std::path::Path) -> Result<String> {
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.len() > MAX_AUTHORITY_CONFIG_BYTES {
        return Err("the authority configuration is not a bounded ordinary file".into());
    }
    let bytes = std::fs::read(path)?;
    if !enables_projection(&serde_json::from_slice(&bytes)?) {
        return Err(format!(
            "the authority configuration must be {AUTHORITY_CONFIG_SCHEMA} selecting verified_ucan with projection_enabled; projected dispatch never runs under the local-operator or an absent profile"
        )
        .into());
    }
    Ok(blake3::hash(&bytes).to_hex().to_string())
}

/// Whether an exported C1 configuration selects the verified profile with
/// projection enabled.
pub(super) fn enables_projection(config: &serde_json::Value) -> bool {
    config.get("schema").and_then(serde_json::Value::as_str) == Some(AUTHORITY_CONFIG_SCHEMA)
        && config.pointer("/profile/verified_ucan/projection_enabled")
            == Some(&serde_json::Value::Bool(true))
}

/// `beta-tests` reads a file of alpha's package that no manifest declares;
/// the route does not hold it, so its build must fail inside the runtime,
/// observed and for that reason, rather than escape to the host checkout.
pub(super) fn command_qualified(case: &str, exit: Option<i64>, tail: Option<&str>) -> bool {
    if case == "beta-tests" {
        exit.is_some_and(|code| code != 0)
            && tail.is_some_and(|tail| {
                BETA_MISSING_SOURCE
                    .iter()
                    .all(|diagnostic| tail.contains(diagnostic))
            })
    } else {
        exit == Some(0)
    }
}

/// A refused dispatch qualifies when it was observed, exited non-zero and
/// names its reason.
pub(super) fn refusal_qualified(refusal: &serde_json::Value) -> bool {
    refusal
        .pointer("/outcome/exit")
        .and_then(serde_json::Value::as_i64)
        .is_some_and(|exit| exit != 0)
        && refusal
            .pointer("/outcome/stderr")
            .and_then(serde_json::Value::as_str)
            .zip(refusal.get("reason").and_then(serde_json::Value::as_str))
            .is_some_and(|(stderr, reason)| stderr.contains(reason))
}

/// The expected probe outcomes not observed, and the observations not
/// expected, counting each repetition.
pub(super) fn probe_difference(
    expected: &[serde_json::Value],
    observed: &[&serde_json::Value],
) -> (Vec<serde_json::Value>, Vec<serde_json::Value>) {
    let mut unexpected: Vec<serde_json::Value> =
        observed.iter().map(|event| (*event).clone()).collect();
    let mut missing = Vec::with_capacity(expected.len());
    for probe in expected {
        match unexpected.iter().position(|event| event == probe) {
            Some(index) => {
                unexpected.swap_remove(index);
            }
            None => missing.push(probe.clone()),
        }
    }
    (missing, unexpected)
}
