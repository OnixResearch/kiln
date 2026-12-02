//! Thin CLI shell for `kiln-zulip-bridge`.
//!
//! Subcommands:
//!   kiln-zulip-bridge check-config --config <path>
//!   kiln-zulip-bridge send --config <path> --stream <name> --topic <topic> --content <text>
//!   kiln-zulip-bridge mirror-claim --config <path> --event <json-file>
//!   kiln-zulip-bridge run --config <path> --kiln-server <url> [--kiln-token-file <path>]

use kiln_provider_api::messaging::MessagingPort as _;

const MAX_CLI_FLAGS: usize = 32;

#[allow(
    unknown_lints,
    ambient_env,
    reason = "the binary composition root captures argv once before pure argument admission"
)]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(error) = run_cli(&args) {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

fn run_cli(args: &[String]) -> Result<(), String> {
    let Some((subcommand, rest)) = args.split_first() else {
        return Err(usage());
    };
    if matches!(subcommand.as_str(), "-h" | "--help" | "help") {
        println!("{}", usage());
        return Ok(());
    }
    let flags = parse_flags(rest)?;
    let config_path = std::path::PathBuf::from(required(&flags, "--config")?);
    let config = load_config(&config_path)?;

    match subcommand.as_str() {
        "check-config" => run_check_config(&config),
        "send" => run_send(&config, &flags),
        "mirror-claim" => run_mirror_claim(config, &flags),
        "run" => run_bridge(config, &flags),
        other => Err(format!("unknown subcommand `{other}`\n{}", usage())),
    }
}

fn run_check_config(config: &kiln_adapter_zulip::ZulipAdapterConfig) -> Result<(), String> {
    let _api_key =
        kiln_adapter_zulip::load_secret_file(&config.api_key_file).map_err(|e| e.to_string())?;
    println!(
        "{}",
        serde_json::json!({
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

fn run_send(
    config: &kiln_adapter_zulip::ZulipAdapterConfig,
    flags: &std::collections::BTreeMap<String, String>,
) -> Result<(), String> {
    let stream = required(flags, "--stream")?;
    let topic_raw = required(flags, "--topic")?;
    let content_raw = required(flags, "--content")?;
    let mut client = kiln_adapter_zulip::ZulipHttpClient::from_config(config.clone())
        .map_err(|e| e.to_string())?;
    let topic =
        kiln_adapter_zulip::format_topic(topic_raw, u32::from(config.topics.max_topic_bytes));
    let content = kiln_adapter_zulip::bound_and_scrub_content(
        content_raw,
        u32::from(config.limits.max_message_bytes),
    );
    let channel =
        kiln_provider_api::messaging::ChannelRef::channel(stream).map_err(|e| format!("{e:?}"))?;
    let thread = Some(
        kiln_provider_api::messaging::ThreadKey::new(topic.clone())
            .map_err(|e| format!("{e:?}"))?,
    );
    let outbound = kiln_provider_api::messaging::OutboundMessage::new(channel, thread, content);
    let receipt = client.post(&outbound).map_err(|e| format!("{e:?}"))?;
    println!(
        "{}",
        serde_json::json!({
            "ok": true,
            "id": receipt.id.native_id.as_str(),
            "stream": stream,
            "topic": topic,
        })
    );
    Ok(())
}

fn run_mirror_claim(
    config: kiln_adapter_zulip::ZulipAdapterConfig,
    flags: &std::collections::BTreeMap<String, String>,
) -> Result<(), String> {
    let event_path = std::path::PathBuf::from(required(flags, "--event")?);
    let event_bytes = std::fs::read(&event_path).map_err(|err| {
        format!(
            "cannot read coordination event `{}`: {err}",
            event_path.display()
        )
    })?;
    let event: kiln_adapter_zulip::CoordinationEvent = serde_json::from_slice(&event_bytes)
        .map_err(|err| format!("invalid coordination event JSON: {err}"))?;
    let routed = kiln_adapter_zulip::route_coordination_event(&event, &config);
    let outbound = routed.to_port_message().map_err(|e| format!("{e:?}"))?;
    let mut client =
        kiln_adapter_zulip::ZulipHttpClient::from_config(config).map_err(|e| e.to_string())?;
    let receipt = client.post(&outbound).map_err(|e| format!("{e:?}"))?;
    println!(
        "{}",
        serde_json::json!({
            "ok": true,
            "id": receipt.id.native_id.as_str(),
            "stream": routed.stream,
            "topic": routed.topic,
        })
    );
    Ok(())
}

fn run_bridge(
    config: kiln_adapter_zulip::ZulipAdapterConfig,
    flags: &std::collections::BTreeMap<String, String>,
) -> Result<(), String> {
    if !config.enabled {
        return Err("zulip adapter is disabled in configuration (`enabled: false`)".to_owned());
    }
    let kiln_server = required(flags, "--kiln-server")?;
    let kiln_token_file = flags.get("--kiln-token-file").map(std::path::PathBuf::from);
    let zulip = kiln_adapter_zulip::ZulipHttpClient::from_config(config.clone())
        .map_err(|e| e.to_string())?;
    let kiln = kiln_adapter_zulip::KilnFleetHttpClient::new(
        kiln_server,
        kiln_token_file.as_deref(),
        config.limits.request_timeout_ms,
        config.limits.watch_wait_ms,
        u64::from(config.limits.max_response_bytes),
    )?;
    let shutdown = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    kiln_adapter_zulip::run_dual_loops(config, zulip, kiln, &shutdown);
    Ok(())
}

fn load_config(path: &std::path::Path) -> Result<kiln_adapter_zulip::ZulipAdapterConfig, String> {
    let bytes = std::fs::read(path)
        .map_err(|err| format!("cannot read config `{}`: {err}", path.display()))?;
    kiln_adapter_zulip::ZulipAdapterConfig::from_json_bytes(&bytes).map_err(|err| err.to_string())
}

fn parse_flags(arguments: &[String]) -> Result<std::collections::BTreeMap<String, String>, String> {
    let mut flags = std::collections::BTreeMap::new();
    let mut iter = arguments.iter();
    for _ in 0..arguments.len() {
        let Some(flag) = iter.next() else {
            break;
        };
        if !flag.starts_with("--") {
            return Err(format!(
                "unexpected positional argument `{flag}`\n{}",
                usage()
            ));
        }
        if flags.len() >= MAX_CLI_FLAGS {
            return Err(format!("too many flags (limit: {MAX_CLI_FLAGS})"));
        }
        let value = iter
            .next()
            .ok_or_else(|| format!("{flag} requires a value"))?;
        if flags.insert(flag.clone(), value.clone()).is_some() {
            return Err(format!("{flag} was specified more than once"));
        }
    }
    Ok(flags)
}

fn required<'a>(
    flags: &'a std::collections::BTreeMap<String, String>,
    name: &str,
) -> Result<&'a str, String> {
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
