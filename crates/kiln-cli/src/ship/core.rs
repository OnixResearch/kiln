//! Pure FCIS core for `kiln ship` — Nix-free atomic Mantle service bundle deployer.
//!
//! Validates CLI arguments and Mantle store paths, builds canonical deterministic
//! [`ShipPlan`]s and [`ShipReceipt`]s with BLAKE3 digests, and renders human or
//! JSON output without performing any I/O.

use std::path::PathBuf;

/// Required prefix for every Mantle store path.
pub(crate) const MANTLE_STORE_PREFIX: &str = "/mantle/store/";

/// Forbidden Nix store prefix (rejected fail-closed by `kiln ship`).
pub(crate) const NIX_STORE_PREFIX: &str = "/nix/store/";

/// Canonical schema identifier for `ShipPlan` JSON payloads.
pub(crate) const SHIP_PLAN_SCHEMA: &str = "kiln.ship-plan.v1";

/// Canonical schema identifier for `ShipReceipt` JSON payloads.
pub(crate) const SHIP_RECEIPT_SCHEMA: &str = "kiln.ship-receipt.v1";

/// Required hex character length for a BLAKE3 digest.
pub(crate) const BLAKE3_HEX_LEN: usize = 64;

/// Maximum accepted byte length for a Mantle store path.
pub(crate) const MAX_STORE_PATH_BYTES: usize = 512;

/// Maximum accepted byte length for a service name.
pub(crate) const MAX_SERVICE_BYTES: usize = 128;

/// Maximum accepted byte length for a target host name.
pub(crate) const MAX_HOST_BYTES: usize = 64;

/// Maximum accepted byte length for an SLO probe URL.
pub(crate) const MAX_URL_BYTES: usize = 512;

/// Prefix length (in hex chars) used for receipt filenames.
pub(crate) const RECEIPT_FILENAME_DIGEST_PREFIX_LEN: usize = 16;

/// Shell metacharacters forbidden inside store paths, service names, and hosts.
const FORBIDDEN_METACHARS: &[u8] = b";|&$`()<>\\'\"*?[]{}!~#=\0";

/// Domain separator for deterministic `ShipPlan` BLAKE3 digests.
const PLAN_DIGEST_DOMAIN: &[u8] = b"kiln.ship-plan.v1\0";

/// Domain separator for deterministic `ShipReceipt` BLAKE3 digests.
const RECEIPT_DIGEST_DOMAIN: &[u8] = b"kiln.ship-receipt.v1\0";

pub(crate) const USAGE: &str = "\
usage: kiln ship <service> --store-path </mantle/store/...> --binary-blake3 <64-hex> --host <host> [--fence <N>] [--slo-url <url>] [--cas-peers <path>] [--receipt-dir <path>] [--dry-run] [--json]

Plan, verify, and atomically stage a Nix-free Mantle service bundle deployment.

required arguments:
  <service>                     target service identifier (e.g. kiln-web-service)
  --store-path <path>           Mantle store path (must start with /mantle/store/; /nix/store/ rejected)
  --binary-blake3 <64-hex>      expected 64-character hex BLAKE3 digest of the service binary
  --host <host>                 target fleet host identity

options:
  --fence <N>                   optional Kiln claim fence token (must be > 0)
  --slo-url <url>               optional post-swap HTTP/HTTPS SLO verification endpoint
  --cas-peers <path>            optional path to Mantle CAS peer list for replication
  --receipt-dir <path>          optional directory to atomically write ShipReceipt JSON
  --dry-run                     validate and emit canonical ShipPlan without staging
  --json                        emit structured JSON output
  -h, --help                    print this help text";

/// Parsed CLI action for `kiln ship`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Action {
    Help,
    Ship(ShipArgs),
}

/// Validated CLI arguments for `kiln ship`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ShipArgs {
    pub(crate) service: String,
    pub(crate) store_path: String,
    pub(crate) binary_blake3: String,
    pub(crate) host: String,
    pub(crate) fence: Option<u64>,
    pub(crate) slo_url: Option<String>,
    pub(crate) cas_peers: Option<PathBuf>,
    pub(crate) receipt_dir: Option<PathBuf>,
    pub(crate) dry_run: bool,
    pub(crate) is_json: bool,
}

/// Usage/argument parsing error for `kiln ship`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ParseError {
    Usage(String),
}

/// Typed fail-closed validation error for [`ShipArgs`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "error", content = "detail", rename_all = "snake_case")]
pub(crate) enum ValidationError {
    InvalidService { service: String, reason: String },
    NixStorePathForbidden { path: String, reason: String },
    InvalidStorePath { path: String, reason: String },
    InvalidBinaryBlake3 { value: String, reason: String },
    InvalidHost { host: String, reason: String },
    InvalidFence { fence: u64, reason: String },
    InvalidSloUrl { url: String, reason: String },
}

