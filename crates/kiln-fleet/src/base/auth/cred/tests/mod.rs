mod attenuate;
mod bounds;
mod rotation;
mod signing;

pub(super) fn decode_sextet(byte: u8) -> Result<u8, String> {
    match byte {
        b'A'..=b'Z' => Ok(byte.saturating_sub(b'A')),
        b'a'..=b'z' => Ok(byte.saturating_sub(b'a').saturating_add(26)),
        b'0'..=b'9' => Ok(byte.saturating_sub(b'0').saturating_add(52)),
        b'-' => Ok(62),
        b'_' => Ok(63),
        _ => Err(format!("invalid base64url byte: {byte}")),
    }
}

pub(super) fn base64url_decode_nopad(input: &str) -> Result<Vec<u8>, String> {
    let bytes = input.as_bytes();
    if bytes.len() % 4 == 1 {
        return Err("invalid base64url length".to_owned());
    }
    let mut out = Vec::with_capacity((bytes.len() / 4).saturating_mul(3).saturating_add(3));
    for chunk in bytes.chunks(4) {
        match (
            chunk.first().copied(),
            chunk.get(1).copied(),
            chunk.get(2).copied(),
            chunk.get(3).copied(),
        ) {
            (Some(c0), Some(c1), Some(c2), Some(c3)) => {
                let s0 = decode_sextet(c0)?;
                let s1 = decode_sextet(c1)?;
                let s2 = decode_sextet(c2)?;
                let s3 = decode_sextet(c3)?;
                out.push((s0 << 2) | (s1 >> 4));
                out.push(((s1 & 0x0f) << 4) | (s2 >> 2));
                out.push(((s2 & 0x03) << 6) | s3);
            }
            (Some(c0), Some(c1), Some(c2), None) => {
                let s0 = decode_sextet(c0)?;
                let s1 = decode_sextet(c1)?;
                let s2 = decode_sextet(c2)?;
                out.push((s0 << 2) | (s1 >> 4));
                out.push(((s1 & 0x0f) << 4) | (s2 >> 2));
            }
            (Some(c0), Some(c1), None, None) => {
                let s0 = decode_sextet(c0)?;
                let s1 = decode_sextet(c1)?;
                out.push((s0 << 2) | (s1 >> 4));
            }
            _ => return Err("invalid base64url chunk".to_owned()),
        }
    }
    Ok(out)
}

pub(super) fn verify_jwt_with_jwks(
    jwt: &str,
    jwks: &kiln_fleet_core::workload_identity::JwksDocument,
) -> Result<serde_json::Value, String> {
    let mut parts = jwt.split('.');
    let header_b64 = parts.next().ok_or_else(|| "missing header".to_owned())?;
    let payload_b64 = parts.next().ok_or_else(|| "missing payload".to_owned())?;
    let sig_b64 = parts.next().ok_or_else(|| "missing signature".to_owned())?;
    if parts.next().is_some() {
        return Err("unexpected extra JWT segment".to_owned());
    }
    let header_bytes = base64url_decode_nopad(header_b64)?;
    let header: serde_json::Value = serde_json::from_slice(&header_bytes)
        .map_err(|error| format!("invalid header JSON: {error}"))?;
    let kid = header
        .get("kid")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "missing header kid".to_owned())?;
    let jwk = jwks
        .keys
        .iter()
        .find(|entry| entry.kid == kid)
        .ok_or_else(|| format!("unknown kid {kid}"))?;
    let pub_bytes: [u8; 32] = base64url_decode_nopad(&jwk.x)?
        .try_into()
        .map_err(|_| "JWK x must decode to 32 bytes".to_owned())?;
    let verifying_key = ed25519_dalek::VerifyingKey::from_bytes(&pub_bytes)
        .map_err(|error| format!("invalid verifying key: {error}"))?;
    let sig_bytes: [u8; 64] = base64url_decode_nopad(sig_b64)?
        .try_into()
        .map_err(|_| "signature must decode to 64 bytes".to_owned())?;
    let signature = ed25519_dalek::Signature::from_bytes(&sig_bytes);
    let signing_input = format!("{header_b64}.{payload_b64}");
    verifying_key
        .verify_strict(signing_input.as_bytes(), &signature)
        .map_err(|error| format!("verify_strict failed: {error}"))?;
    let payload_bytes = base64url_decode_nopad(payload_b64)?;
    serde_json::from_slice(&payload_bytes).map_err(|error| format!("invalid payload JSON: {error}"))
}

pub(super) fn jwt_header_kid(jwt: &str) -> Result<String, String> {
    let header_b64 = jwt
        .split('.')
        .next()
        .ok_or_else(|| "missing header".to_owned())?;
    let header_bytes = base64url_decode_nopad(header_b64)?;
    let header: serde_json::Value = serde_json::from_slice(&header_bytes)
        .map_err(|error| format!("invalid header JSON: {error}"))?;
    header
        .get("kid")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| "missing header kid".to_owned())
}

pub(super) fn sample_request(
    format: kiln_fleet_core::workload_identity::WorkloadTokenFormat,
) -> kiln_fleet_core::workload_identity::WorkloadTokenRequest {
    kiln_fleet_core::workload_identity::WorkloadTokenRequest {
        audience: "kiln-deploy".to_owned(),
        format,
        repository: "OnixResearch/kiln".to_owned(),
        revision: "deadbeef12345678".to_owned(),
        branch: "main".to_owned(),
        candidate_id: "cand-001".to_owned(),
        attempt_id: Some("attempt-001".to_owned()),
        fence: Some(42),
        is_pull_request: false,
        actor: "aspen1".to_owned(),
        requested_ttl_secs: Some(120),
        requested_capabilities: match format {
            kiln_fleet_core::workload_identity::WorkloadTokenFormat::OidcJwt => Vec::new(),
            kiln_fleet_core::workload_identity::WorkloadTokenFormat::Ucan => {
                vec![kiln_fleet_core::workload_identity::UcanCapability {
                    with: "kiln://repo/OnixResearch/kiln".to_owned(),
                    can: "deploy/push".to_owned(),
                }]
            }
        },
    }
}
