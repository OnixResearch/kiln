//! Hosted execution: explicit reviewed backends, durable pre-effect admission,
//! external resource enforcement and host-side observations. Namespaces are for
//! trusted jobs only. A supplied VM image does not itself qualify hostile use.
//! Firecracker runners put a separate guest kernel behind KVM per job; that is
//! an isolation upgrade over namespaces, not a hostile-isolation qualification.

mod admission;
mod config;
mod grants;
mod guest_init;
mod observation;
mod pipeline;
mod request;
mod step;
#[cfg(test)]
mod tests;

pub use admission::*;
pub use config::*;
use grants::*;
pub use guest_init::*;
pub(crate) use observation::*;
pub use pipeline::*;
pub use request::*;
pub(crate) use step::*;

use rusqlite::{Connection, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::atomic::AtomicBool;

pub fn handle(
    db: &mut Connection,
    actor: &crate::Actor,
    action: &str,
    input: Value,
    now_ms: u64,
) -> Result<Value, String> {
    match action {
        "list" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct List {
                project: String,
                #[serde(default)]
                after: String,
            }
            let input: List =
                serde_json::from_value(input).map_err(|_| "execution list request rejected")?;
            crate::accounts::require_project(
                db,
                actor,
                &input.project,
                &["owner", "admin", "member", "viewer", "billing"],
            )?;
            if input.after.len() > 128 {
                return Err("execution cursor exceeds bound".into());
            }
            let mut statement=db.prepare("SELECT attempt,pipeline,state,reserved_ms FROM hosted_execution WHERE org=?1 AND project=?2 AND attempt>?3 ORDER BY attempt LIMIT 101").map_err(|_|"execution list unavailable")?;
            let mut rows=statement.query_map(params![actor.organization,input.project,input.after],|row|Ok(json!({"attempt_id":row.get::<_,String>(0)?,"pipeline":row.get::<_,String>(1)?,"state":row.get::<_,String>(2)?,"reserved_ms":crate::sqlite_u64(row,3)?}))).map_err(|_|"execution list unavailable")?.collect::<Result<Vec<_>,_>>().map_err(|_|"execution list unavailable")?;
            let has_more = rows.len() > 100;
            rows.truncate(100);
            let next = if has_more {
                rows.last().and_then(|row| row.get("attempt_id")).cloned()
            } else {
                None
            };
            Ok(json!({"attempts":rows,"next_after":next}))
        }
        "debug_issue" | "debug_exec" | "debug_release" | "debug_list" => {
            crate::debug_hold::handle(db, actor, action, input)
        }
        "run" => run_pipeline(
            db,
            actor,
            serde_json::from_value(input).map_err(|e| e.to_string())?,
            now_ms,
            &AtomicBool::new(false),
        ),
        "get" | "recover" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Lookup {
                project: String,
                attempt_id: String,
            }
            let lookup: Lookup = serde_json::from_value(input).map_err(|e| e.to_string())?;
            let roles: &[&str] = if action == "recover" {
                &["owner", "admin"]
            } else {
                &["owner", "admin", "member", "viewer", "billing"]
            };
            crate::accounts::require_project(db, actor, &lookup.project, roles)?;
            let (state,unit,result):(String,String,Option<String>)=db.query_row("SELECT state,unit,result FROM hosted_execution WHERE org=?1 AND project=?2 AND attempt=?3",params![actor.organization,lookup.project,lookup.attempt_id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).map_err(|_|"execution attempt absent")?;
            if action == "get" {
                let mut got = json!({"attempt_id":lookup.attempt_id,"state":state,"result":result.and_then(|r|serde_json::from_str::<Value>(&r).ok())});
                // r[impl kiln.hosted.microvm.debug_hold.sessions]
                // While a job is held, the attempt's log ends with how to connect.
                let holds = crate::debug_hold::active(db, &actor.organization, &lookup.attempt_id)?;
                if let (false, Some(fields)) = (holds.is_empty(), got.as_object_mut()) {
                    fields.insert("debug_holds".into(), json!(holds));
                }
                return Ok(got);
            }
            if !["reserved", "running", "unknown"].contains(&state.as_str()) {
                return Err("no uncertain execution to recover".into());
            }
            let (_, config) = configuration(db)?;
            let cleaned = cleanup_unit(&config, &unit);
            if cleaned {
                db.execute("UPDATE hosted_execution SET state='reaped_unknown' WHERE org=?1 AND project=?2 AND attempt=?3",params![actor.organization,lookup.project,lookup.attempt_id]).map_err(|e|e.to_string())?;
                // The owned unit held every VM of this attempt; its empty cgroup
                // retires any VM whose destruction was not yet observed.
                db.execute("UPDATE hosted_microvm_job SET lifecycle='reaped' WHERE org=?1 AND attempt=?2 AND lifecycle<>'destroyed'",params![actor.organization,lookup.attempt_id]).map_err(|e|e.to_string())?;
                crate::debug_hold::end_attempt(db, &actor.organization, &lookup.attempt_id)?;
            }
            Ok(
                json!({"attempt_id":lookup.attempt_id,"cleaned":cleaned,"state":if cleaned {"reaped_unknown"} else {"unknown"},"financial_obligation":"reserved","rerun":false}),
            )
        }
        _ => Err("unknown execution action".into()),
    }
}