impl ValidationError {
    #[must_use]
    pub(crate) fn summary(&self) -> String {
        match self {
            Self::InvalidService { service, reason } => {
                format!("FAIL: invalid service {service:?}: {reason}")
            }
            Self::NixStorePathForbidden { path, reason } => {
                format!("FAIL: forbidden Nix store path {path:?}: {reason}")
            }
            Self::InvalidStorePath { path, reason } => {
                format!("FAIL: invalid Mantle store path {path:?}: {reason}")
            }
            Self::InvalidBinaryBlake3 { value, reason } => {
                format!("FAIL: invalid --binary-blake3 {value:?}: {reason}")
            }
            Self::InvalidHost { host, reason } => {
                format!("FAIL: invalid --host {host:?}: {reason}")
            }
            Self::InvalidFence { fence, reason } => {
                format!("FAIL: invalid --fence {fence}: {reason}")
            }
            Self::InvalidSloUrl { url, reason } => {
                format!("FAIL: invalid --slo-url {url:?}: {reason}")
            }
        }
    }
}

/// Canonical ordered deployment steps in a `kiln ship` plan.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ShipStep {
    VerifyDigest,
    VerifyFence,
    PushToCasPeers,
    StageBundle,
    AtomicSwap,
    VerifySlo,
    EmitReceipt,
    RollbackOnFailure,
}

impl ShipStep {
    #[must_use]
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::VerifyDigest => "verify_digest",
            Self::VerifyFence => "verify_fence",
            Self::PushToCasPeers => "push_to_cas_peers",
            Self::StageBundle => "stage_bundle",
            Self::AtomicSwap => "atomic_swap",
            Self::VerifySlo => "verify_slo",
            Self::EmitReceipt => "emit_receipt",
            Self::RollbackOnFailure => "rollback_on_failure",
        }
    }

    #[must_use]
    pub(crate) const fn description(self) -> &'static str {
        match self {
            Self::VerifyDigest => "verify Mantle store bundle BLAKE3 digest",
            Self::VerifyFence => "verify Kiln claim fence token is active and non-zero",
            Self::PushToCasPeers => "replicate Mantle bundle to configured CAS peers",
            Self::StageBundle => "stage verified bundle into target host staging slot",
            Self::AtomicSwap => "atomically swap live service symlink to staged bundle",
            Self::VerifySlo => "probe post-swap service SLO endpoint",
            Self::EmitReceipt => "emit deterministic kiln.ship-receipt.v1 JSON receipt",
            Self::RollbackOnFailure => "restore previous service generation on any step failure",
        }
    }
}

/// One planned step entry inside a [`ShipPlan`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ShipStepRecord {
    pub(crate) order: u8,
    pub(crate) step: ShipStep,
    pub(crate) required: bool,
    pub(crate) description: String,
}

/// Deterministic deployment plan emitted by `kiln ship --dry-run`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ShipPlan {
    pub(crate) schema: String,
    pub(crate) service: String,
    pub(crate) store_path: String,
    pub(crate) binary_blake3: String,
    pub(crate) host: String,
    pub(crate) fence: Option<u64>,
    pub(crate) slo_url: Option<String>,
    pub(crate) cas_peers: Option<String>,
    pub(crate) receipt_dir: Option<String>,
    pub(crate) dry_run: bool,
    pub(crate) steps: Vec<ShipStepRecord>,
    pub(crate) plan_digest: String,
}

impl ShipPlan {
    /// Recompute the deterministic BLAKE3 digest of this plan and check equality.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn verify_digest(&self) -> bool {
        compute_plan_digest(self) == self.plan_digest
    }
}

/// Execution mode recorded in a [`ShipReceipt`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ShipMode {
    DryRun,
    LocalStage,
}

impl ShipMode {
    #[must_use]
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::DryRun => "dry_run",
            Self::LocalStage => "local_stage",
        }
    }
}

/// Overall deployment verdict recorded in a [`ShipReceipt`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ShipVerdict {
    Passed,
    Failed,
}

impl ShipVerdict {
    #[must_use]
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
        }
    }

    #[must_use]
    pub(crate) const fn is_pass(self) -> bool {
        matches!(self, Self::Passed)
    }
}

/// Outcome status of an individual [`ShipStep`] during execution.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ShipStepStatus {
    Passed,
    Staged,
    Skipped,
    Failed,
}

impl ShipStepStatus {
    #[must_use]
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Staged => "staged",
            Self::Skipped => "skipped",
            Self::Failed => "failed",
        }
    }
}

/// One executed step recorded inside a [`ShipReceipt`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ExecutedStep {
    pub(crate) step: ShipStep,
    pub(crate) status: ShipStepStatus,
    pub(crate) detail: String,
}

/// Deterministic receipt emitted by `kiln ship` (`schema: "kiln.ship-receipt.v1"`).
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ShipReceipt {
    pub(crate) schema: String,
    pub(crate) mode: ShipMode,
    pub(crate) verdict: ShipVerdict,
    pub(crate) service: String,
    pub(crate) store_path: String,
    pub(crate) binary_blake3: String,
    pub(crate) host: String,
    pub(crate) fence: Option<u64>,
    pub(crate) slo_url: Option<String>,
    pub(crate) cas_peers: Option<String>,
    pub(crate) plan_digest: String,
    pub(crate) steps: Vec<ExecutedStep>,
    pub(crate) receipt_digest: String,
}

