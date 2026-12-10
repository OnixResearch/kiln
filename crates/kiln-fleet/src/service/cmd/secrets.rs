//! `kiln-fleet secrets` subcommands (`put`, `rotate`, `list`, `audit`,
//! `revoke-machine`, `restore-machine`, `fetch`).

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use kiln_secrets_core::{DEFAULT_LEASE_SECS, MAX_AUDIT_EVENTS, SecretAcl, SecretId};
use zeroize::Zeroize;

pub(super) fn handle(arguments: &[String]) -> Result<i32, super::args::Usage> {
    let request = parse(arguments)?;
    super::transport::execute_parsed(request)
}

pub(super) fn parse(
    arguments: &[String],
) -> Result<super::args::ParsedRequest, super::args::Usage> {
    let Some((sub, rest)) = arguments.split_first() else {
        return Err(super::args::Usage(
            "secrets requires a subcommand (put|rotate|list|audit|revoke-machine|restore-machine|fetch)"
                .into(),
        ));
    };
    match sub.as_str() {
        "put" => parse_put_or_rotate(rest, false),
        "rotate" => parse_put_or_rotate(rest, true),
        "list" => parse_list(rest),
        "audit" => parse_audit(rest),
        "revoke-machine" => parse_revoke_machine(rest),
        "restore-machine" => parse_restore_machine(rest),
        "fetch" => parse_fetch(rest),
        other => Err(super::args::Usage(format!(
            "unknown secrets subcommand {other}"
        ))),
    }
}

fn parse_list(arguments: &[String]) -> Result<super::args::ParsedRequest, super::args::Usage> {
    let parsed = super::args::flags(arguments, &[], &["--server"])?;
    Ok(super::args::ParsedRequest {
        server: parsed.get("--server").cloned(),
        method: "GET",
        path: "/v1/secrets".to_owned(),
        body: None,
    })
}

fn parse_audit(arguments: &[String]) -> Result<super::args::ParsedRequest, super::args::Usage> {
    let parsed = super::args::flags(arguments, &[], &["--limit", "--server"])?;
    let path = if parsed.contains_key("--limit") {
        let limit = super::args::number(&parsed, "--limit")?;
        let max = u64::try_from(MAX_AUDIT_EVENTS).unwrap_or(u64::MAX);
        if limit == 0 || limit > max {
            return Err(super::args::Usage(format!(
                "--limit must be between 1 and {MAX_AUDIT_EVENTS}"
            )));
        }
        format!("/v1/secrets/audit?limit={limit}")
    } else {
        "/v1/secrets/audit".to_owned()
    };
    Ok(super::args::ParsedRequest {
        server: parsed.get("--server").cloned(),
        method: "GET",
        path,
        body: None,
    })
}

fn parse_revoke_machine(
    arguments: &[String],
) -> Result<super::args::ParsedRequest, super::args::Usage> {
    let parsed = super::args::flags(arguments, &["--machine", "--reason"], &["--server"])?;
    let machine = super::args::required(&parsed, "--machine")?;
    let reason = super::args::required(&parsed, "--reason")?;
    Ok(super::args::ParsedRequest {
        server: parsed.get("--server").cloned(),
        method: "POST",
        path: "/v1/secrets/revoke-machine".to_owned(),
        body: Some(serde_json::json!({
            "machine": machine,
            "reason": reason,
        })),
    })
}

fn parse_restore_machine(
    arguments: &[String],
) -> Result<super::args::ParsedRequest, super::args::Usage> {
    let parsed = super::args::flags(arguments, &["--machine"], &["--server"])?;
    let machine = super::args::required(&parsed, "--machine")?;
    Ok(super::args::ParsedRequest {
        server: parsed.get("--server").cloned(),
        method: "POST",
        path: "/v1/secrets/restore-machine".to_owned(),
        body: Some(serde_json::json!({ "machine": machine })),
    })
}

fn parse_fetch(arguments: &[String]) -> Result<super::args::ParsedRequest, super::args::Usage> {
    let parsed = super::args::flags(arguments, &["--id", "--unit"], &["--server"])?;
    let raw_id = super::args::required(&parsed, "--id")?;
    let id = SecretId::parse(&raw_id)
        .map_err(|err| super::args::Usage(format!("invalid --id `{raw_id}`: {err}")))?;
    let unit = super::args::required(&parsed, "--unit")?;
    Ok(super::args::ParsedRequest {
        server: parsed.get("--server").cloned(),
        method: "POST",
        path: "/v1/secrets/fetch".to_owned(),
        body: Some(serde_json::json!({
            "id": id,
            "unit": unit,
        })),
    })
}

