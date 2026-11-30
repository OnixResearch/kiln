//! Command line. Exit 0 with JSON on stdout; 1 for refusals, conflicts and
//! HTTP errors with JSON on stderr; 2 for usage errors.

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Value, json};

use crate::api::Service;
use crate::client::{ApiClient, SERVER_ENVIRONMENT, TOKEN_ENVIRONMENT, discover_server_from_cwd};
use crate::config::{CONSOLE_URL_ENVIRONMENT, FleetConfig, validate_console_url};
use crate::dispatch::Dispatcher;
use crate::mcp::McpServer;
use crate::{log, server};

pub const EXIT_OK: i32 = 0;
pub const EXIT_REFUSED: i32 = 1;
pub const EXIT_USAGE: i32 = 2;

pub const USAGE: &str = "usage:
  kiln-fleet run --config FILE [--console-url URL]
  kiln-fleet check-config --config FILE
  kiln-fleet mcp [--server URL] [--tool NAME]
  kiln-fleet claim --scope '<target> <path>' --tool T --session S --purpose TEXT [--lease-minutes N]
  kiln-fleet hold --scope '<target> <path>' --tool T --session S --purpose TEXT [--lease-minutes N] [--server URL] -- <command> [args...]
  kiln-fleet renew --claim ID --fence N [--lease-minutes N]
  kiln-fleet release --claim ID --fence N [--note TEXT]
  kiln-fleet claims | work | attempts | decisions | snapshot | drift | budgets | finalizers | reconcile-plan | tokens | approvals
  kiln-fleet id-token --audience AUD --repo OWNER/REPO --rev REV --branch BRANCH --candidate ID [--format oidc_jwt|ucan] [--ttl SECS] [--actor NAME] [--fence N] [--attempt ID] [--pr] [--cap WITH=CAN]... [--server URL]
  kiln-fleet token-create --label LABEL --owner OWNER [--role admin|repo_writer|pr_author|read_only] [--repo PATTERN]... [--ttl-secs SECS] [--server URL]
  kiln-fleet token-revoke TOKEN_ID [--server URL]
  kiln-fleet approve APPROVAL_ID --candidate ID [--reject] [--reason TEXT] [--repo OWNER/REPO] [--pr NUM] [--rev REV] [--author NAME] [--association ASSOC] [--server URL]
  kiln-fleet remediate-plan --repo OWNER/REPO --branch BRANCH --rev REV --candidate ID --summary TEXT [--attr NIX_ATTR] [--drv DRV_PATH] [--host HOST --failed-check NAME] [--gate NAME] [--log-tail TEXT] [--server URL]
  kiln-fleet status [--format json|waybar|tmux] [--server URL]
  kiln-fleet watch [--interval SECONDS] [--iterations N] [--server URL]
  kiln-fleet events [--since RV] [--wait-ms MS] [--server URL]
  kiln-fleet cordon --machine HOST --reason TEXT [--force true|false] [--server URL]
  kiln-fleet uncordon --machine HOST [--force true|false] [--server URL]
  kiln-fleet force-clear --attempt ID --key KEY --reason TEXT [--server URL]
  kiln-fleet handoff --attempt ID --fence N --commit SHA
  kiln-fleet answer --decision ID --text TEXT
  kiln-fleet cancel --attempt ID --reason TEXT
  kiln-fleet swarm list | status | create | spawn | member-state | post | read | verdict | watchdog | failover | graph ...
client commands take --server URL (default $KILN_FLEET_SERVER, git config kiln.url, or hosts.toml; Bearer token from $KILN_FLEET_TOKEN or hosts.toml)";

#[derive(Debug, PartialEq, Eq)]
struct Usage(String);

#[derive(Debug, PartialEq)]
struct ParsedRequest {
    server: Option<String>,
    method: &'static str,
    path: String,
    body: Option<Value>,
}

type Flags = BTreeMap<String, String>;

/// Run the command line; returns the process exit code.
#[must_use]
pub fn main_with(arguments: &[String]) -> i32 {
    let Some((command, rest)) = arguments.split_first() else {
        return usage("missing command");
    };
    if matches!(command.as_str(), "--help" | "-h" | "help") {
        println!("{USAGE}");
        return EXIT_OK;
    }
    let outcome = match command.as_str() {
        "run" => flags(rest, &["--config"], &["--console-url"]).map(|flags| run(&flags)),
        "check-config" => flags(rest, &["--config"], &[]).map(|flags| check_config(&flags)),
        "mcp" => flags(rest, &[], &["--server", "--tool"]).and_then(|flags| mcp(&flags)),
        "claim" => flags(
            rest,
            &["--scope", "--tool", "--session", "--purpose"],
            &["--lease-minutes", "--server"],
        )
        .and_then(|flags| {
            let mut body = json!({
                "scope": required(&flags, "--scope")?,
                "tool": required(&flags, "--tool")?,
                "session": required(&flags, "--session")?,
                "purpose": required(&flags, "--purpose")?,
            });
            insert_number(&mut body, &flags, "--lease-minutes", "lease_minutes")?;
            call(&flags, "POST", "/v1/claims".to_owned(), Some(body))
        }),
        "renew" => flags(rest, &["--claim", "--fence"], &["--lease-minutes", "--server"]).and_then(|flags| {
            let mut body = json!({ "fence": number(&flags, "--fence")? });
            insert_number(&mut body, &flags, "--lease-minutes", "lease_minutes")?;
            let path = format!("/v1/claims/{}/renew", identity(&flags, "--claim")?);
            call(&flags, "POST", path, Some(body))
        }),
        "release" => flags(rest, &["--claim", "--fence"], &["--note", "--server"]).and_then(|flags| {
            let mut body = json!({ "fence": number(&flags, "--fence")? });
            if let (Some(note), Some(object)) = (flags.get("--note"), body.as_object_mut()) {
                object.insert("note".into(), json!(note));
            }
            let path = format!("/v1/claims/{}/release", identity(&flags, "--claim")?);
            call(&flags, "POST", path, Some(body))
        }),
        "claims" | "work" | "attempts" | "decisions" | "snapshot" | "finalizers" => {
            flags(rest, &[], &["--server"]).and_then(|flags| call(&flags, "GET", format!("/v1/{command}"), None))
        }
        "tokens" => parse_tokens(rest).and_then(execute_parsed),
        "approvals" => parse_approvals(rest).and_then(execute_parsed),
        "id-token" => parse_id_token(rest).and_then(execute_parsed),
        "token-create" => parse_token_create(rest).and_then(execute_parsed),
        "token-revoke" => parse_token_revoke(rest).and_then(execute_parsed),
        "approve" => parse_approve(rest).and_then(execute_parsed),
        "remediate-plan" => parse_remediate_plan(rest).and_then(execute_parsed),
        "drift" => flags(rest, &[], &["--server"])
            .and_then(|flags| call(&flags, "GET", "/v1/machines/drift".to_owned(), None)),
        "budgets" => flags(rest, &[], &["--server"])
            .and_then(|flags| call(&flags, "GET", "/v1/disruption-budgets".to_owned(), None)),
        "reconcile-plan" => flags(rest, &[], &["--server"])
            .and_then(|flags| call(&flags, "GET", "/v1/reconcile/plan".to_owned(), None)),
        "events" => flags(rest, &[], &["--since", "--wait-ms", "--server"]).and_then(|flags| {
            let mut query_parts = Vec::new();
            if flags.contains_key("--since") {
                query_parts.push(format!("since={}", number(&flags, "--since")?));
            }
            if flags.contains_key("--wait-ms") {
                query_parts.push(format!("wait_ms={}", number(&flags, "--wait-ms")?));
            }
            let path = if query_parts.is_empty() {
                "/v1/watch".to_owned()
            } else {
                format!("/v1/watch?{}", query_parts.join("&"))
            };
            call(&flags, "GET", path, None)
        }),
        "cordon" => flags(
            rest,
            &["--machine", "--reason"],
            &["--force", "--server"],
        )
        .and_then(|flags| {
            let host = machine_flag(&flags, "--machine")?;
            let force = optional_bool(&flags, "--force")?;
            let mut body = json!({ "reason": required(&flags, "--reason")? });
            if force
                && let Some(object) = body.as_object_mut()
            {
                object.insert("force".into(), json!(true));
            }
            call(&flags, "POST", format!("/v1/machines/{host}/cordon"), Some(body))
        }),
        "uncordon" => flags(rest, &["--machine"], &["--force", "--server"]).and_then(|flags| {
            let host = machine_flag(&flags, "--machine")?;
            let force = optional_bool(&flags, "--force")?;
            let body = if force { json!({ "force": true }) } else { json!({}) };
            call(&flags, "POST", format!("/v1/machines/{host}/uncordon"), Some(body))
        }),
        "force-clear" => flags(
            rest,
            &["--attempt", "--key", "--reason"],
            &["--server"],
        )
        .and_then(|flags| {
            let attempt = attempt_id_flag(&flags, "--attempt")?;
            let body = json!({
                "key": required(&flags, "--key")?,
                "reason": required(&flags, "--reason")?,
            });
            call(
                &flags,
                "POST",
                format!("/v1/finalizers/{attempt}/force-clear"),
                Some(body),
            )
        }),
        "status" => flags(rest, &[], &["--format", "--server"]).and_then(|flags| status(&flags)),
        "watch" => flags(rest, &[], &["--interval", "--iterations", "--server"])
            .and_then(|flags| watch(&flags)),
        "handoff" => flags(rest, &["--attempt", "--fence", "--commit"], &["--server"]).and_then(|flags| {
            let body = json!({ "fence": number(&flags, "--fence")?, "commit": required(&flags, "--commit")? });
            let path = format!("/v1/attempts/{}/handoff", identity(&flags, "--attempt")?);
            call(&flags, "POST", path, Some(body))
        }),
        "answer" => flags(rest, &["--decision", "--text"], &["--server"]).and_then(|flags| {
            let body = json!({ "text": required(&flags, "--text")? });
            let path = format!("/v1/decisions/{}/answer", identity(&flags, "--decision")?);
            call(&flags, "POST", path, Some(body))
        }),
        "cancel" => flags(rest, &["--attempt", "--reason"], &["--server"]).and_then(|flags| {
            let body = json!({ "reason": required(&flags, "--reason")? });
            let path = format!("/v1/attempts/{}/cancel", identity(&flags, "--attempt")?);
            call(&flags, "POST", path, Some(body))
        }),
        "hold" => hold_command(rest),
        "swarm" => swarm_command(rest),
        other => Err(Usage(format!("unknown command {other}"))),
    };
    outcome.unwrap_or_else(|Usage(message)| usage(&message))
}

