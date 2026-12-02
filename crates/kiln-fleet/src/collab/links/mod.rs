//! Per-user `hc` terminal connection profiles alongside the shared `"all"` fleet connection.
//!
//! Pure validation, ID derivation, ownership filtering, and scoped `hc` command
//! construction paired with a thin atomic temp-file + rename JSON store
//! (`<state_dir>/hc-connections.json`, mode `0o600`).

mod checks;
mod defs;
mod disk;
mod fault;
mod proxy;
#[cfg(test)]
mod suite;
mod vault;

pub use self::checks::{
    connections_path_for, derive_connection_id, principal_owns_or_admin, validate_connection_label,
    validate_herdr_machine, validate_socket_path,
};
pub use self::defs::{
    DynamicHcConnectionEntry, HC_CONNECTIONS_FILENAME, HC_CONNECTIONS_SCHEMA, HERDR_SOCKET_ENV,
    HcConnectionsFile, MAX_HC_CONNECTIONS_FILE_BYTES,
};
pub use self::fault::HcConnectionError;
pub use self::proxy::{ResolvedHcConnection, ScopedHcClient, ScopedHcExec};
pub use self::vault::HcConnectionStore;