impl ShipReceipt {
    /// Construct a [`ShipReceipt`] with its deterministic BLAKE3 `receipt_digest`.
    #[must_use]
    pub(crate) fn from_plan(
        plan: &ShipPlan,
        mode: ShipMode,
        verdict: ShipVerdict,
        steps: Vec<ExecutedStep>,
    ) -> Self {
        let mut receipt = Self {
            schema: SHIP_RECEIPT_SCHEMA.to_owned(),
            mode,
            verdict,
            service: plan.service.clone(),
            store_path: plan.store_path.clone(),
            binary_blake3: plan.binary_blake3.clone(),
            host: plan.host.clone(),
            fence: plan.fence,
            slo_url: plan.slo_url.clone(),
            cas_peers: plan.cas_peers.clone(),
            plan_digest: plan.plan_digest.clone(),
            steps,
            receipt_digest: String::new(),
        };
        receipt.receipt_digest = compute_receipt_digest(&receipt);
        receipt
    }

    /// Recompute the deterministic BLAKE3 digest of this receipt and check equality.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn verify_digest(&self) -> bool {
        compute_receipt_digest(self) == self.receipt_digest
    }

    /// Canonical filename for persisting this receipt inside `--receipt-dir`.
    #[must_use]
    pub(crate) fn filename(&self) -> String {
        let prefix = self
            .receipt_digest
            .get(..RECEIPT_FILENAME_DIGEST_PREFIX_LEN)
            .unwrap_or(&self.receipt_digest);
        format!("{}-{prefix}.ship-receipt.json", self.service)
    }
}

/// Pure outcome returned to the imperative shell for printing and exit status.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ShipOutcome {
    pub(crate) exit_code: i32,
    pub(crate) stdout: Option<String>,
    pub(crate) stderr: Option<String>,
}

/// Pure argument parser for `kiln ship`.
pub(crate) fn parse_args(arguments: impl Iterator<Item = String>) -> Result<Action, ParseError> {
    let mut iter = arguments;
    let mut service: Option<String> = None;
    let mut store_path: Option<String> = None;
    let mut binary_blake3: Option<String> = None;
    let mut host: Option<String> = None;
    let mut fence: Option<u64> = None;
    let mut slo_url: Option<String> = None;
    let mut cas_peers: Option<PathBuf> = None;
    let mut receipt_dir: Option<PathBuf> = None;
    let mut dry_run = false;
    let mut is_json = false;
    let mut saw_any_arg = false;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" | "help" => {
                if !saw_any_arg {
                    return Ok(Action::Help);
                }
                return Err(ParseError::Usage(USAGE.to_owned()));
            }
            "--store-path" => {
                let Some(value) = iter.next() else {
                    return Err(ParseError::Usage(format!(
                        "--store-path requires a Mantle store path\n\n{USAGE}"
                    )));
                };
                store_path = Some(value);
            }
            "--binary-blake3" => {
                let Some(value) = iter.next() else {
                    return Err(ParseError::Usage(format!(
                        "--binary-blake3 requires a 64-character hex digest\n\n{USAGE}"
                    )));
                };
                binary_blake3 = Some(value);
            }
            "--host" => {
                let Some(value) = iter.next() else {
                    return Err(ParseError::Usage(format!(
                        "--host requires a target host value\n\n{USAGE}"
                    )));
                };
                host = Some(value);
            }
            "--fence" => {
                let Some(value) = iter.next() else {
                    return Err(ParseError::Usage(format!(
                        "--fence requires a positive integer fence token\n\n{USAGE}"
                    )));
                };
                let parsed = value.parse::<u64>().map_err(|_| {
                    ParseError::Usage(format!(
                        "invalid --fence {value:?}: expected positive integer\n\n{USAGE}"
                    ))
                })?;
                fence = Some(parsed);
            }
            "--slo-url" => {
                let Some(value) = iter.next() else {
                    return Err(ParseError::Usage(format!(
                        "--slo-url requires an HTTP/HTTPS URL\n\n{USAGE}"
                    )));
                };
                slo_url = Some(value);
            }
            "--cas-peers" => {
                let Some(value) = iter.next() else {
                    return Err(ParseError::Usage(format!(
                        "--cas-peers requires a file path\n\n{USAGE}"
                    )));
                };
                if value.is_empty() {
                    return Err(ParseError::Usage(format!(
                        "--cas-peers path must not be empty\n\n{USAGE}"
                    )));
                }
                cas_peers = Some(PathBuf::from(value));
            }
            "--receipt-dir" => {
                let Some(value) = iter.next() else {
                    return Err(ParseError::Usage(format!(
                        "--receipt-dir requires a directory path\n\n{USAGE}"
                    )));
                };
                if value.is_empty() {
                    return Err(ParseError::Usage(format!(
                        "--receipt-dir path must not be empty\n\n{USAGE}"
                    )));
                }
                receipt_dir = Some(PathBuf::from(value));
            }
            "--dry-run" => {
                dry_run = true;
            }
            "--json" => {
                is_json = true;
            }
            flag if flag.starts_with('-') => {
                return Err(ParseError::Usage(format!(
                    "unknown option: {flag}\n\n{USAGE}"
                )));
            }
            positional => {
                if service.is_some() {
                    return Err(ParseError::Usage(format!(
                        "unexpected extra positional argument: {positional}\n\n{USAGE}"
                    )));
                }
                service = Some(positional.to_owned());
            }
        }
        saw_any_arg = true;
    }

    let Some(service) = service else {
        return Err(ParseError::Usage(format!(
            "missing required <service> argument\n\n{USAGE}"
        )));
    };
    let Some(store_path) = store_path else {
        return Err(ParseError::Usage(format!(
            "missing required --store-path argument\n\n{USAGE}"
        )));
    };
    let Some(binary_blake3) = binary_blake3 else {
        return Err(ParseError::Usage(format!(
            "missing required --binary-blake3 argument\n\n{USAGE}"
        )));
    };
    let Some(host) = host else {
        return Err(ParseError::Usage(format!(
            "missing required --host argument\n\n{USAGE}"
        )));
    };

    Ok(Action::Ship(ShipArgs {
        service,
        store_path,
        binary_blake3,
        host,
        fence,
        slo_url,
        cas_peers,
        receipt_dir,
        dry_run,
        is_json,
    }))
}

