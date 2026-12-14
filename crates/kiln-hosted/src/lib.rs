//! Iroh-connected hosted CI composition. CI semantics remain in existing adapters.
use serde::{Deserialize, Serialize};

pub mod accounts;
pub mod bridge;
pub mod cache;
pub mod connections;
pub mod debug_hold;
pub mod execution;
pub mod finance;
pub mod fleet;
pub mod guest_move;
pub mod irpc_transport;
pub mod lattice_execution;
pub mod lattice_job;
pub mod microvm;
pub mod operations;
pub mod pipelines;
mod placement;
pub mod secrets;
pub mod service;
pub mod ticket;
pub mod transport;
pub mod unikernel;

pub const SCHEMA: &str = "kiln.hosted.v1";
pub const MAX_FRAME_BYTES: usize = 1_048_576;
pub const MAX_CONNECTIONS: usize = 32;
pub const EXCHANGE_TIMEOUT_MS: u64 = 30_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Actor {
    pub peer: String,
    pub organization: String,
    pub role: String,
}

pub fn require(actor: &Actor, roles: &[&str]) -> Result<(), String> {
    if roles.contains(&actor.role.as_str()) {
        Ok(())
    } else {
        Err("role is not authorized for this operation".into())
    }
}

pub fn identifier(value: &str) -> bool {
    kiln_types::is_valid_safe_id(value, 128)
}

/// Compiled pipeline jobs are named `name[index]`, including the single
/// unexpanded variant. Web plan node identities are the workflow consumer node
/// labels, so they stay plain identifiers; hosted job receipts use the compiled id.
pub fn identity(value: &impl Serialize) -> Result<String, String> {
    kiln_codec::encode_and_identify(value, MAX_FRAME_BYTES)
        .map(|(_, id)| id.as_str().to_owned())
        .map_err(|_| "canonical identity exceeds bound".into())
}

pub fn now_ms() -> Result<u64, String> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| "host clock unavailable".to_owned())
        .and_then(|v| u64::try_from(v.as_millis()).map_err(|_| "host clock exceeds bound".into()))
}

pub(crate) fn sqlite_integer(value: u64) -> Result<i64, String> {
    i64::try_from(value).map_err(|_| "unsigned value exceeds SQLite integer bound".into())
}

pub(crate) fn sqlite_u64(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<u64> {
    let value = row.get::<_, i64>(index)?;
    u64::try_from(value).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(index, value))
}

pub(crate) fn require_durable_database(
    db: &rusqlite::Connection,
    subject: &str,
) -> Result<(), String> {
    let synchronous: u32 = db
        .pragma_query_value(None, "synchronous", |row| row.get(0))
        .map_err(|e| e.to_string())?;
    let journal: String = db
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .map_err(|e| e.to_string())?;
    if synchronous < 2 || matches!(journal.as_str(), "off" | "memory") {
        return Err(format!(
            "{subject} a file-backed SQLite journal with synchronous FULL or EXTRA"
        ));
    }
    Ok(())
}

pub(crate) fn init_durable_schema(
    db: &rusqlite::Connection,
    subject: &str,
    ddl: &str,
) -> Result<(), String> {
    require_durable_database(db, subject)?;
    db.execute_batch(ddl).map_err(|e| e.to_string())
}

pub(crate) fn required_json_text<'a>(
    v: &'a serde_json::Value,
    key: &str,
    missing_message: impl FnOnce() -> String,
    valid: impl FnOnce(&str) -> bool,
) -> Result<&'a str, String> {
    let s = v
        .get(key)
        .and_then(serde_json::Value::as_str)
        .ok_or_else(missing_message)?;
    if !valid(s) {
        return Err(format!("invalid {key}"));
    }
    Ok(s)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub schema: String,
    pub organization: String,
    pub request_id: String,
    pub action: String,
    pub input: serde_json::Value,
}

impl Request {
    pub fn admit(&self) -> Result<(), String> {
        if self.schema != SCHEMA
            || !identifier(&self.organization)
            || !identifier(&self.request_id)
            || self.action.len() > 128
            || !self.action.contains('.')
            || !self
                .action
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b == b'.' || b == b'_')
        {
            return Err("request schema, identity or action rejected".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Response {
    pub schema: String,
    pub request_id: String,
    pub result: Option<serde_json::Value>,
    pub error: Option<String>,
}