fn usage(message: &str) -> i32 {
    let mut stderr = std::io::stderr().lock();
    let _ = writeln!(stderr, "{}", json!({ "error": message, "usage": USAGE }));
    EXIT_USAGE
}

fn hold_command(arguments: &[String]) -> Result<i32, Usage> {
    let Some(separator) = arguments.iter().position(|argument| argument == "--") else {
        return Err(Usage("hold requires -- <command> [args...]".into()));
    };
    let flag_args = arguments
        .get(..separator)
        .ok_or_else(|| Usage("hold requires -- <command> [args...]".into()))?;
    let command_args = arguments
        .get(separator.saturating_add(1)..)
        .ok_or_else(|| Usage("hold requires a command after --".into()))?;
    if command_args.is_empty() {
        return Err(Usage("hold requires a command after --".into()));
    }
    let flags = flags(
        flag_args,
        &["--scope", "--tool", "--session", "--purpose"],
        &["--lease-minutes", "--server"],
    )?;
    let lease_minutes = if flags.contains_key("--lease-minutes") {
        let minutes = number(&flags, "--lease-minutes")?;
        if !(crate::hold::MIN_HOLD_LEASE_MINUTES..=crate::hold::MAX_HOLD_LEASE_MINUTES)
            .contains(&minutes)
        {
            return Err(Usage(format!(
                "--lease-minutes must be between {} and {}",
                crate::hold::MIN_HOLD_LEASE_MINUTES,
                crate::hold::MAX_HOLD_LEASE_MINUTES
            )));
        }
        minutes
    } else {
        crate::hold::DEFAULT_HOLD_LEASE_MINUTES
    };
    let client = server(&flags)?;
    let spec = crate::hold::HoldSpec {
        scope: required(&flags, "--scope")?,
        tool: required(&flags, "--tool")?,
        session: required(&flags, "--session")?,
        purpose: required(&flags, "--purpose")?,
        lease_minutes,
        command: command_args.to_vec(),
    };
    Ok(crate::hold::run(&client, &spec))
}

