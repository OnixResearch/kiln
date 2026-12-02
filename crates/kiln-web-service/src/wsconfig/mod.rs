//! Workspace manifest (`kiln.factory-workspace.v1`) and shared `serve`/`check` CLI loader.

mod decode;
mod runner;
mod schema;
#[cfg(test)]
mod tests;

pub use self::decode::{load_workspace_config, parse_workspace_config};
pub use self::runner::{
    ServiceCliConfig, ServiceCliError, parse_service_cli_args, run_service_cli,
};

/// Versioned schema identifier for the single workspace manifest.
pub const WORKSPACE_CONFIG_SCHEMA: &str = "kiln.factory-workspace.v1";

/// Maximum admitted byte size for a single workspace manifest JSON file.
pub const MAX_WORKSPACE_CONFIG_BYTES: usize = 65_536;

/// Maximum number of local repository roots admitted per workspace manifest or CLI invocation.
pub const MAX_REPOSITORY_ROOTS: usize = 64;

/// Maximum admitted byte length for a single configured path value.
pub const MAX_PATH_BYTES: usize = 4_096;

pub const SERVICE_USAGE: &str = "\
usage: kiln-web-service <serve|check> [arguments]

minimal local example (after `kiln init --repo PATH --out DIR`):
  kiln-web-service check --config DIR/kiln.json
  kiln-web-service serve --config DIR/kiln.json

options:
  --config <path>                    Single kiln.factory-workspace.v1 JSON manifest
  --profile <path>                   Explicit service profile JSON (overrides --config profile)
  --access <path>                    Access policy JSON
  --sources <path>                   Repository sources JSON
  --fleet <path>                     Fleet coordinator profile JSON
  --automation <path>                Automation triggers profile JSON
  --workers <path>                   Worker status profile JSON
  --cache <path>                     Cache profile JSON
  --runbooks <path>                  Runbooks registry JSON
  --runbooks-dir <path>              Runbooks bundle directory
  --execution-artifacts <path>       Execution artifacts profile JSON
  --reviews <path>                   Patchgate receipts profile JSON
  --code-review <path>               Code review workspace profile JSON
  --work <path>                      Work & issues profile JSON
  --cobs <path>                      Read-only COB profile JSON
  --artifact-previews <path>         Artifact preview catalog JSON
  --preview-observations <path>      Preview observations directory
  --cairn-authoring <path>           Native Cairn authoring profile JSON
  --lattice-authoring <path>         Lattice workflow sources JSON
  --lattice-drafts <path>            Lattice workflow drafts profile JSON
  --inventory <path>                 Inventory snapshot input JSON
  --implementation-work <path>       Implementation work database path
  --campaign-controls <path>         Campaign controls profile JSON
  --dispatch-recovery <path>         Dispatch recovery profile JSON
  --native-runtime-evidence <path>   Native runtime evidence profile JSON
  --delivery-observations <path>     Delivery observations JSON
  --repository-root <dir>            Local checkout root directory (repeatable)";
