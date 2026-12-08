use std::os::unix::fs::PermissionsExt as _;

pub const COORDINATOR: &str = "britton-desktop";
pub const PEER: &str = "aspen3";
pub const PEER_NODE: &str = "aspen3-1.bison-tailor.ts.net.";
pub const REPOSITORY: &str = "onix/kiln";
pub const ACTOR: &str = "operator";

pub const REMOTE_IP: std::net::IpAddr =
    std::net::IpAddr::V4(std::net::Ipv4Addr::new(203, 0, 113, 10));
pub const LOOPBACK_IP: std::net::IpAddr = std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
pub const FIXED_NOW_MS: u64 = 1_750_000_000_000;

static FAKE_TAILSCALE: std::sync::LazyLock<Result<std::path::PathBuf, String>> =
    std::sync::LazyLock::new(|| {
        executable(
            "tailscale-nixbot",
            "#!/bin/sh\nprintf '{\"Node\":{\"Name\":\"aspen3-1.bison-tailor.ts.net.\"}}\\n'\n",
        )
    });

pub fn fixed_clock() -> u64 {
    FIXED_NOW_MS
}

fn executable(name: &str, script: &str) -> Result<std::path::PathBuf, String> {
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("kiln-fleet-{name}-{}", std::process::id()));
    if !path.exists() {
        let staging = path.with_extension(format!("{:?}.tmp", std::thread::current().id()));
        std::fs::write(&staging, script).map_err(|error| error.to_string())?;
        let mut permissions = std::fs::metadata(&staging)
            .map_err(|error| error.to_string())?
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&staging, permissions).map_err(|error| error.to_string())?;
        std::fs::rename(&staging, &path).map_err(|error| error.to_string())?;
    }
    Ok(path)
}

pub fn config(root: &std::path::Path, tailscale: &std::path::Path) -> serde_json::Value {
    serde_json::json!({
        "schema": "kiln.fleet.v1",
        "machine": COORDINATOR,
        "listen": ["127.0.0.1:8095"],
        "peers": { PEER_NODE: PEER, "aspen1-1.bison-tailor.ts.net.": "aspen1" },
        "operators": [COORDINATOR],
        "tailscale": tailscale,
        "implementer": {
            "database": root.join("implementer.sqlite"),
            "enrollment": root.join("enrollment.json"),
        },
        "inventory": root.join("inventory.json"),
        "swarm": null,
        "capture": null,
        "policy": {},
        "dispatch": { "enabled": false, "kinds": [] },
        "authority_operator": COORDINATOR,
    })
}

pub fn write_enrollment(root: &std::path::Path) -> Result<(), String> {
    let enrollment = kiln_impl_core::Enrollment {
        repositories: std::collections::BTreeSet::from([REPOSITORY.to_owned()]),
        actors: std::collections::BTreeSet::from([ACTOR.to_owned()]),
    };
    let bytes = serde_json::to_vec(&enrollment).map_err(|error| error.to_string())?;
    std::fs::write(root.join("enrollment.json"), bytes).map_err(|error| error.to_string())
}

pub fn build_service_in(root: &std::path::Path) -> Result<kiln_fleet::api::Service, String> {
    let tailscale = FAKE_TAILSCALE.as_ref().map_err(Clone::clone)?;
    let document = config(root, tailscale);
    let bytes = serde_json::to_vec(&document).map_err(|error| error.to_string())?;
    let fleet_config = kiln_fleet::config::FleetConfig::from_json(&bytes)?;
    let mut service = kiln_fleet::api::Service::new(fleet_config)?;
    service.clock = fixed_clock;
    Ok(service)
}

pub fn test_service() -> Result<(tempfile::TempDir, kiln_fleet::api::Service), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    write_enrollment(dir.path())?;
    let service = build_service_in(dir.path())?;
    Ok((dir, service))
}

pub fn req(
    method: &str,
    path: &str,
    body: Option<serde_json::Value>,
    authorization: Option<&str>,
) -> Result<kiln_fleet::http::Request, String> {
    let bytes = match body {
        Some(value) => serde_json::to_vec(&value).map_err(|error| error.to_string())?,
        None => Vec::new(),
    };
    Ok(kiln_fleet::http::Request {
        method: method.to_owned(),
        path: path.to_owned(),
        query: None,
        body: bytes,
        headers: Vec::new(),
        authorization: authorization.map(str::to_owned),
        if_none_match: None,
    })
}

