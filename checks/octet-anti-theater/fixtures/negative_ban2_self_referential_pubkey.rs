// Negative fixture for Ban 2: verifying a signature using a public key
// deserialized from the same untrusted struct without PinnedTrustRoot.
pub struct UntrustedEnvelope {
    pub pubkey: [u8; 32],
    pub body: Vec<u8>,
    pub sig: [u8; 64],
}

pub fn verify_sig(_pk: &[u8; 32], _body: &[u8], _sig: &[u8; 64]) -> bool {
    false
}

pub fn bad_self_referential_verify(untrusted: &UntrustedEnvelope) -> bool {
    verify_sig(&untrusted.pubkey, &untrusted.body, &untrusted.sig)
}
