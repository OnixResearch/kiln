//! Thin CLI shell for `kiln-zulip-bridge`.
//!
//! Subcommands:
//!   kiln-zulip-bridge check-config --config <path>
//!   kiln-zulip-bridge send --config <path> --stream <name> --topic <topic> --content <text>
//!   kiln-zulip-bridge mirror-claim --config <path> --event <json-file>
//!   kiln-zulip-bridge run --config <path> --kiln-server <url> [--kiln-token-file <path>]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use kiln_adapter_zulip::{
    CoordinationEvent, KilnFleetHttpClient, ZulipAdapterConfig, ZulipHttpClient,
    bound_and_scrub_content, format_topic, load_secret_file, route_coordination_event,
    run_dual_loops,
};
use kiln_provider_api::messaging::{ChannelRef, MessagingPort, OutboundMessage, ThreadKey};
use serde_json::json;

fn main() {
    if let Err(error) = run_cli() {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

fn run_cli() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let Some(subcommand) = args.next() else {
        return Err(usage());
    };
    if matches!(subcommand.as_str(), "-h" | "--help" | "help") {
        println!("{}", usage());
        return Ok(());
    }
    let flags = parse_flags(args.collect())?;
    let config_path = PathBuf::from(required(&flags, "--config")?);
    let config = load_config(&config_path)?;

    match subcommand.as_str() {
        "check-config" => {
            let _api_key = load_secret_file(&config.api_key_file).map_err(|e| e.to_string())?;
            println!(
                "{}",
                json!({
                    "ok": true,
                    "schema": config.schema,
                    "enabled": config.enabled,
                    "site_url": config.normalized_site_url(),
                    "bot_email": config.bot_email,
                    "api_key_loaded": true,
                    "allowed_senders": config.allowed_senders.len(),
                    "admin_senders": config.admin_senders.len(),
                })
            );
            Ok(())
        }
        "send" => {
            let stream = required(&flags, "--stream")?;
            let topic_raw = required(&flags, "--topic")?;
            let content_raw = required(&flags, "--content")?;
            let mut client =
                ZulipHttpClient::from_config(config.clone()).map_err(|e| e.to_string())?;
            let topic = format_topic(topic_raw, config.topics.max_topic_bytes);
            let content = bound_and_scrub_content(content_raw, config.limits.max_message_bytes);
            let channel = ChannelRef::channel(stream).map_err(|e| format!("{e:?}"))?;
            let thread = Some(ThreadKey::new(topic.clone()).map_err(|e| format!("{e:?}"))?);
            let outbound = OutboundMessage::new(channel, thread, content);
            let receipt = client.post(&outbound).map_err(|e| format!("{e:?}"))?;
            println!(
                "{}",
                json!({
                    "ok": true,
                    "id": receipt.id.native_id.as_str(),
                    "stream": stream,
                    "topic": topic,
                })
            );
            Ok(())
        }
        "mirror-claim" => {
            let event_path = PathBuf::from(required(&flags, "--event")?);
            let event_bytes = std::fs::read(&event_path).map_err(|err| {
                format!(
                    "cannot read coordination event `{}`: {err}",
                    event_path.display()
                )
            })?;
            let event: CoordinationEvent = serde_json::from_slice(&event_bytes)
                .map_err(|err| format!("invalid coordination event JSON: {err}"))?;
            let routed = route_coordination_event(&event, &config);
            let outbound = routed.to_port_message().map_err(|e| format!("{e:?}"))?;
            let mut client = ZulipHttpClient::from_config(config).map_err(|e| e.to_string())?;
            let receipt = client.post(&outbound).map_err(|e| format!("{e:?}"))?;
            println!(
                "{}",
                json!({
                    "ok": true,
                    "id": receipt.id.native_id.as_str(),
                    "stream": routed.stream,
                    "topic": routed.topic,
                })
            );
            Ok(())
        }
        "run" => {
            if !config.enabled {
                return Err(
                    "zulip adapter is disabled in configuration (`enabled: false`)".to_owned(),
                );
            }
            let kiln_server = required(&flags, "--kiln-server")?;
            let kiln_token_file = flags.get("--kiln-token-file").map(PathBuf::from);
            let zulip = ZulipHttpClient::from_config(config.clone()).map_err(|e| e.to_string())?;
            let kiln = KilnFleetHttpClient::new(
                kiln_server,
                kiln_token_file.as_deref(),
                config.limits.request_timeout_ms,
                config.limits.watch_wait_ms,
                config.limits.max_response_bytes,
            )?;
            let shutdown = Arc::new(AtomicBool::new(false));
            run_dual_loops(config, zulip, kiln, &shutdown);
            Ok(())
        }
        other => Err(format!("unknown subcommand `{other}`\n{}", usage())),
    }
}

fn load_config(path: &Path) -> Result<ZulipAdapterConfig, String> {
    let bytes = std::fs::read(path)
        .map_err(|err| format!("cannot read config `{}`: {err}", path.display()))?;
    ZulipAdapterConfig::from_json_bytes(&bytes).map_err(|err| err.to_string())
}

fn parse_flags(arguments: Vec<String>) -> Result<BTreeMap<String, String>, String> {
    let mut flags = BTreeMap::new();
    let mut iter = arguments.into_iter();
    while let Some(flag) = iter.next() {
        if !flag.starts_with("--") {
            return Err(format!(
                "unexpected positional argument `{flag}`\n{}",
                usage()
            ));
        }
        let value = iter
            .next()
            .ok_or_else(|| format!("{flag} requires a value"))?;
        if flags.insert(flag.clone(), value).is_some() {
            return Err(format!("{flag} was specified more than once"));
        }
    }
    Ok(flags)
}

fn required<'a>(flags: &'a BTreeMap<String, String>, name: &str) -> Result<&'a str, String> {
    flags
        .get(name)
        .map(String::as_str)
        .ok_or_else(|| format!("{name} is required"))
}

fn usage() -> String {
    [
        "usage:",
        "  kiln-zulip-bridge check-config --config <path>",
        "  kiln-zulip-bridge send --config <path> --stream <name> --topic <topic> --content <text>",
        "  kiln-zulip-bridge mirror-claim --config <path> --event <json-file>",
        "  kiln-zulip-bridge run --config <path> --kiln-server <url> [--kiln-token-file <path>]",
    ]
    .join("\n")
}