// r[impl kiln.fleet.swarm.surface]
fn swarm_command(arguments: &[String]) -> Result<i32, Usage> {
    let Some((sub, rest)) = arguments.split_first() else {
        return Err(Usage("swarm requires a subcommand".into()));
    };
    match sub.as_str() {
        "list" => {
            let flags = flags(rest, &[], &["--server"])?;
            call(&flags, "GET", "/v1/swarms".to_owned(), None)
        }
        "status" => {
            let flags = flags(rest, &["--swarm"], &["--server"])?;
            let path = format!("/v1/swarms/{}", identity(&flags, "--swarm")?);
            call(&flags, "GET", path, None)
        }
        "create" => {
            let flags = flags(
                rest,
                &["--title", "--scope"],
                &[
                    "--max-concurrency",
                    "--max-repair-rounds",
                    "--budget",
                    "--stale-after-ms",
                    "--server",
                ],
            )?;
            let scopes: Vec<String> = required(&flags, "--scope")?
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            let mut body = json!({
                "title": required(&flags, "--title")?,
                "allowed_scopes": scopes,
            });
            insert_number(&mut body, &flags, "--max-concurrency", "max_concurrency")?;
            insert_number(
                &mut body,
                &flags,
                "--max-repair-rounds",
                "max_repair_rounds",
            )?;
            insert_number(&mut body, &flags, "--budget", "budget_ceiling_units")?;
            insert_number(&mut body, &flags, "--stale-after-ms", "stale_after_ms")?;
            call(&flags, "POST", "/v1/swarms".to_owned(), Some(body))
        }
        "spawn" => {
            let flags = flags(
                rest,
                &[
                    "--swarm",
                    "--name",
                    "--role",
                    "--harness",
                    "--model",
                    "--brief",
                ],
                &[
                    "--host",
                    "--scope",
                    "--requester",
                    "--attempt",
                    "--claim",
                    "--fence",
                    "--server",
                ],
            )?;
            let mut body = json!({
                "name": required(&flags, "--name")?,
                "role": required(&flags, "--role")?,
                "harness": required(&flags, "--harness")?,
                "model": required(&flags, "--model")?,
                "brief": required(&flags, "--brief")?,
            });
            if let Some(object) = body.as_object_mut() {
                if let Some(host) = flags.get("--host") {
                    object.insert("host".into(), json!(host));
                }
                if let Some(scope) = flags.get("--scope") {
                    object.insert("scope".into(), json!(scope));
                }
                if let Some(requester) = flags.get("--requester") {
                    object.insert("requester".into(), json!(requester));
                }
                if flags.contains_key("--attempt") {
                    object.insert("attempt".into(), json!(identity(&flags, "--attempt")?));
                }
                if flags.contains_key("--claim") {
                    object.insert("claim_identity".into(), json!(identity(&flags, "--claim")?));
                }
            }
            insert_number(&mut body, &flags, "--fence", "claim_fence")?;
            let path = format!("/v1/swarms/{}/members", identity(&flags, "--swarm")?);
            call(&flags, "POST", path, Some(body))
        }
        "member-state" => {
            let flags = flags(
                rest,
                &["--swarm", "--member", "--state"],
                &[
                    "--since-seq",
                    "--checkpoint",
                    "--board-cursor",
                    "--reason",
                    "--paused-ms",
                    "--budget-draw",
                    "--server",
                ],
            )?;
            let state_name = required(&flags, "--state")?;
            let state_json = match state_name.as_str() {
                "working" | "retired" | "terminal" => json!({ "state": state_name }),
                "waiting" => json!({
                    "state": "waiting",
                    "since_seq": number(&flags, "--since-seq")?,
                }),
                "paused_quota" => json!({
                    "state": "paused_quota",
                    "checkpoint_commit": flags.get("--checkpoint"),
                    "board_cursor": number(&flags, "--board-cursor")?,
                    "reason": required(&flags, "--reason")?,
                    "paused_ms": flags
                        .get("--paused-ms")
                        .map_or(Ok(crate::log::now_ms()), |v| v.parse::<u64>())
                        .map_err(|_| Usage("--paused-ms must be a non-negative integer".into()))?,
                }),
                other => {
                    return Err(Usage(format!(
                        "unknown member state {other}; expected working, waiting, paused_quota, retired, or terminal"
                    )));
                }
            };
            let mut body = json!({
                "action": "update_state",
                "member": required(&flags, "--member")?,
                "state": state_json,
            });
            insert_number(&mut body, &flags, "--budget-draw", "budget_draw_delta")?;
            let path = format!("/v1/swarms/{}/members", identity(&flags, "--swarm")?);
            call(&flags, "POST", path, Some(body))
        }
        "post" => {
            let flags = flags(
                rest,
                &["--swarm", "--sender", "--kind", "--body"],
                &["--mentions", "--reply-to", "--commit", "--server"],
            )?;
            let mentions: Vec<Value> = flags
                .get("--mentions")
                .map(|raw| {
                    raw.split(',')
                        .map(str::trim)
                        .filter(|token| !token.is_empty())
                        .map(parse_mention_cli)
                        .collect()
                })
                .unwrap_or_default();
            let mut body = json!({
                "sender": required(&flags, "--sender")?,
                "kind": required(&flags, "--kind")?,
                "mentions": mentions,
                "body": required(&flags, "--body")?,
            });
            insert_number(&mut body, &flags, "--reply-to", "in_reply_to")?;
            if let (Some(commit), Some(object)) = (flags.get("--commit"), body.as_object_mut()) {
                object.insert("candidate_commit".into(), json!(commit));
            }
            let path = format!("/v1/swarms/{}/board", identity(&flags, "--swarm")?);
            call(&flags, "POST", path, Some(body))
        }
        "read" => {
            let flags = flags(
                rest,
                &["--swarm"],
                &["--since", "--limit", "--seqs", "--member", "--server"],
            )?;
            let mut query = Vec::new();
            if flags.contains_key("--since") {
                query.push(format!("since={}", number(&flags, "--since")?));
            }
            if flags.contains_key("--limit") {
                query.push(format!("limit={}", number(&flags, "--limit")?));
            }
            if let Some(seqs) = flags.get("--seqs") {
                let mut validated = Vec::new();
                for token in seqs.split(',') {
                    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_digit()) {
                        return Err(Usage(
                            "--seqs must be a comma-separated list of positive integers".into(),
                        ));
                    }
                    let parsed = token.parse::<u64>().map_err(|_| {
                        Usage("--seqs must be a comma-separated list of positive integers".into())
                    })?;
                    validated.push(parsed.to_string());
                }
                if validated.is_empty() {
                    return Err(Usage(
                        "--seqs must be a comma-separated list of positive integers".into(),
                    ));
                }
                query.push(format!("seqs={}", validated.join(",")));
            }
            if let Some(member) = flags.get("--member") {
                let mut bytes = member.bytes();
                let valid = !member.is_empty()
                    && member.len() <= kiln_core::fleet::MAX_MEMBER_NAME_BYTES
                    && bytes
                        .next()
                        .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
                    && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
                if !valid {
                    return Err(Usage(
                        "--member must match [a-z0-9][a-z0-9-]* within 64 bytes".into(),
                    ));
                }
                query.push(format!("member={member}"));
            }
            let base = format!("/v1/swarms/{}/board", identity(&flags, "--swarm")?);
            let path = if query.is_empty() {
                base
            } else {
                format!("{base}?{}", query.join("&"))
            };
            call(&flags, "GET", path, None)
        }
        "verdict" => {
            let flags = flags(
                rest,
                &[
                    "--swarm",
                    "--verifier",
                    "--author",
                    "--commit",
                    "--decision",
                ],
                &["--findings", "--reason", "--server"],
            )?;
            let mut body = json!({
                "verifier": required(&flags, "--verifier")?,
                "author": required(&flags, "--author")?,
                "commit": required(&flags, "--commit")?,
                "verdict": required(&flags, "--decision")?,
            });
            if let Some(object) = body.as_object_mut() {
                if let Some(findings) = flags.get("--findings") {
                    let list: Vec<String> = findings
                        .split(';')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect();
                    object.insert("findings".into(), json!(list));
                }
                if let Some(reason) = flags.get("--reason") {
                    object.insert("reason".into(), json!(reason));
                }
            }
            let path = format!("/v1/swarms/{}/verdicts", identity(&flags, "--swarm")?);
            call(&flags, "POST", path, Some(body))
        }
        "watchdog" => {
            let flags = flags(rest, &["--swarm"], &["--apply", "--server"])?;
            let apply = match flags.get("--apply").map(String::as_str) {
                None | Some("true") => true,
                Some("false") => false,
                Some(_) => return Err(Usage("--apply must be true or false".into())),
            };
            let path = format!("/v1/swarms/{}/watchdog", identity(&flags, "--swarm")?);
            call(&flags, "POST", path, Some(json!({ "apply": apply })))
        }
        "failover" => {
            let flags = flags(
                rest,
                &["--swarm", "--member", "--model"],
                &["--harness", "--host", "--reason", "--server"],
            )?;
            let mut body = json!({
                "member": required(&flags, "--member")?,
                "replacement_model": required(&flags, "--model")?,
            });
            if let Some(object) = body.as_object_mut() {
                if let Some(harness) = flags.get("--harness") {
                    object.insert("replacement_harness".into(), json!(harness));
                }
                if let Some(host) = flags.get("--host") {
                    object.insert("replacement_host".into(), json!(host));
                }
                if let Some(reason) = flags.get("--reason") {
                    object.insert("reason".into(), json!(reason));
                }
            }
            let path = format!("/v1/swarms/{}/failover", identity(&flags, "--swarm")?);
            call(&flags, "POST", path, Some(body))
        }
        "graph" => {
            let flags = flags(rest, &["--swarm"], &["--up-to-seq", "--server"])?;
            let base = format!("/v1/swarms/{}/graph", identity(&flags, "--swarm")?);
            let path = if flags.contains_key("--up-to-seq") {
                format!("{base}?up_to_seq={}", number(&flags, "--up-to-seq")?)
            } else {
                base
            };
            call(&flags, "GET", path, None)
        }
        other => Err(Usage(format!("unknown swarm subcommand {other}"))),
    }
}

fn parse_mention_cli(token: &str) -> Value {
    let trimmed = token.strip_prefix('@').unwrap_or(token);
    if trimmed == "all" {
        json!({ "kind": "all" })
    } else if let Some(role) = trimmed.strip_prefix("role:") {
        json!({ "kind": "role", "target": role })
    } else {
        json!({ "kind": "member", "target": trimmed })
    }
}

fn refused(value: &Value) -> i32 {
    let mut stderr = std::io::stderr().lock();
    let _ = writeln!(stderr, "{value}");
    EXIT_REFUSED
}

fn flags(arguments: &[String], required_flags: &[&str], optional: &[&str]) -> Result<Flags, Usage> {
    let mut parsed = Flags::new();
    let mut iterator = arguments.iter();
    while let Some(name) = iterator.next() {
        if !required_flags.contains(&name.as_str()) && !optional.contains(&name.as_str()) {
            return Err(Usage(format!("unknown argument {name}")));
        }
        let value = iterator
            .next()
            .ok_or_else(|| Usage(format!("{name} needs a value")))?;
        if parsed.insert(name.clone(), value.clone()).is_some() {
            return Err(Usage(format!("{name} is repeated")));
        }
    }
    for name in required_flags {
        if !parsed.contains_key(*name) {
            return Err(Usage(format!("{name} is required")));
        }
    }
    Ok(parsed)
}

fn required(flags: &Flags, name: &str) -> Result<String, Usage> {
    flags
        .get(name)
        .cloned()
        .ok_or_else(|| Usage(format!("{name} is required")))
}