/// Validate all domain invariants on [`ShipArgs`], failing closed on any violation.
pub(crate) fn validate_args(args: &ShipArgs) -> Result<(), ValidationError> {
    validate_service_name(&args.service)?;
    validate_mantle_store_path(&args.store_path)?;
    validate_binary_blake3(&args.binary_blake3)?;
    validate_host_name(&args.host)?;
    if let Some(fence) = args.fence
        && fence == 0
    {
        return Err(ValidationError::InvalidFence {
            fence,
            reason: "claim fence token must be greater than zero".to_owned(),
        });
    }
    if let Some(url) = &args.slo_url {
        validate_slo_url(url)?;
    }
    Ok(())
}

/// Validate a Mantle store path: reject `/nix/store/`, require `/mantle/store/`,
/// and forbid traversal, whitespace, control bytes, and shell metacharacters.
pub(crate) fn validate_mantle_store_path(path: &str) -> Result<(), ValidationError> {
    if path.is_empty() {
        return Err(ValidationError::InvalidStorePath {
            path: path.to_owned(),
            reason: "store path must not be empty".to_owned(),
        });
    }
    if path.len() > MAX_STORE_PATH_BYTES {
        return Err(ValidationError::InvalidStorePath {
            path: path.to_owned(),
            reason: format!("store path exceeds maximum length of {MAX_STORE_PATH_BYTES} bytes"),
        });
    }
    if !path.is_ascii() {
        return Err(ValidationError::InvalidStorePath {
            path: path.to_owned(),
            reason: "store path must be ASCII".to_owned(),
        });
    }
    if path.starts_with(NIX_STORE_PREFIX) || path == "/nix/store" {
        return Err(ValidationError::NixStorePathForbidden {
            path: path.to_owned(),
            reason: "kiln ship is Nix-free and forbids /nix/store/ paths; use /mantle/store/"
                .to_owned(),
        });
    }
    let Some(remainder) = path.strip_prefix(MANTLE_STORE_PREFIX) else {
        return Err(ValidationError::InvalidStorePath {
            path: path.to_owned(),
            reason: format!("store path must start with {MANTLE_STORE_PREFIX}"),
        });
    };
    if remainder.is_empty() || remainder.starts_with('/') {
        return Err(ValidationError::InvalidStorePath {
            path: path.to_owned(),
            reason: "store path must name a bundle entry under /mantle/store/".to_owned(),
        });
    }
    for byte in path.bytes() {
        if byte.is_ascii_control() || byte.is_ascii_whitespace() {
            return Err(ValidationError::InvalidStorePath {
                path: path.to_owned(),
                reason: "store path must not contain whitespace or control characters".to_owned(),
            });
        }
        if FORBIDDEN_METACHARS.contains(&byte) {
            return Err(ValidationError::InvalidStorePath {
                path: path.to_owned(),
                reason: format!(
                    "store path contains forbidden metacharacter '{}'",
                    char::from(byte)
                ),
            });
        }
    }
    for segment in remainder.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(ValidationError::InvalidStorePath {
                path: path.to_owned(),
                reason: "store path must not contain empty or traversal segments".to_owned(),
            });
        }
    }
    Ok(())
}

/// Validate a 64-character hex BLAKE3 digest.
pub(crate) fn validate_binary_blake3(digest: &str) -> Result<(), ValidationError> {
    if digest.len() != BLAKE3_HEX_LEN {
        return Err(ValidationError::InvalidBinaryBlake3 {
            value: digest.to_owned(),
            reason: format!(
                "expected exactly {BLAKE3_HEX_LEN} hex characters, got {}",
                digest.len()
            ),
        });
    }
    if !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(ValidationError::InvalidBinaryBlake3 {
            value: digest.to_owned(),
            reason: "digest must contain only ASCII hexadecimal characters".to_owned(),
        });
    }
    Ok(())
}

fn validate_service_name(service: &str) -> Result<(), ValidationError> {
    if service.is_empty() {
        return Err(ValidationError::InvalidService {
            service: service.to_owned(),
            reason: "service name must not be empty".to_owned(),
        });
    }
    if service.len() > MAX_SERVICE_BYTES {
        return Err(ValidationError::InvalidService {
            service: service.to_owned(),
            reason: format!("service name exceeds maximum length of {MAX_SERVICE_BYTES} bytes"),
        });
    }
    if !service.is_ascii()
        || service.bytes().any(|byte| {
            byte.is_ascii_control()
                || byte.is_ascii_whitespace()
                || FORBIDDEN_METACHARS.contains(&byte)
        })
        || service.contains('/')
        || service.contains("..")
    {
        return Err(ValidationError::InvalidService {
            service: service.to_owned(),
            reason: "service name must be safe ASCII without '/', '..', whitespace, or metacharacters"
                .to_owned(),
        });
    }
    Ok(())
}