fn parse_put_or_rotate(
    arguments: &[String],
    is_rotate: bool,
) -> Result<super::args::ParsedRequest, super::args::Usage> {
    let mut parsed = super::args::Flags::new();
    let mut machines: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut units: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut allow_offline_cache = false;
    let mut has_acl_override = false;

    let mut iterator = arguments.iter();
    while let Some(arg) = iterator.next() {
        match arg.as_str() {
            "--id" | "--value" | "--value-b64" | "--file" | "--max-lease-secs" | "--server" => {
                if arg == "--max-lease-secs" {
                    has_acl_override = true;
                }
                super::args::insert_unique_flag(&mut parsed, arg, &mut iterator)?;
            }
            "--machine" => {
                let value = iterator
                    .next()
                    .ok_or_else(|| super::args::Usage("--machine needs a value".into()))?;
                machines.insert(value.clone());
                has_acl_override = true;
            }
            "--unit" => {
                let value = iterator
                    .next()
                    .ok_or_else(|| super::args::Usage("--unit needs a value".into()))?;
                units.insert(value.clone());
                has_acl_override = true;
            }
            "--allow-offline-cache" => {
                allow_offline_cache = true;
                has_acl_override = true;
            }
            other => {
                return Err(super::args::Usage(format!("unknown argument {other}")));
            }
        }
    }

    let raw_id = super::args::required(&parsed, "--id")?;
    let id = SecretId::parse(&raw_id)
        .map_err(|err| super::args::Usage(format!("invalid --id `{raw_id}`: {err}")))?;

    let plaintext_b64 = extract_plaintext_b64(&parsed)?;

    let mut body = serde_json::json!({
        "id": id,
        "plaintext_b64": plaintext_b64,
    });

    if !is_rotate || has_acl_override {
        let max_lease_secs = if parsed.contains_key("--max-lease-secs") {
            super::args::number(&parsed, "--max-lease-secs")?
        } else {
            DEFAULT_LEASE_SECS
        };
        let acl = SecretAcl {
            allowed_machines: machines,
            allowed_units: units,
            max_lease_secs,
            allow_offline_cache,
        };
        acl.validate(&id.scope)
            .map_err(|err| super::args::Usage(format!("invalid ACL: {err}")))?;
        if let Some(obj) = body.as_object_mut() {
            obj.insert("acl".to_owned(), serde_json::json!(acl));
        }
    }

    Ok(super::args::ParsedRequest {
        server: parsed.get("--server").cloned(),
        method: "POST",
        path: "/v1/secrets/put".to_owned(),
        body: Some(body),
    })
}

fn extract_plaintext_b64(flags: &super::args::Flags) -> Result<String, super::args::Usage> {
    let has_value = flags.contains_key("--value");
    let has_b64 = flags.contains_key("--value-b64");
    let has_file = flags.contains_key("--file");
    let count = usize::from(has_value) + usize::from(has_b64) + usize::from(has_file);
    if count != 1 {
        return Err(super::args::Usage(
            "provide exactly one of --value, --value-b64, or --file".into(),
        ));
    }
    if let Some(raw) = flags.get("--value") {
        return Ok(BASE64_STANDARD.encode(raw.as_bytes()));
    }
    if let Some(b64) = flags.get("--value-b64") {
        let mut decoded = BASE64_STANDARD
            .decode(b64.as_bytes())
            .map_err(|err| super::args::Usage(format!("invalid --value-b64: {err}")))?;
        decoded.zeroize();
        return Ok(b64.clone());
    }
    let path = super::args::required(flags, "--file")?;
    let max_bytes = u64::try_from(kiln_secrets_core::MAX_PLAINTEXT_BYTES).unwrap_or(u64::MAX);
    let mut raw = crate::config::read_bounded(std::path::Path::new(&path), max_bytes)
        .map_err(|err| super::args::Usage(format!("cannot read --file `{path}`: {err}")))?;
    let encoded = BASE64_STANDARD.encode(&raw);
    raw.zeroize();
    Ok(encoded)
}
