use ed25519_dalek::Signer;

/// Short-lived fleet capability payload carried inside an `rcan 0.4.1` token.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RcanCapability {
    /// Target audience identifier (e.g. `"kiln-deploy"`, `"nix-cache"`).
    pub audience: String,
    /// Hierarchical resource scope prefix (e.g. `"kiln://repo/OnixResearch/kiln"`).
    pub scope: String,
    /// Permitted action verbs (e.g. `["deploy", "read"]`).
    pub actions: Vec<String>,
}

impl RcanCapability {
    /// Validate capability audience, hierarchical scope, and action bounds.
    ///
    /// # Errors
    /// Returns a diagnostic string when any field is empty, oversized, or invalid.
    pub fn validate(&self) -> Result<(), String> {
        if self.audience.is_empty()
            || self.audience.len() > super::MAX_RCAN_AUDIENCE_BYTES
            || !self
                .audience
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
        {
            return Err("rcan_capability_invalid: audience must be a bounded ASCII token".into());
        }
        if self.scope.is_empty()
            || self.scope.len() > super::MAX_RCAN_SCOPE_BYTES
            || self
                .scope
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
            || self.scope.contains('*')
            || self.scope.split('/').any(|seg| seg == "..")
        {
            return Err(
                "rcan_capability_invalid: scope must be a bounded non-wildcard URI/path".into(),
            );
        }
        if self.actions.is_empty() || self.actions.len() > super::MAX_RCAN_ACTIONS {
            return Err(format!(
                "rcan_capability_invalid: actions count must lie within 1..={}",
                super::MAX_RCAN_ACTIONS
            ));
        }
        for action in &self.actions {
            if action.is_empty()
                || action.len() > super::MAX_RCAN_ACTION_BYTES
                || !action
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'/' | b':'))
            {
                return Err(format!(
                    "rcan_capability_invalid: invalid action '{action}'"
                ));
            }
        }
        Ok(())
    }
}

fn scope_is_subset(parent: &str, child: &str) -> bool {
    if parent == child {
        return true;
    }
    let Some(rest) = child.strip_prefix(parent) else {
        return false;
    };
    parent.ends_with('/') || rest.starts_with('/')
}

impl rcan::Capability for RcanCapability {
    fn permits(&self, other: &Self) -> bool {
        if self.validate().is_err() || other.validate().is_err() {
            return false;
        }
        if self.audience != other.audience {
            return false;
        }
        if !scope_is_subset(&self.scope, &other.scope) {
            return false;
        }
        other
            .actions
            .iter()
            .all(|required| self.actions.iter().any(|held| held == required))
    }
}

/// Verified outcome returned by [`super::verify_rcan_delegation`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedRcanDelegation {
    pub root_public_key: [u8; 32],
    pub invoker_public_key: [u8; 32],
    pub capability: RcanCapability,
    pub expires_at_secs: u64,
    pub depth: usize,
}

/// Typed parameters for [`super::mint_rcan_delegation`].
#[derive(Clone, Copy, Debug)]
pub struct RcanDelegationMintRequest<'a> {
    pub issuer_seed: &'a zeroize::Zeroizing<[u8; 32]>,
    pub audience_public_key: &'a [u8; 32],
    pub capability: &'a RcanCapability,
    pub parent_chain: &'a [Vec<u8>],
    pub now_secs: u64,
    pub ttl_secs: u64,
}

struct PostcardBuffer {
    bytes: Vec<u8>,
}

impl PostcardBuffer {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            bytes: Vec::with_capacity(capacity),
        }
    }

    fn push_byte(&mut self, byte: u8) {
        self.bytes.push(byte);
    }

    fn push_varint(&mut self, mut value: u64) {
        for _ in 0..10 {
            let low = value.to_le_bytes()[0] & 0x7f;
            value >>= 7;
            if value == 0 {
                self.bytes.push(low);
                break;
            }
            self.bytes.push(low | 0x80);
        }
    }

    fn push_bytes(&mut self, data: &[u8]) -> Result<(), String> {
        let len = u64::try_from(data.len())
            .map_err(|_| "rcan_encode: byte length overflows u64".to_owned())?;
        self.push_varint(len);
        self.bytes.extend_from_slice(data);
        Ok(())
    }
}

pub(super) fn encode_payload(
    issuer_pub: &[u8; 32],
    audience_pub: &[u8; 32],
    origin_root_pub: Option<&[u8; 32]>,
    capability: &RcanCapability,
    expires_at_secs: u64,
) -> Result<Vec<u8>, String> {
    let mut out = PostcardBuffer::with_capacity(256);
    out.push_bytes(issuer_pub)?;
    out.push_bytes(audience_pub)?;
    match origin_root_pub {
        None => out.push_byte(0),
        Some(root_pub) => {
            out.push_byte(1);
            out.push_bytes(root_pub)?;
        }
    }
    out.push_bytes(capability.audience.as_bytes())?;
    out.push_bytes(capability.scope.as_bytes())?;
    let actions_len = u64::try_from(capability.actions.len())
        .map_err(|_| "rcan_encode: action count overflows u64".to_owned())?;
    out.push_varint(actions_len);
    for action in &capability.actions {
        out.push_bytes(action.as_bytes())?;
    }
    out.push_byte(1);
    out.push_varint(expires_at_secs);
    Ok(out.bytes)
}

pub(super) fn sign_payload(
    seed: &zeroize::Zeroizing<[u8; 32]>,
    payload_bytes: &[u8],
) -> ([u8; 32], [u8; 64]) {
    let signing_key = ed25519_dalek::SigningKey::from_bytes(seed);
    let issuer_pub = signing_key.verifying_key().to_bytes();
    let mut to_sign = Vec::with_capacity(rcan::DST.len().saturating_add(payload_bytes.len()));
    to_sign.extend_from_slice(rcan::DST);
    to_sign.extend_from_slice(payload_bytes);
    let signature = signing_key.sign(&to_sign);
    (issuer_pub, signature.to_bytes())
}