fn validate_host_name(host: &str) -> Result<(), ValidationError> {
    if host.is_empty() {
        return Err(ValidationError::InvalidHost {
            host: host.to_owned(),
            reason: "host must not be empty".to_owned(),
        });
    }
    if host.len() > MAX_HOST_BYTES {
        return Err(ValidationError::InvalidHost {
            host: host.to_owned(),
            reason: format!("host exceeds maximum length of {MAX_HOST_BYTES} bytes"),
        });
    }
    if !host.is_ascii()
        || host.bytes().any(|byte| {
            byte.is_ascii_control()
                || byte.is_ascii_whitespace()
                || FORBIDDEN_METACHARS.contains(&byte)
        })
        || host.contains('/')
        || host.contains("..")
    {
        return Err(ValidationError::InvalidHost {
            host: host.to_owned(),
            reason: "host must be safe ASCII without '/', '..', whitespace, or metacharacters"
                .to_owned(),
        });
    }
    Ok(())
}

fn validate_slo_url(url: &str) -> Result<(), ValidationError> {
    if url.is_empty() {
        return Err(ValidationError::InvalidSloUrl {
            url: url.to_owned(),
            reason: "SLO URL must not be empty".to_owned(),
        });
    }
    if url.len() > MAX_URL_BYTES {
        return Err(ValidationError::InvalidSloUrl {
            url: url.to_owned(),
            reason: format!("SLO URL exceeds maximum length of {MAX_URL_BYTES} bytes"),
        });
    }
    if !url.is_ascii()
        || url
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
    {
        return Err(ValidationError::InvalidSloUrl {
            url: url.to_owned(),
            reason: "SLO URL must be ASCII without whitespace or control characters".to_owned(),
        });
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(ValidationError::InvalidSloUrl {
            url: url.to_owned(),
            reason: "SLO URL must start with http:// or https://".to_owned(),
        });
    }
    Ok(())
}

/// Purely validate [`ShipArgs`] and construct the deterministic [`ShipPlan`].
pub(crate) fn build_plan(args: &ShipArgs) -> Result<ShipPlan, ValidationError> {
    validate_args(args)?;

    let canonical_blake3 = args.binary_blake3.to_ascii_lowercase();
    let step_specs: [(ShipStep, bool); 8] = [
        (ShipStep::VerifyDigest, true),
        (ShipStep::VerifyFence, args.fence.is_some()),
        (ShipStep::PushToCasPeers, args.cas_peers.is_some()),
        (ShipStep::StageBundle, true),
        (ShipStep::AtomicSwap, true),
        (ShipStep::VerifySlo, args.slo_url.is_some()),
        (ShipStep::EmitReceipt, true),
        (ShipStep::RollbackOnFailure, true),
    ];

    let steps: Vec<ShipStepRecord> = step_specs
        .into_iter()
        .enumerate()
        .map(|(index, (step, required))| {
            let order = u8::try_from(index.saturating_add(1)).unwrap_or(u8::MAX);
            ShipStepRecord {
                order,
                step,
                required,
                description: step.description().to_owned(),
            }
        })
        .collect();

    let mut plan = ShipPlan {
        schema: SHIP_PLAN_SCHEMA.to_owned(),
        service: args.service.clone(),
        store_path: args.store_path.clone(),
        binary_blake3: canonical_blake3,
        host: args.host.clone(),
        fence: args.fence,
        slo_url: args.slo_url.clone(),
        cas_peers: args
            .cas_peers
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned()),
        receipt_dir: args
            .receipt_dir
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned()),
        dry_run: args.dry_run,
        steps,
        plan_digest: String::new(),
    };
    plan.plan_digest = compute_plan_digest(&plan);
    Ok(plan)
}

fn update_len_prefixed(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    hasher.update(&len.to_le_bytes());
    hasher.update(bytes);
}

fn update_opt_str(hasher: &mut blake3::Hasher, value: Option<&str>) {
    match value {
        Some(text) => {
            hasher.update(&[1]);
            update_len_prefixed(hasher, text.as_bytes());
        }
        None => {
            hasher.update(&[0]);
        }
    }
}

fn update_opt_u64(hasher: &mut blake3::Hasher, value: Option<u64>) {
    match value {
        Some(number) => {
            hasher.update(&[1]);
            hasher.update(&number.to_le_bytes());
        }
        None => {
            hasher.update(&[0]);
        }
    }
}