fn number(flags: &Flags, name: &str) -> Result<u64, Usage> {
    required(flags, name)?
        .parse::<u64>()
        .map_err(|_| Usage(format!("{name} must be a non-negative integer")))
}

fn insert_number(body: &mut Value, flags: &Flags, name: &str, field: &str) -> Result<(), Usage> {
    if flags.contains_key(name) {
        let value = number(flags, name)?;
        if let Some(object) = body.as_object_mut() {
            object.insert(field.into(), json!(value));
        }
    }
    Ok(())
}

fn identity(flags: &Flags, name: &str) -> Result<String, Usage> {
    let value = required(flags, name)?;
    if value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        Ok(value)
    } else {
        Err(Usage(format!(
            "{name} must be a 64-character lowercase hex id"
        )))
    }
}

fn machine_flag(flags: &Flags, name: &str) -> Result<String, Usage> {
    let value = required(flags, name)?;
    if crate::config::machine_label(&value) {
        Ok(value)
    } else {
        Err(Usage(format!("{name} must be a valid machine label")))
    }
}

fn attempt_id_flag(flags: &Flags, name: &str) -> Result<String, Usage> {
    let value = required(flags, name)?;
    if !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        Ok(value)
    } else {
        Err(Usage(format!("{name} must be a valid attempt id")))
    }
}

fn optional_bool(flags: &Flags, name: &str) -> Result<bool, Usage> {
    match flags.get(name).map(String::as_str) {
        None | Some("false") => Ok(false),
        Some("true") => Ok(true),
        Some(_) => Err(Usage(format!("{name} must be true or false"))),
    }
}

fn safe_path_id(value: &str, label: &str) -> Result<String, Usage> {
    if !value.is_empty()
        && value.len() <= 128
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        Ok(value.to_owned())
    } else {
        Err(Usage(format!("{label} must be a valid path identifier")))
    }
}

fn parse_tokens(arguments: &[String]) -> Result<ParsedRequest, Usage> {
    let parsed = flags(arguments, &[], &["--server"])?;
    Ok(ParsedRequest {
        server: parsed.get("--server").cloned(),
        method: "GET",
        path: "/v1/tokens".to_owned(),
        body: None,
    })
}

fn parse_approvals(arguments: &[String]) -> Result<ParsedRequest, Usage> {
    let parsed = flags(arguments, &[], &["--server"])?;
    Ok(ParsedRequest {
        server: parsed.get("--server").cloned(),
        method: "GET",
        path: "/v1/approvals".to_owned(),
        body: None,
    })
}

fn parse_id_token(arguments: &[String]) -> Result<ParsedRequest, Usage> {
    const VALUE_FLAGS: &[&str] = &[
        "--audience",
        "--repo",
        "--rev",
        "--branch",
        "--candidate",
        "--format",
        "--ttl",
        "--actor",
        "--fence",
        "--attempt",
        "--server",
    ];
    let mut parsed = Flags::new();
    let mut is_pull_request = false;
    let mut capabilities = Vec::new();
    let mut iterator = arguments.iter();
    while let Some(arg) = iterator.next() {
        match arg.as_str() {
            "--pr" => {
                if is_pull_request {
                    return Err(Usage("--pr is repeated".into()));
                }
                is_pull_request = true;
            }
            "--cap" => {
                let raw = iterator
                    .next()
                    .ok_or_else(|| Usage("--cap needs a WITH=CAN value".into()))?;
                let Some((with, can)) = raw.split_once('=') else {
                    return Err(Usage("--cap must be formatted as WITH=CAN".into()));
                };
                if with.trim().is_empty() || can.trim().is_empty() {
                    return Err(Usage("--cap must have non-empty WITH and CAN".into()));
                }
                capabilities.push(json!({ "with": with, "can": can }));
            }
            name if VALUE_FLAGS.contains(&name) => {
                let value = iterator
                    .next()
                    .ok_or_else(|| Usage(format!("{name} needs a value")))?;
                if parsed.insert(name.to_owned(), value.clone()).is_some() {
                    return Err(Usage(format!("{name} is repeated")));
                }
            }
            other => return Err(Usage(format!("unknown argument {other}"))),
        }
    }
    let audience = required(&parsed, "--audience")?;
    let repository = required(&parsed, "--repo")?;
    let revision = required(&parsed, "--rev")?;
    let branch = required(&parsed, "--branch")?;
    let candidate_id = required(&parsed, "--candidate")?;
    let format = parsed.get("--format").map_or("oidc_jwt", String::as_str);
    if !matches!(format, "oidc_jwt" | "ucan") {
        return Err(Usage("--format must be oidc_jwt or ucan".into()));
    }
    let ttl = if parsed.contains_key("--ttl") {
        Some(number(&parsed, "--ttl")?)
    } else {
        None
    };
    let fence = if parsed.contains_key("--fence") {
        Some(number(&parsed, "--fence")?)
    } else {
        None
    };
    let mut body = json!({
        "audience": audience,
        "format": format,
        "repository": repository,
        "revision": revision,
        "branch": branch,
        "candidate_id": candidate_id,
        "is_pull_request": is_pull_request,
    });
    if let Some(object) = body.as_object_mut() {
        if let Some(actor) = parsed.get("--actor") {
            object.insert("actor".into(), json!(actor));
        }
        if let Some(attempt) = parsed.get("--attempt") {
            object.insert("attempt_id".into(), json!(attempt));
        }
        if let Some(fence_value) = fence {
            object.insert("fence".into(), json!(fence_value));
        }
        if let Some(ttl_secs) = ttl {
            object.insert("requested_ttl_secs".into(), json!(ttl_secs));
        }
        if !capabilities.is_empty() {
            object.insert("requested_capabilities".into(), json!(capabilities));
        }
    }
    Ok(ParsedRequest {
        server: parsed.get("--server").cloned(),
        method: "POST",
        path: "/v1/workload-identity/token".to_owned(),
        body: Some(body),
    })
}

fn parse_token_create(arguments: &[String]) -> Result<ParsedRequest, Usage> {
    const VALUE_FLAGS: &[&str] = &["--label", "--owner", "--role", "--ttl-secs", "--server"];
    let mut parsed = Flags::new();
    let mut allowed_repos = Vec::new();
    let mut iterator = arguments.iter();
    while let Some(arg) = iterator.next() {
        match arg.as_str() {
            "--repo" => {
                let value = iterator
                    .next()
                    .ok_or_else(|| Usage("--repo needs a value".into()))?;
                allowed_repos.push(value.clone());
            }
            name if VALUE_FLAGS.contains(&name) => {
                let value = iterator
                    .next()
                    .ok_or_else(|| Usage(format!("{name} needs a value")))?;
                if parsed.insert(name.to_owned(), value.clone()).is_some() {
                    return Err(Usage(format!("{name} is repeated")));
                }
            }
            other => return Err(Usage(format!("unknown argument {other}"))),
        }
    }
    let label = required(&parsed, "--label")?;
    let owner = required(&parsed, "--owner")?;
    let role = parsed.get("--role").map_or("read_only", String::as_str);
    if !matches!(role, "admin" | "repo_writer" | "pr_author" | "read_only") {
        return Err(Usage(
            "--role must be admin, repo_writer, pr_author, or read_only".into(),
        ));
    }
    let ttl_secs = if parsed.contains_key("--ttl-secs") {
        Some(number(&parsed, "--ttl-secs")?)
    } else {
        None
    };
    let mut body = json!({
        "label": label,
        "owner": owner,
        "role": role,
        "allowed_repos": allowed_repos,
    });
    if let (Some(ttl), Some(object)) = (ttl_secs, body.as_object_mut()) {
        object.insert("ttl_secs".into(), json!(ttl));
    }
    Ok(ParsedRequest {
        server: parsed.get("--server").cloned(),
        method: "POST",
        path: "/v1/tokens".to_owned(),
        body: Some(body),
    })
}