fn decode_sextet(byte: u8) -> Result<u8, String> {
    match byte {
        b'A'..=b'Z' => Ok(byte - b'A'),
        b'a'..=b'z' => Ok(byte - b'a' + 26),
        b'0'..=b'9' => Ok(byte - b'0' + 52),
        b'-' => Ok(62),
        b'_' => Ok(63),
        _ => Err(format!("invalid base64url byte: {byte}")),
    }
}

fn base64url_decode_nopad(input: &str) -> Result<Vec<u8>, String> {
    let bytes = input.as_bytes();
    if bytes.len() % 4 == 1 {
        return Err("invalid base64url length".to_owned());
    }
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3 + 3);
    for chunk in bytes.chunks(4) {
        match (
            chunk.first().copied(),
            chunk.get(1).copied(),
            chunk.get(2).copied(),
            chunk.get(3).copied(),
        ) {
            (Some(c0), Some(c1), Some(c2), Some(c3)) => {
                let (s0, s1, s2, s3) = (
                    decode_sextet(c0)?,
                    decode_sextet(c1)?,
                    decode_sextet(c2)?,
                    decode_sextet(c3)?,
                );
                out.push((s0 << 2) | (s1 >> 4));
                out.push(((s1 & 0x0f) << 4) | (s2 >> 2));
                out.push(((s2 & 0x03) << 6) | s3);
            }
            (Some(c0), Some(c1), Some(c2), None) => {
                let (s0, s1, s2) = (decode_sextet(c0)?, decode_sextet(c1)?, decode_sextet(c2)?);
                out.push((s0 << 2) | (s1 >> 4));
                out.push(((s1 & 0x0f) << 4) | (s2 >> 2));
            }
            (Some(c0), Some(c1), None, None) => {
                let (s0, s1) = (decode_sextet(c0)?, decode_sextet(c1)?);
                out.push((s0 << 2) | (s1 >> 4));
            }
            _ => return Err("invalid base64url chunk".to_owned()),
        }
    }
    Ok(out)
}

pub fn verify_jwt_against_jwks(
    jwt: &str,
    jwks_body: &serde_json::Value,
) -> Result<(serde_json::Value, serde_json::Value), String> {
    let mut parts = jwt.split('.');
    let header_b64 = parts.next().ok_or_else(|| "missing header".to_owned())?;
    let payload_b64 = parts.next().ok_or_else(|| "missing payload".to_owned())?;
    let sig_b64 = parts.next().ok_or_else(|| "missing signature".to_owned())?;
    if parts.next().is_some() {
        return Err("unexpected 4th JWT segment".to_owned());
    }

    let header: serde_json::Value = serde_json::from_slice(&base64url_decode_nopad(header_b64)?)
        .map_err(|error| format!("invalid header JSON: {error}"))?;
    let kid = header
        .get("kid")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "header missing kid".to_owned())?;

    let keys = jwks_body
        .get("keys")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "jwks missing keys array".to_owned())?;
    let jwk = keys
        .iter()
        .find(|entry| entry.get("kid").and_then(serde_json::Value::as_str) == Some(kid))
        .ok_or_else(|| format!("kid {kid} not present in JWKS"))?;
    let x = jwk
        .get("x")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "jwk missing x".to_owned())?;

    let pub_bytes: [u8; 32] = base64url_decode_nopad(x)?
        .try_into()
        .map_err(|_| "public key must be 32 bytes".to_owned())?;
    let verifying_key = ed25519_dalek::VerifyingKey::from_bytes(&pub_bytes)
        .map_err(|error| format!("invalid verifying key: {error}"))?;

    let sig_bytes: [u8; 64] = base64url_decode_nopad(sig_b64)?
        .try_into()
        .map_err(|_| "signature must be 64 bytes".to_owned())?;
    let signature = ed25519_dalek::Signature::from_bytes(&sig_bytes);

    let signing_input = format!("{header_b64}.{payload_b64}");
    verifying_key
        .verify_strict(signing_input.as_bytes(), &signature)
        .map_err(|error| format!("Ed25519 verify_strict failed: {error}"))?;

    let claims: serde_json::Value = serde_json::from_slice(&base64url_decode_nopad(payload_b64)?)
        .map_err(|error| format!("invalid payload JSON: {error}"))?;
    Ok((header, claims))
}