/// Compute the deterministic BLAKE3 digest for a [`ShipPlan`].
#[must_use]
pub(crate) fn compute_plan_digest(plan: &ShipPlan) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(PLAN_DIGEST_DOMAIN);
    update_len_prefixed(&mut hasher, plan.schema.as_bytes());
    update_len_prefixed(&mut hasher, plan.service.as_bytes());
    update_len_prefixed(&mut hasher, plan.store_path.as_bytes());
    update_len_prefixed(&mut hasher, plan.binary_blake3.as_bytes());
    update_len_prefixed(&mut hasher, plan.host.as_bytes());
    update_opt_u64(&mut hasher, plan.fence);
    update_opt_str(&mut hasher, plan.slo_url.as_deref());
    update_opt_str(&mut hasher, plan.cas_peers.as_deref());
    update_opt_str(&mut hasher, plan.receipt_dir.as_deref());
    hasher.update(&[u8::from(plan.dry_run)]);
    let step_count = u64::try_from(plan.steps.len()).unwrap_or(u64::MAX);
    hasher.update(&step_count.to_le_bytes());
    for record in &plan.steps {
        hasher.update(&[record.order, u8::from(record.required)]);
        update_len_prefixed(&mut hasher, record.step.as_str().as_bytes());
        update_len_prefixed(&mut hasher, record.description.as_bytes());
    }
    hasher.finalize().to_hex().to_string()
}

/// Compute the deterministic BLAKE3 digest for a [`ShipReceipt`].
#[must_use]
pub(crate) fn compute_receipt_digest(receipt: &ShipReceipt) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(RECEIPT_DIGEST_DOMAIN);
    update_len_prefixed(&mut hasher, receipt.schema.as_bytes());
    update_len_prefixed(&mut hasher, receipt.mode.as_str().as_bytes());
    update_len_prefixed(&mut hasher, receipt.verdict.as_str().as_bytes());
    update_len_prefixed(&mut hasher, receipt.service.as_bytes());
    update_len_prefixed(&mut hasher, receipt.store_path.as_bytes());
    update_len_prefixed(&mut hasher, receipt.binary_blake3.as_bytes());
    update_len_prefixed(&mut hasher, receipt.host.as_bytes());
    update_opt_u64(&mut hasher, receipt.fence);
    update_opt_str(&mut hasher, receipt.slo_url.as_deref());
    update_opt_str(&mut hasher, receipt.cas_peers.as_deref());
    update_len_prefixed(&mut hasher, receipt.plan_digest.as_bytes());
    let step_count = u64::try_from(receipt.steps.len()).unwrap_or(u64::MAX);
    hasher.update(&step_count.to_le_bytes());
    for step in &receipt.steps {
        update_len_prefixed(&mut hasher, step.step.as_str().as_bytes());
        update_len_prefixed(&mut hasher, step.status.as_str().as_bytes());
        update_len_prefixed(&mut hasher, step.detail.as_bytes());
    }
    hasher.finalize().to_hex().to_string()
}

/// Render a [`ValidationError`] into a [`ShipOutcome`] (exit code 1).
#[must_use]
pub(crate) fn render_validation_error(error: &ValidationError, is_json: bool) -> ShipOutcome {
    if is_json {
        match serde_json::to_string_pretty(error) {
            Ok(rendered) => ShipOutcome {
                exit_code: 1,
                stdout: Some(rendered),
                stderr: None,
            },
            Err(serde_err) => ShipOutcome {
                exit_code: 1,
                stdout: None,
                stderr: Some(format!("failed to serialize ValidationError: {serde_err}")),
            },
        }
    } else {
        ShipOutcome {
            exit_code: 1,
            stdout: None,
            stderr: Some(error.summary()),
        }
    }
}

/// Render a [`ShipPlan`] (for `--dry-run`) as JSON or a human-readable table.
#[must_use]
pub(crate) fn render_plan(plan: &ShipPlan, is_json: bool) -> ShipOutcome {
    if is_json {
        match serde_json::to_string_pretty(plan) {
            Ok(rendered) => ShipOutcome {
                exit_code: 0,
                stdout: Some(rendered),
                stderr: None,
            },
            Err(error) => ShipOutcome {
                exit_code: 1,
                stdout: None,
                stderr: Some(format!("failed to serialize ShipPlan: {error}")),
            },
        }
    } else {
        ShipOutcome {
            exit_code: 0,
            stdout: Some(format_plan_table(plan)),
            stderr: None,
        }
    }
}

/// Render a [`ShipReceipt`] as JSON or a human-readable summary.
#[must_use]
pub(crate) fn render_receipt(receipt: &ShipReceipt, is_json: bool) -> ShipOutcome {
    let exit_code = i32::from(!receipt.verdict.is_pass());
    if is_json {
        match serde_json::to_string_pretty(receipt) {
            Ok(rendered) => ShipOutcome {
                exit_code,
                stdout: Some(rendered),
                stderr: None,
            },
            Err(error) => ShipOutcome {
                exit_code: 1,
                stdout: None,
                stderr: Some(format!("failed to serialize ShipReceipt: {error}")),
            },
        }
    } else {
        let rendered = format_receipt_summary(receipt);
        if receipt.verdict.is_pass() {
            ShipOutcome {
                exit_code: 0,
                stdout: Some(rendered),
                stderr: None,
            }
        } else {
            ShipOutcome {
                exit_code: 1,
                stdout: None,
                stderr: Some(rendered),
            }
        }
    }
}