fn parse_token_revoke(arguments: &[String]) -> Result<ParsedRequest, Usage> {
    let mut token_id: Option<String> = None;
    let mut cli_server: Option<String> = None;
    let mut iterator = arguments.iter();
    while let Some(arg) = iterator.next() {
        if arg == "--server" {
            let value = iterator
                .next()
                .ok_or_else(|| Usage("--server needs a value".into()))?;
            if cli_server.replace(value.clone()).is_some() {
                return Err(Usage("--server is repeated".into()));
            }
        } else if arg.starts_with("--") {
            return Err(Usage(format!("unknown argument {arg}")));
        } else if token_id.replace(arg.clone()).is_some() {
            return Err(Usage(format!("unexpected extra argument {arg}")));
        }
    }
    let id = token_id.ok_or_else(|| Usage("token-revoke requires <token-id>".into()))?;
    let id = safe_path_id(&id, "<token-id>")?;
    Ok(ParsedRequest {
        server: cli_server,
        method: "POST",
        path: format!("/v1/tokens/{id}/revoke"),
        body: Some(json!({})),
    })
}

fn parse_approve(arguments: &[String]) -> Result<ParsedRequest, Usage> {
    const VALUE_FLAGS: &[&str] = &[
        "--candidate",
        "--reason",
        "--repo",
        "--pr",
        "--rev",
        "--author",
        "--association",
        "--server",
    ];
    let mut approval_id: Option<String> = None;
    let mut parsed = Flags::new();
    let mut reject = false;
    let mut iterator = arguments.iter();
    while let Some(arg) = iterator.next() {
        match arg.as_str() {
            "--reject" => {
                if reject {
                    return Err(Usage("--reject is repeated".into()));
                }
                reject = true;
            }
            name if VALUE_FLAGS.contains(&name) => {
                let value = iterator
                    .next()
                    .ok_or_else(|| Usage(format!("{name} needs a value")))?;
                if parsed.insert(name.to_owned(), value.clone()).is_some() {
                    return Err(Usage(format!("{name} is repeated")));
                }
            }
            other if other.starts_with("--") => {
                return Err(Usage(format!("unknown argument {other}")));
            }
            positional => {
                if approval_id.replace(positional.to_owned()).is_some() {
                    return Err(Usage(format!("unexpected extra argument {positional}")));
                }
            }
        }
    }
    let id = approval_id.ok_or_else(|| Usage("approve requires <approval-id>".into()))?;
    let id = safe_path_id(&id, "<approval-id>")?;
    let candidate = required(&parsed, "--candidate")?;
    let pr_number = if parsed.contains_key("--pr") {
        Some(number(&parsed, "--pr")?)
    } else {
        None
    };
    if let Some(association) = parsed.get("--association").map(String::as_str)
        && !matches!(
            association,
            "owner" | "member" | "collaborator" | "contributor" | "first_time_contributor" | "none"
        )
    {
        return Err(Usage(
            "--association must be owner, member, collaborator, contributor, first_time_contributor, or none"
                .into(),
        ));
    }
    let mut body = json!({
        "expected_candidate_id": candidate,
        "candidate_id": candidate,
        "approve": !reject,
    });
    if let Some(object) = body.as_object_mut() {
        if let Some(reason) = parsed.get("--reason") {
            object.insert("reason".into(), json!(reason));
        }
        if let Some(repo) = parsed.get("--repo") {
            object.insert("repository".into(), json!(repo));
        }
        if let Some(pr_num) = pr_number {
            object.insert("pull_request_number".into(), json!(pr_num));
        }
        if let Some(rev) = parsed.get("--rev") {
            object.insert("revision".into(), json!(rev));
        }
        if let Some(author) = parsed.get("--author") {
            object.insert("author".into(), json!(author));
        }
        if let Some(association) = parsed.get("--association") {
            object.insert("association".into(), json!(association));
        }
    }
    Ok(ParsedRequest {
        server: parsed.get("--server").cloned(),
        method: "POST",
        path: format!("/v1/approvals/{id}/approve"),
        body: Some(body),
    })
}

