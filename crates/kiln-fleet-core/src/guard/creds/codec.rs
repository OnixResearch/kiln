const BASE64URL_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn encode_sextet(sextet: u8) -> char {
    let byte = *BASE64URL_ALPHABET
        .get(usize::from(sextet & 0x3F))
        .unwrap_or(&b'A');
    char::from(byte)
}

/// Encode `input` as RFC 4648 URL-safe base64 without `=` padding.
#[must_use]
pub fn base64url_encode(input: &[u8]) -> alloc::string::String {
    let capacity = input.len().div_ceil(3).saturating_mul(4);
    let mut output = alloc::string::String::with_capacity(capacity);
    for chunk in input.chunks(3) {
        match (
            chunk.first().copied(),
            chunk.get(1).copied(),
            chunk.get(2).copied(),
        ) {
            (Some(b0), Some(b1), Some(b2)) => {
                output.push(encode_sextet(b0 >> 2));
                output.push(encode_sextet(((b0 & 0x03) << 4) | (b1 >> 4)));
                output.push(encode_sextet(((b1 & 0x0F) << 2) | (b2 >> 6)));
                output.push(encode_sextet(b2 & 0x3F));
            }
            (Some(b0), Some(b1), None) => {
                output.push(encode_sextet(b0 >> 2));
                output.push(encode_sextet(((b0 & 0x03) << 4) | (b1 >> 4)));
                output.push(encode_sextet((b1 & 0x0F) << 2));
            }
            (Some(b0), None, None) => {
                output.push(encode_sextet(b0 >> 2));
                output.push(encode_sextet((b0 & 0x03) << 4));
            }
            _ => {}
        }
    }
    output
}

pub(super) fn validate_issuer_url(issuer_url: &str) -> crate::types::CoreResult<()> {
    if !crate::support::bounded_token(issuer_url, super::MAX_ISSUER_URL_BYTES) {
        return Err(crate::support::refusal(
            "workload_identity_issuer",
            "issuer_url",
            "issuer_url must be non-empty ASCII without whitespace and within MAX_ISSUER_URL_BYTES",
        ));
    }
    let rest = issuer_url
        .strip_prefix("https://")
        .or_else(|| issuer_url.strip_prefix("http://"))
        .ok_or_else(|| {
            crate::support::refusal(
                "workload_identity_issuer",
                "issuer_url",
                "issuer_url must begin with https:// or http://",
            )
        })?;
    if rest.is_empty() || rest.starts_with('/') {
        return Err(crate::support::refusal(
            "workload_identity_issuer",
            "issuer_url",
            "issuer_url must contain a host authority",
        ));
    }
    if rest.contains('?') || rest.contains('#') {
        return Err(crate::support::refusal(
            "workload_identity_issuer",
            "issuer_url",
            "issuer_url must not contain query or fragment components",
        ));
    }
    Ok(())
}

pub(super) fn validate_kid(kid: &str) -> crate::types::CoreResult<()> {
    if !crate::support::bounded_token(kid, super::MAX_KID_BYTES) {
        return Err(crate::support::refusal(
            "workload_identity_kid",
            "kid",
            "kid must be non-empty ASCII without whitespace and within MAX_KID_BYTES",
        ));
    }
    Ok(())
}

pub(super) fn validate_claim_field(
    value: &str,
    field: &str,
    maximum: usize,
) -> crate::types::CoreResult<()> {
    if !crate::support::bounded_line(value, maximum) {
        return Err(crate::support::refusal(
            "workload_identity_input",
            field,
            "workload identity field is empty, oversized, or contains invalid whitespace/control chars",
        ));
    }
    Ok(())
}

/// Assemble a compact 3-part EdDSA JWS string (`header.payload.signature`) from prepared
/// signing material and a 64-byte Ed25519 signature.
#[must_use]
pub fn assemble_signed_jwt(
    prepared: &super::PreparedWorkloadToken,
    signature_bytes: &[u8; 64],
) -> alloc::string::String {
    let signature_b64 = base64url_encode(signature_bytes);
    alloc::format!("{}.{signature_b64}", prepared.signing_input)
}

/// Build an OpenID Connect Discovery 1.0 document for the configured workload issuer URL.
///
/// # Errors
/// Returns a [`crate::types::Diagnostic`] refusal if `issuer_url` fails validation.
pub fn build_oidc_discovery(
    issuer_url: &str,
) -> crate::types::CoreResult<super::OidcDiscoveryDocument> {
    validate_issuer_url(issuer_url)?;
    let base = issuer_url.trim_end_matches('/');
    Ok(super::OidcDiscoveryDocument {
        issuer: alloc::string::String::from(issuer_url),
        jwks_uri: alloc::format!("{base}/jwks.json"),
        id_token_signing_alg_values_supported: alloc::vec![alloc::string::String::from("EdDSA")],
        subject_types_supported: alloc::vec![alloc::string::String::from("public")],
        response_types_supported: alloc::vec![alloc::string::String::from("id_token")],
        claims_supported: alloc::vec![
            alloc::string::String::from("iss"),
            alloc::string::String::from("sub"),
            alloc::string::String::from("aud"),
            alloc::string::String::from("iat"),
            alloc::string::String::from("nbf"),
            alloc::string::String::from("exp"),
            alloc::string::String::from("jti"),
            alloc::string::String::from("repository"),
            alloc::string::String::from("revision"),
            alloc::string::String::from("branch"),
            alloc::string::String::from("candidate_id"),
            alloc::string::String::from("attempt_id"),
            alloc::string::String::from("fence"),
            alloc::string::String::from("actor"),
            alloc::string::String::from("is_pull_request"),
            alloc::string::String::from("ucan_version"),
            alloc::string::String::from("att"),
        ],
    })
}

/// Build a JSON Web Key Set containing one Ed25519 OKP verifying key.
///
/// # Errors
/// Returns a [`crate::types::Diagnostic`] refusal if `kid` fails validation.
pub fn build_ed25519_jwks(
    kid: &str,
    public_key_bytes: &[u8; 32],
) -> crate::types::CoreResult<super::JwksDocument> {
    validate_kid(kid)?;
    Ok(super::JwksDocument {
        keys: alloc::vec![super::JwkEd25519 {
            kty: alloc::string::String::from("OKP"),
            crv: alloc::string::String::from("Ed25519"),
            key_use: alloc::string::String::from("sig"),
            alg: alloc::string::String::from("EdDSA"),
            kid: alloc::string::String::from(kid),
            x: base64url_encode(public_key_bytes),
        }],
    })
}