#[must_use]
fn format_plan_table(plan: &ShipPlan) -> String {
    let mut lines = vec![
        format!("KILN SHIP PLAN (dry-run) [{schema}]", schema = plan.schema),
        format!("  service:       {}", plan.service),
        format!("  host:          {}", plan.host),
        format!("  store_path:    {}", plan.store_path),
        format!("  binary_blake3: {}", plan.binary_blake3),
        format!(
            "  fence:         {}",
            plan.fence
                .map_or_else(|| "none".to_owned(), |value| value.to_string())
        ),
        format!(
            "  slo_url:       {}",
            plan.slo_url.as_deref().unwrap_or("none")
        ),
        format!(
            "  cas_peers:     {}",
            plan.cas_peers.as_deref().unwrap_or("none")
        ),
        format!(
            "  receipt_dir:   {}",
            plan.receipt_dir.as_deref().unwrap_or("none")
        ),
        format!("  plan_digest:   {}", plan.plan_digest),
        "steps:".to_owned(),
    ];
    for record in &plan.steps {
        let req = if record.required { "req" } else { "opt" };
        lines.push(format!(
            "  {order}. [{req}] {name:<20} {desc}",
            order = record.order,
            name = record.step.as_str(),
            desc = record.description
        ));
    }
    lines.join("\n")
}