fn parse_remediate_plan(arguments: &[String]) -> Result<ParsedRequest, Usage> {
    let parsed = flags(
        arguments,
        &["--repo", "--branch", "--rev", "--candidate", "--summary"],
        &[
            "--attr",
            "--drv",
            "--host",
            "--failed-check",
            "--gate",
            "--log-tail",
            "--server",
        ],
    )?;
    let has_nix_build = parsed.contains_key("--attr") || parsed.contains_key("--drv");
    let has_deploy = parsed.contains_key("--host") || parsed.contains_key("--failed-check");
    let has_gate = parsed.contains_key("--gate");
    let source_kinds = usize::from(has_nix_build) + usize::from(has_deploy) + usize::from(has_gate);
    if source_kinds > 1 {
        return Err(Usage(
            "specify only one failure source: --attr, --host/--failed-check, or --gate".into(),
        ));
    }
    let source = if has_nix_build {
        let attr_path = required(&parsed, "--attr")?;
        json!({
            "kind": "nix_build",
            "attr_path": attr_path,
            "drv_path": parsed.get("--drv"),
        })
    } else if has_deploy {
        let host = required(&parsed, "--host")?;
        let failed_check = required(&parsed, "--failed-check")?;
        json!({
            "kind": "deploy_guard_degraded",
            "host": host,
            "failed_check": failed_check,
        })
    } else if has_gate {
        json!({
            "kind": "check_gate",
            "gate_name": required(&parsed, "--gate")?,
        })
    } else {
        json!({ "kind": "nix_eval" })
    };
    let mut report = json!({
        "repository": required(&parsed, "--repo")?,
        "branch": required(&parsed, "--branch")?,
        "revision": required(&parsed, "--rev")?,
        "candidate_id": required(&parsed, "--candidate")?,
        "source": source,
        "error_summary": required(&parsed, "--summary")?,
    });
    if let (Some(log_tail), Some(object)) = (parsed.get("--log-tail"), report.as_object_mut()) {
        object.insert("log_tail".into(), json!(log_tail));
    }
    Ok(ParsedRequest {
        server: parsed.get("--server").cloned(),
        method: "POST",
        path: "/v1/remediate/plan".to_owned(),
        body: Some(json!({ "report": report })),
    })
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn resolve_client(cli_server: Option<&str>) -> Result<ApiClient, Usage> {
    if let Some(explicit) = cli_server {
        let client = ApiClient::new(explicit).map_err(Usage)?;
        let token = discover_server_from_cwd(Some(explicit))
            .and_then(|resolved| resolved.token)
            .or_else(|| non_empty_env(TOKEN_ENVIRONMENT));
        return Ok(client.with_bearer_token(token));
    }
    if let Some(resolved) = discover_server_from_cwd(None) {
        let token = resolved.token.or_else(|| non_empty_env(TOKEN_ENVIRONMENT));
        return Ok(ApiClient::new(&resolved.url)
            .map_err(Usage)?
            .with_bearer_token(token));
    }
    let fallback = non_empty_env(SERVER_ENVIRONMENT).ok_or_else(|| {
        Usage(format!(
            "--server, {SERVER_ENVIRONMENT}, git config kiln.url, or hosts.toml is required"
        ))
    })?;
    let token = non_empty_env(TOKEN_ENVIRONMENT);
    Ok(ApiClient::new(&fallback)
        .map_err(Usage)?
        .with_bearer_token(token))
}

fn server(flags: &Flags) -> Result<ApiClient, Usage> {
    resolve_client(flags.get("--server").map(String::as_str))
}

fn call_with_server(
    cli_server: Option<&str>,
    method: &str,
    path: String,
    body: Option<Value>,
) -> Result<i32, Usage> {
    let client = resolve_client(cli_server)?;
    Ok(match client.request(method, &path, body.as_ref()) {
        Ok((status, value)) if (200..300).contains(&status) => {
            println!("{value}");
            EXIT_OK
        }
        Ok((status, value)) => refused(&json!({ "status": status, "response": value })),
        Err(error) => refused(&json!({ "error": error })),
    })
}

fn execute_parsed(request: ParsedRequest) -> Result<i32, Usage> {
    call_with_server(
        request.server.as_deref(),
        request.method,
        request.path,
        request.body,
    )
}

fn call(flags: &Flags, method: &str, path: String, body: Option<Value>) -> Result<i32, Usage> {
    call_with_server(
        flags.get("--server").map(String::as_str),
        method,
        path,
        body,
    )
}

fn endpoint(client: &ApiClient, path: &str) -> Result<Value, String> {
    match client.request("GET", path, None) {
        Ok((status, value)) if (200..300).contains(&status) => Ok(value),
        Ok((status, value)) => Err(format!("{path} returned {status}: {value}")),
        Err(error) => Err(error),
    }
}

fn overview(client: &ApiClient) -> Result<Value, String> {
    Ok(json!({
        "health": endpoint(client, "/v1/health")?,
        "claims": endpoint(client, "/v1/claims")?,
        "work": endpoint(client, "/v1/work")?,
        "attempts": endpoint(client, "/v1/attempts")?,
        "decisions": endpoint(client, "/v1/decisions")?,
    }))
}

fn array_len(value: &Value, pointer: &str) -> usize {
    value
        .pointer(pointer)
        .and_then(Value::as_array)
        .map_or(0, Vec::len)
}

fn open_decisions(value: &Value) -> usize {
    value
        .pointer("/decisions")
        .and_then(Value::as_array)
        .map_or(0, |rows| {
            rows.iter()
                .filter(|row| {
                    row.get("answer").is_none_or(Value::is_null)
                        && row.get("closed_ms").is_none_or(Value::is_null)
                })
                .count()
        })
}

fn counts(snapshot: &Value) -> (usize, usize, usize, usize) {
    (
        array_len(snapshot, "/claims/claims"),
        snapshot
            .pointer("/work/ready_unclaimed")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize,
        array_len(snapshot, "/attempts/attempts"),
        open_decisions(snapshot),
    )
}

fn status(flags: &Flags) -> Result<i32, Usage> {
    let client = server(flags)?;
    let format = flags.get("--format").map_or("json", String::as_str);
    if !matches!(format, "json" | "waybar" | "tmux") {
        return Err(Usage("--format must be json, waybar or tmux".into()));
    }
    let snapshot = overview(&client).map_err(Usage)?;
    let (claims, ready, attempts, decisions) = counts(&snapshot);
    let machine = snapshot
        .pointer("/health/machine")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    match format {
        "waybar" => println!(
            "{}",
            json!({
                "text": format!("Fleet C{claims} R{ready} A{attempts} D{decisions}"),
                "alt": "fleet",
                "class": if decisions > 0 { "fleet-attention" } else { "fleet" },
                "tooltip": format!("{machine}: {claims} claims, {ready} ready work, {attempts} attempts, {decisions} open decisions"),
            })
        ),
        "tmux" => println!("Fleet C:{claims} R:{ready} A:{attempts} D:{decisions}"),
        _ => println!(
            "{}",
            json!({
                "machine": machine,
                "claims": claims,
                "ready_work": ready,
                "attempts": attempts,
                "open_decisions": decisions,
            })
        ),
    }
    Ok(EXIT_OK)
}

fn scope_label(scope: &Value) -> String {
    let target = scope
        .pointer("/target/repository")
        .or_else(|| scope.pointer("/target/machine"))
        .or_else(|| scope.get("target"))
        .and_then(Value::as_str)
        .unwrap_or("?");
    let path = scope
        .pointer("/path/path")
        .or_else(|| scope.get("path"))
        .and_then(Value::as_str)
        .unwrap_or("whole");
    if path == "whole" {
        target.to_owned()
    } else {
        format!("{target} {path}")
    }
}

fn label(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

fn dashboard(snapshot: &Value) -> String {
    let (claims, ready, attempts, decisions) = counts(snapshot);
    let machine = snapshot
        .pointer("/health/machine")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let mut text = format!(
        "Fleet {machine}\nclaims {claims}  ready {ready}  attempts {attempts}  open decisions {decisions}\n\nClaims\n"
    );
    if let Some(rows) = snapshot.pointer("/claims/claims").and_then(Value::as_array) {
        for row in rows {
            let identity = row.get("identity").and_then(Value::as_str).unwrap_or("");
            let holder = row
                .pointer("/holder/tool")
                .and_then(Value::as_str)
                .unwrap_or("?");
            let purpose = row.get("purpose").and_then(Value::as_str).unwrap_or("");
            text.push_str(&format!(
                "  {}  {:<40} {}  {}\n",
                identity.chars().take(12).collect::<String>(),
                scope_label(row.get("scope").unwrap_or(&Value::Null)),
                holder,
                purpose.chars().take(60).collect::<String>(),
            ));
        }
    }
    text.push_str("\nAttempts\n");
    if let Some(rows) = snapshot
        .pointer("/attempts/attempts")
        .and_then(Value::as_array)
    {
        for row in rows {
            let identity = row.get("attempt").and_then(Value::as_str).unwrap_or("");
            let state = row.get("state").cloned().unwrap_or(Value::Null);
            let repository = row.get("repository").and_then(Value::as_str).unwrap_or("");
            text.push_str(&format!(
                "  {}  {:<24} {}\n",
                identity.chars().take(12).collect::<String>(),
                label(&state).chars().take(24).collect::<String>(),
                repository,
            ));
        }
    }
    text
}

fn watch_command(client: &ApiClient, line: &str) -> String {
    let mut parts = line.splitn(4, ' ');
    let Some(command) = parts.next() else {
        return "No command.".into();
    };
    let identity = parts.next().unwrap_or_default();
    let valid_identity = |value: &str| {
        value.len() == 64
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    };
    let request = match command {
        "help" => {
            return "renew ID FENCE [MINUTES] | release ID FENCE [NOTE] | answer ID TEXT | cancel ID REASON | quit"
                .into()
        }
        "renew" => {
            let Some(fence) = parts.next().and_then(|value| value.parse::<u64>().ok()) else {
                return "renew needs ID FENCE [MINUTES]".into();
            };
            if !valid_identity(identity) {
                return "renew needs a 64-character lowercase hex claim id".into();
            }
            let mut body = json!({ "fence": fence });
            if let Some(minutes) = parts.next().and_then(|value| value.parse::<u64>().ok())
                && let Some(object) = body.as_object_mut() {
                    object.insert("lease_minutes".into(), json!(minutes));
                }
            (
                "POST",
                format!("/v1/claims/{identity}/renew"),
                Some(body),
            )
        }
        "release" => {
            let Some(fence) = parts.next().and_then(|value| value.parse::<u64>().ok()) else {
                return "release needs ID FENCE [NOTE]".into();
            };
            if !valid_identity(identity) {
                return "release needs a 64-character lowercase hex claim id".into();
            }
            let mut body = json!({ "fence": fence });
            if let Some(note) = parts.next().filter(|note| !note.trim().is_empty())
                && let Some(object) = body.as_object_mut() {
                    object.insert("note".into(), json!(note));
                }
            (
                "POST",
                format!("/v1/claims/{identity}/release"),
                Some(body),
            )
        }
        "answer" => {
            let Some(text) = parts.next().filter(|text| !text.trim().is_empty()) else {
                return "answer needs ID TEXT".into();
            };
            if !valid_identity(identity) {
                return "answer needs a 64-character lowercase hex decision id".into();
            }
            (
                "POST",
                format!("/v1/decisions/{identity}/answer"),
                Some(json!({ "text": text })),
            )
        }
        "cancel" => {
            let Some(reason) = parts.next().filter(|reason| !reason.trim().is_empty()) else {
                return "cancel needs ID REASON".into();
            };
            if !valid_identity(identity) {
                return "cancel needs a 64-character lowercase hex attempt id".into();
            }
            (
                "POST",
                format!("/v1/attempts/{identity}/cancel"),
                Some(json!({ "reason": reason })),
            )
        }
        other => return format!("Unknown command {other}. Type help."),
    };
    match client.request(request.0, &request.1, request.2.as_ref()) {
        Ok((status, value)) => format!("{status} {value}"),
        Err(error) => error,
    }
}

fn watch(flags: &Flags) -> Result<i32, Usage> {
    let client = server(flags)?;
    let interval = flags
        .get("--interval")
        .map_or(Ok(5_u64), |value| value.parse::<u64>())
        .map_err(|_| Usage("--interval must be a positive integer".into()))?;
    if interval == 0 || interval > 3_600 {
        return Err(Usage(
            "--interval must be between 1 and 3600 seconds".into(),
        ));
    }
    let iterations = flags
        .get("--iterations")
        .map_or(Ok(0_u64), |value| value.parse::<u64>())
        .map_err(|_| Usage("--iterations must be a non-negative integer".into()))?;
    let (sender, receiver) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            match line {
                Ok(line) => {
                    if sender.send(line).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });
    let mut seen = 0_u64;
    let mut notice = String::new();
    loop {
        let body = match overview(&client) {
            Ok(snapshot) => dashboard(&snapshot),
            Err(error) => format!("Fleet unavailable: {error}\n"),
        };
        print!(
            "\x1b[2J\x1b[H{body}\n{notice}\nUpdated {}s\nCommands: renew ID FENCE [MINUTES] | release ID FENCE [NOTE] | answer ID TEXT | cancel ID REASON | quit",
            crate::log::now_ms() / 1_000
        );
        std::io::stdout()
            .flush()
            .map_err(|_| Usage("cannot write the watch display".into()))?;
        seen += 1;
        if iterations != 0 && seen >= iterations {
            return Ok(EXIT_OK);
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(interval);
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            match receiver.recv_timeout(remaining) {
                Ok(line) => {
                    let line = line.trim();
                    if line.eq_ignore_ascii_case("quit") || line.eq_ignore_ascii_case("q") {
                        return Ok(EXIT_OK);
                    }
                    if line.is_empty() {
                        continue;
                    }
                    notice = watch_command(&client, line);
                    break;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    std::thread::sleep(remaining);
                    break;
                }
            }
        }
    }
}

fn mcp(flags: &Flags) -> Result<i32, Usage> {
    let client = server(flags)?;
    let mut session = McpServer::new(client, flags.get("--tool").cloned());
    let stdin = std::io::stdin().lock();
    let stdout = std::io::stdout().lock();
    Ok(match session.run(stdin, stdout) {
        Ok(()) => EXIT_OK,
        Err(error) => refused(&json!({ "error": error })),
    })
}

fn check_config(flags: &Flags) -> i32 {
    let path = PathBuf::from(flags.get("--config").cloned().unwrap_or_default());
    match FleetConfig::load(&path) {
        Ok(config) => {
            println!(
                "{}",
                json!({
                    "valid": true,
                    "schema": config.schema,
                    "machine": config.machine,
                    "listen": config.listen,
                    "dispatch": config.dispatch.enabled,
                    "swarm": config.active_swarm().is_some(),
                })
            );
            EXIT_OK
        }
        Err(error) => refused(&json!({ "valid": false, "error": error })),
    }
}

fn run(flags: &Flags) -> i32 {
    let path = PathBuf::from(flags.get("--config").cloned().unwrap_or_default());
    let console_url = flags.get("--console-url").map(String::as_str);
    match serve_with_console_url(&path, console_url) {
        Ok(()) => EXIT_OK,
        Err(error) => {
            log::warn("service.failed", json!({ "error": error }));
            refused(&json!({ "error": error }))
        }
    }
}

/// Start the API listeners and the dispatch thread, then wait on them.
///
/// # Errors
/// Returns a start-up diagnostic.
pub fn serve(path: &std::path::Path) -> Result<(), String> {
    serve_with_console_url(path, None)
}

fn serve_with_console_url(
    path: &std::path::Path,
    cli_console_url: Option<&str>,
) -> Result<(), String> {
    let mut config = FleetConfig::load(path)?;
    if let Some(raw) = cli_console_url {
        config.console_url = Some(validate_console_url(raw)?);
    } else if config.console_url.is_none() {
        match std::env::var(CONSOLE_URL_ENVIRONMENT) {
            Ok(raw) => config.console_url = Some(validate_console_url(&raw)?),
            Err(std::env::VarError::NotPresent) => {}
            Err(std::env::VarError::NotUnicode(_)) => {
                return Err(format!("{CONSOLE_URL_ENVIRONMENT} is not valid UTF-8"));
            }
        }
    }
    let addresses = config.listen_addresses()?;
    let service = Arc::new(Service::new(config)?);
    let listeners = server::bind(&addresses)?;
    // The dispatcher owns a non-Send store connection, so it is built on its
    // own thread and reports start-up through a channel.
    let (ready, started) = std::sync::mpsc::channel::<Result<(), String>>();
    let dispatch_service = Arc::clone(&service);
    let dispatch = std::thread::Builder::new()
        .name("kiln-fleet-dispatch".into())
        .spawn(move || match Dispatcher::new(dispatch_service) {
            Ok(dispatcher) => {
                let _ = ready.send(Ok(()));
                dispatcher.run();
            }
            Err(error) => {
                let _ = ready.send(Err(error));
            }
        })
        .map_err(|error| format!("cannot start the dispatch thread: {error}"))?;
    started
        .recv()
        .map_err(|_| "the dispatch thread stopped during start-up".to_owned())??;
    if service.config.herdr_core.is_some() {
        let observer = Arc::clone(&service);
        if std::thread::Builder::new()
            .name("kiln-herdr-core-observer".into())
            .spawn(move || observer.observe_core())
            .is_err()
        {
            log::warn("core.observer_thread_unavailable", json!({}));
        }
    }
    let api = server::spawn(listeners, &service)?;
    log::info(
        "service.started",
        json!({ "machine": service.config.machine, "listen": service.config.listen, "dispatch": service.config.dispatch.enabled }),
    );
    let _ = dispatch.join();
    for handle in api {
        let _ = handle.join();
    }
    Err("the service threads stopped".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn usage_documents_all_new_subcommands() {
        for subcommand in [
            "id-token",
            "tokens",
            "token-create",
            "token-revoke",
            "approvals",
            "approve",
            "remediate-plan",
            "hosts.toml",
            "KILN_FLEET_TOKEN",
        ] {
            assert!(USAGE.contains(subcommand), "USAGE missing {subcommand}");
        }
    }

    #[test]
    fn parses_id_token_oidc_and_ucan_and_rejects_invalid_inputs() {
        let oidc = parse_id_token(&args(&[
            "--audience",
            "kiln-deploy",
            "--repo",
            "OnixResearch/kiln",
            "--rev",
            "abcdef0123456789",
            "--branch",
            "main",
            "--candidate",
            "cand-1",
            "--server",
            "http://127.0.0.1:8095",
        ]));
        assert_eq!(
            oidc,
            Ok(ParsedRequest {
                server: Some("http://127.0.0.1:8095".to_owned()),
                method: "POST",
                path: "/v1/workload-identity/token".to_owned(),
                body: Some(json!({
                    "audience": "kiln-deploy",
                    "format": "oidc_jwt",
                    "repository": "OnixResearch/kiln",
                    "revision": "abcdef0123456789",
                    "branch": "main",
                    "candidate_id": "cand-1",
                    "is_pull_request": false,
                })),
            })
        );

        let ucan = parse_id_token(&args(&[
            "--audience",
            "aws",
            "--repo",
            "OnixResearch/kiln",
            "--rev",
            "1234567890",
            "--branch",
            "pr/42",
            "--candidate",
            "cand-2",
            "--format",
            "ucan",
            "--ttl",
            "120",
            "--actor",
            "agent-1",
            "--fence",
            "7",
            "--attempt",
            "att-9",
            "--pr",
            "--cap",
            "repo:OnixResearch/kiln=deploy:write",
        ]));
        assert_eq!(
            ucan,
            Ok(ParsedRequest {
                server: None,
                method: "POST",
                path: "/v1/workload-identity/token".to_owned(),
                body: Some(json!({
                    "audience": "aws",
                    "format": "ucan",
                    "repository": "OnixResearch/kiln",
                    "revision": "1234567890",
                    "branch": "pr/42",
                    "candidate_id": "cand-2",
                    "is_pull_request": true,
                    "actor": "agent-1",
                    "attempt_id": "att-9",
                    "fence": 7,
                    "requested_ttl_secs": 120,
                    "requested_capabilities": [
                        { "with": "repo:OnixResearch/kiln", "can": "deploy:write" }
                    ],
                })),
            })
        );

        assert!(parse_id_token(&args(&["--audience", "aws"])).is_err());
        assert!(
            parse_id_token(&args(&[
                "--audience",
                "aws",
                "--repo",
                "a/b",
                "--rev",
                "r",
                "--branch",
                "main",
                "--candidate",
                "c",
                "--format",
                "saml",
            ]))
            .is_err()
        );
        assert!(
            parse_id_token(&args(&[
                "--audience",
                "aws",
                "--repo",
                "a/b",
                "--rev",
                "r",
                "--branch",
                "main",
                "--candidate",
                "c",
                "--pr",
                "--pr",
            ]))
            .is_err()
        );
        assert!(
            parse_id_token(&args(&[
                "--audience",
                "aws",
                "--repo",
                "a/b",
                "--rev",
                "r",
                "--branch",
                "main",
                "--candidate",
                "c",
                "--cap",
                "missing-equals",
            ]))
            .is_err()
        );
    }

    #[test]
    fn parses_tokens_token_create_and_token_revoke() {
        assert_eq!(
            parse_tokens(&args(&["--server", "http://127.0.0.1:8095"])),
            Ok(ParsedRequest {
                server: Some("http://127.0.0.1:8095".to_owned()),
                method: "GET",
                path: "/v1/tokens".to_owned(),
                body: None,
            })
        );
        assert!(parse_tokens(&args(&["--bogus", "1"])).is_err());

        let created = parse_token_create(&args(&[
            "--label",
            "ci-bot",
            "--owner",
            "britton",
            "--role",
            "repo_writer",
            "--repo",
            "OnixResearch/*",
            "--repo",
            "brittonr/nix-redox",
            "--ttl-secs",
            "3600",
        ]));
        assert_eq!(
            created,
            Ok(ParsedRequest {
                server: None,
                method: "POST",
                path: "/v1/tokens".to_owned(),
                body: Some(json!({
                    "label": "ci-bot",
                    "owner": "britton",
                    "role": "repo_writer",
                    "allowed_repos": ["OnixResearch/*", "brittonr/nix-redox"],
                    "ttl_secs": 3600,
                })),
            })
        );
        assert!(
            parse_token_create(&args(&[
                "--label",
                "ci-bot",
                "--owner",
                "britton",
                "--role",
                "superuser",
            ]))
            .is_err()
        );
        assert!(parse_token_create(&args(&["--label", "only-label"])).is_err());

        let tok_id = "a".repeat(64);
        assert_eq!(
            parse_token_revoke(&args(&[&tok_id, "--server", "http://127.0.0.1:8095"])),
            Ok(ParsedRequest {
                server: Some("http://127.0.0.1:8095".to_owned()),
                method: "POST",
                path: format!("/v1/tokens/{tok_id}/revoke"),
                body: Some(json!({})),
            })
        );
        assert!(parse_token_revoke(&args(&[])).is_err());
        assert!(parse_token_revoke(&args(&["../etc"])).is_err());
        assert!(parse_token_revoke(&args(&["tok-1", "tok-2"])).is_err());
    }

    #[test]
    fn parses_approvals_and_approve_commands() {
        assert_eq!(
            parse_approvals(&args(&[])),
            Ok(ParsedRequest {
                server: None,
                method: "GET",
                path: "/v1/approvals".to_owned(),
                body: None,
            })
        );

        let approved = parse_approve(&args(&[
            "pr-42",
            "--candidate",
            "cand-42",
            "--reason",
            "reviewed diff",
            "--repo",
            "OnixResearch/kiln",
            "--pr",
            "42",
            "--rev",
            "deadbeef",
            "--author",
            "external-dev",
        ]));
        assert_eq!(
            approved,
            Ok(ParsedRequest {
                server: None,
                method: "POST",
                path: "/v1/approvals/pr-42/approve".to_owned(),
                body: Some(json!({
                    "expected_candidate_id": "cand-42",
                    "candidate_id": "cand-42",
                    "approve": true,
                    "reason": "reviewed diff",
                    "repository": "OnixResearch/kiln",
                    "pull_request_number": 42,
                    "revision": "deadbeef",
                    "author": "external-dev",
                })),
            })
        );

        let rejected = parse_approve(&args(&[
            "pr-42",
            "--candidate",
            "cand-42",
            "--reject",
            "--reason",
            "needs tests",
        ]));
        assert_eq!(
            rejected,
            Ok(ParsedRequest {
                server: None,
                method: "POST",
                path: "/v1/approvals/pr-42/approve".to_owned(),
                body: Some(json!({
                    "expected_candidate_id": "cand-42",
                    "candidate_id": "cand-42",
                    "approve": false,
                    "reason": "needs tests",
                })),
            })
        );

        assert!(parse_approve(&args(&["--candidate", "cand-1"])).is_err());
        assert!(parse_approve(&args(&["pr-42"])).is_err());
        assert!(parse_approve(&args(&["../bad", "--candidate", "cand-1"])).is_err());
        assert!(
            parse_approve(&args(&[
                "pr-42",
                "--candidate",
                "cand-1",
                "--reject",
                "--reject",
            ]))
            .is_err()
        );
    }

    #[test]
    fn parses_remediate_plan_sources_and_rejects_conflicts() {
        let nix_build = parse_remediate_plan(&args(&[
            "--repo",
            "OnixResearch/kiln",
            "--branch",
            "main",
            "--rev",
            "abc123",
            "--candidate",
            "cand-9",
            "--summary",
            "clippy failed",
            "--attr",
            "packages.x86_64-linux.kiln",
        ]));
        assert_eq!(
            nix_build,
            Ok(ParsedRequest {
                server: None,
                method: "POST",
                path: "/v1/remediate/plan".to_owned(),
                body: Some(json!({
                    "report": {
                        "repository": "OnixResearch/kiln",
                        "branch": "main",
                        "revision": "abc123",
                        "candidate_id": "cand-9",
                        "source": {
                            "kind": "nix_build",
                            "attr_path": "packages.x86_64-linux.kiln",
                            "drv_path": null,
                        },
                        "error_summary": "clippy failed",
                    }
                })),
            })
        );

        let deploy_guard = parse_remediate_plan(&args(&[
            "--repo",
            "OnixResearch/onix-core",
            "--branch",
            "main",
            "--rev",
            "def456",
            "--candidate",
            "cand-10",
            "--summary",
            "systemd unit degraded",
            "--host",
            "aspen1",
            "--failed-check",
            "kiln-fleet.service",
        ]));
        assert_eq!(
            deploy_guard,
            Ok(ParsedRequest {
                server: None,
                method: "POST",
                path: "/v1/remediate/plan".to_owned(),
                body: Some(json!({
                    "report": {
                        "repository": "OnixResearch/onix-core",
                        "branch": "main",
                        "revision": "def456",
                        "candidate_id": "cand-10",
                        "source": {
                            "kind": "deploy_guard_degraded",
                            "host": "aspen1",
                            "failed_check": "kiln-fleet.service",
                        },
                        "error_summary": "systemd unit degraded",
                    }
                })),
            })
        );

        let nix_eval = parse_remediate_plan(&args(&[
            "--repo",
            "OnixResearch/kiln",
            "--branch",
            "main",
            "--rev",
            "abc123",
            "--candidate",
            "cand-11",
            "--summary",
            "flake eval failed",
        ]));
        assert_eq!(
            nix_eval,
            Ok(ParsedRequest {
                server: None,
                method: "POST",
                path: "/v1/remediate/plan".to_owned(),
                body: Some(json!({
                    "report": {
                        "repository": "OnixResearch/kiln",
                        "branch": "main",
                        "revision": "abc123",
                        "candidate_id": "cand-11",
                        "source": { "kind": "nix_eval" },
                        "error_summary": "flake eval failed",
                    }
                })),
            })
        );

        assert!(
            parse_remediate_plan(&args(&[
                "--repo",
                "OnixResearch/kiln",
                "--branch",
                "main",
                "--rev",
                "abc123",
                "--candidate",
                "cand-12",
                "--summary",
                "conflict",
                "--attr",
                "pkgs.foo",
                "--host",
                "aspen1",
                "--failed-check",
                "health",
            ]))
            .is_err()
        );
        assert!(
            parse_remediate_plan(&args(&[
                "--repo",
                "OnixResearch/kiln",
                "--branch",
                "main",
                "--rev",
                "abc123",
                "--candidate",
                "cand-13",
                "--summary",
                "missing check",
                "--host",
                "aspen1",
            ]))
            .is_err()
        );
    }
}