#[must_use]
fn format_receipt_summary(receipt: &ShipReceipt) -> String {
    let mut lines = vec![
        format!(
            "KILN SHIP RECEIPT [{}] verdict={} service={} host={}",
            receipt.schema,
            receipt.verdict.as_str(),
            receipt.service,
            receipt.host
        ),
        format!("  store_path:     {}", receipt.store_path),
        format!("  binary_blake3:  {}", receipt.binary_blake3),
        format!("  plan_digest:    {}", receipt.plan_digest),
        format!("  receipt_digest: {}", receipt.receipt_digest),
        "steps:".to_owned(),
    ];
    for step in &receipt.steps {
        lines.push(format!(
            "  - {:<20} {:<8} {}",
            step.step.as_str(),
            step.status.as_str(),
            step.detail
        ));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_STORE_PATH: &str =
        "/mantle/store/0123456789abcdef0123456789abcdef-kiln-web-service-0.1.0";
    const VALID_BLAKE3: &str =
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn args(items: &[&str]) -> impl Iterator<Item = String> {
        items
            .iter()
            .map(|item| (*item).to_owned())
            .collect::<Vec<_>>()
            .into_iter()
    }

    fn sample_ship_args() -> ShipArgs {
        ShipArgs {
            service: "kiln-web-service".to_owned(),
            store_path: VALID_STORE_PATH.to_owned(),
            binary_blake3: VALID_BLAKE3.to_owned(),
            host: "britton-desktop".to_owned(),
            fence: Some(4125),
            slo_url: Some("https://kiln.blr.dev/healthz".to_owned()),
            cas_peers: Some(PathBuf::from("/etc/mantle/cas-peers.json")),
            receipt_dir: Some(PathBuf::from("/var/lib/kiln/ship-receipts")),
            dry_run: true,
            is_json: true,
        }
    }

    #[test]
    fn parse_args_accepts_full_and_minimal_forms() {
        assert_eq!(parse_args(args(&["--help"])), Ok(Action::Help));
        assert_eq!(parse_args(args(&["-h"])), Ok(Action::Help));
        assert_eq!(parse_args(args(&["help"])), Ok(Action::Help));

        let parsed = parse_args(args(&[
            "kiln-web-service",
            "--store-path",
            VALID_STORE_PATH,
            "--binary-blake3",
            VALID_BLAKE3,
            "--host",
            "britton-desktop",
            "--fence",
            "4125",
            "--slo-url",
            "https://kiln.blr.dev/healthz",
            "--cas-peers",
            "/etc/mantle/cas-peers.json",
            "--receipt-dir",
            "/var/lib/kiln/ship-receipts",
            "--dry-run",
            "--json",
        ]));
        assert_eq!(parsed, Ok(Action::Ship(sample_ship_args())));

        let minimal = parse_args(args(&[
            "--host",
            "aspen3",
            "--store-path",
            VALID_STORE_PATH,
            "--binary-blake3",
            VALID_BLAKE3,
            "kiln-fleet",
        ]));
        assert_eq!(
            minimal,
            Ok(Action::Ship(ShipArgs {
                service: "kiln-fleet".to_owned(),
                store_path: VALID_STORE_PATH.to_owned(),
                binary_blake3: VALID_BLAKE3.to_owned(),
                host: "aspen3".to_owned(),
                fence: None,
                slo_url: None,
                cas_peers: None,
                receipt_dir: None,
                dry_run: false,
                is_json: false,
            }))
        );
    }

    #[test]
    fn parse_args_rejects_missing_required_or_unknown_flags() {
        assert!(parse_args(args(&[])).is_err());
        assert!(parse_args(args(&["kiln-web-service"])).is_err());
        assert!(
            parse_args(args(&[
                "kiln-web-service",
                "--store-path",
                VALID_STORE_PATH,
                "--binary-blake3",
                VALID_BLAKE3,
            ]))
            .is_err()
        );
        assert!(
            parse_args(args(&[
                "kiln-web-service",
                "--store-path",
                VALID_STORE_PATH,
                "--binary-blake3",
                VALID_BLAKE3,
                "--host",
                "aspen3",
                "--unknown-flag",
            ]))
            .is_err()
        );
        assert!(
            parse_args(args(&[
                "kiln-web-service",
                "--store-path",
                VALID_STORE_PATH,
                "--binary-blake3",
                VALID_BLAKE3,
                "--host",
                "aspen3",
                "--fence",
                "not-a-number",
            ]))
            .is_err()
        );
        assert!(
            parse_args(args(&[
                "kiln-web-service",
                "extra-service",
                "--store-path",
                VALID_STORE_PATH,
                "--binary-blake3",
                VALID_BLAKE3,
                "--host",
                "aspen3",
            ]))
            .is_err()
        );
    }

    #[test]
    fn validate_rejects_nix_store_paths_and_malformed_mantle_paths() {
        let nix_err = validate_mantle_store_path(
            "/nix/store/0123456789abcdef0123456789abcdef-kiln-web-service",
        );
        assert!(matches!(
            nix_err,
            Err(ValidationError::NixStorePathForbidden { .. })
        ));

        let bad_paths = [
            "",
            "/etc/passwd",
            "/mantle/store/",
            "/mantle/store//double-slash",
            "/mantle/store/../etc/shadow",
            "/mantle/store/bundle/..",
            "/mantle/store/bundle/.",
            "/mantle/store/bundle;rm -rf /",
            "/mantle/store/bundle$(id)",
            "/mantle/store/bundle|cat",
            "/mantle/store/bundle with space",
            "/mantle/store/bundle\nnewline",
            "/mantle/store/ünicode",
        ];
        for bad in bad_paths {
            let err = validate_mantle_store_path(bad);
            assert!(
                matches!(err, Err(ValidationError::InvalidStorePath { .. })),
                "expected InvalidStorePath for {bad:?}, got {err:?}"
            );
        }
    }

    #[test]
    fn validate_rejects_bad_blake3_empty_fields_and_zero_fence() {
        for bad_digest in [
            "",
            "deadbeef",
            "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef00",
        ] {
            assert!(matches!(
                validate_binary_blake3(bad_digest),
                Err(ValidationError::InvalidBinaryBlake3 { .. })
            ));
        }

        let mut empty_service = sample_ship_args();
        empty_service.service = String::new();
        assert!(matches!(
            validate_args(&empty_service),
            Err(ValidationError::InvalidService { .. })
        ));

        let mut empty_host = sample_ship_args();
        empty_host.host = String::new();
        assert!(matches!(
            validate_args(&empty_host),
            Err(ValidationError::InvalidHost { .. })
        ));

        let mut zero_fence = sample_ship_args();
        zero_fence.fence = Some(0);
        assert!(matches!(
            validate_args(&zero_fence),
            Err(ValidationError::InvalidFence { fence: 0, .. })
        ));

        let mut bad_slo = sample_ship_args();
        bad_slo.slo_url = Some("ftp://kiln.blr.dev/healthz".to_owned());
        assert!(matches!(
            validate_args(&bad_slo),
            Err(ValidationError::InvalidSloUrl { .. })
        ));
    }

    #[test]
    fn ship_plan_and_receipt_json_roundtrip_and_digests_are_deterministic()
    -> Result<(), Box<dyn std::error::Error>> {
        let input = sample_ship_args();
        let plan_a = build_plan(&input).map_err(|err| err.summary())?;
        let plan_b = build_plan(&input).map_err(|err| err.summary())?;
        assert_eq!(plan_a, plan_b);
        assert_eq!(plan_a.schema, SHIP_PLAN_SCHEMA);
        assert_eq!(plan_a.steps.len(), 8);
        assert_eq!(plan_a.plan_digest.len(), BLAKE3_HEX_LEN);
        assert!(plan_a.verify_digest());

        let plan_json = serde_json::to_string_pretty(&plan_a)?;
        let decoded_plan: ShipPlan = serde_json::from_str(&plan_json)?;
        assert_eq!(decoded_plan, plan_a);
        assert!(decoded_plan.verify_digest());

        let executed = vec![
            ExecutedStep {
                step: ShipStep::VerifyDigest,
                status: ShipStepStatus::Staged,
                detail: "digest contract validated".to_owned(),
            },
            ExecutedStep {
                step: ShipStep::VerifyFence,
                status: ShipStepStatus::Passed,
                detail: "fence 4125 validated".to_owned(),
            },
        ];
        let receipt_a = ShipReceipt::from_plan(
            &plan_a,
            ShipMode::LocalStage,
            ShipVerdict::Passed,
            executed.clone(),
        );
        let receipt_b = ShipReceipt::from_plan(
            &plan_b,
            ShipMode::LocalStage,
            ShipVerdict::Passed,
            executed,
        );
        assert_eq!(receipt_a, receipt_b);
        assert_eq!(receipt_a.schema, SHIP_RECEIPT_SCHEMA);
        assert_eq!(receipt_a.receipt_digest.len(), BLAKE3_HEX_LEN);
        assert!(receipt_a.verify_digest());

        let receipt_json = serde_json::to_string_pretty(&receipt_a)?;
        let decoded_receipt: ShipReceipt = serde_json::from_str(&receipt_json)?;
        assert_eq!(decoded_receipt, receipt_a);
        assert!(decoded_receipt.verify_digest());

        // Mutating a receipt field invalidates its digest.
        let mut tampered = decoded_receipt;
        tampered.host = "tampered-host".to_owned();
        assert!(!tampered.verify_digest());
        Ok(())
    }
}
