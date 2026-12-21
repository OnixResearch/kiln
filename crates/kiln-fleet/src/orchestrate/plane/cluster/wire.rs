//! Shared cluster authentication key bridging `molten-raft-runtime`'s
//! mutual-authenticated Iroh QUIC transport and `kiln-fleet`'s signed
//! follower-to-leader HTTP forwarding.

use super::RaftClusterError;

/// Minimum length of the shared cluster secret a [`ClusterKey`] derives from.
pub const MIN_CLUSTER_SECRET_BYTES: usize = molten_raft_runtime::MIN_SECRET_BYTES;
const CLUSTER_KEY_CONTEXT: &str =
    "kiln-fleet 2026-12-07 unified-plane raft-cluster tcp frame authentication v1";
const HTTP_FORWARD_KEY_CONTEXT: &str = "kiln.fleet.cluster.http_forward.v1";

/// Cluster-wide shared authentication key derived from the operator secret file.
///
/// Derives cryptographically separated subkeys for:
/// 1. Aspen `molten-raft-runtime` Iroh QUIC mutual authentication + frame MACs.
/// 2. `kiln-fleet` follower-to-leader HTTP request forwarding (`http_forward_hasher`).
///
/// Zeroized on drop and redacted from `Debug`.
#[derive(Clone)]
pub struct ClusterKey {
    forward_root: [u8; blake3::KEY_LEN],
    molten_key: molten_raft_runtime::ClusterKey,
}

impl PartialEq for ClusterKey {
    fn eq(&self, other: &Self) -> bool {
        blake3::Hash::from_bytes(self.forward_root) == blake3::Hash::from_bytes(other.forward_root)
    }
}

impl Eq for ClusterKey {}

impl Drop for ClusterKey {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.forward_root);
    }
}

impl ClusterKey {
    /// Derive the cluster key pair from the cluster's shared secret.
    pub fn derive(secret: &[u8]) -> Result<Self, RaftClusterError> {
        if secret.len() < MIN_CLUSTER_SECRET_BYTES {
            return Err(RaftClusterError::InvalidConfig(format!(
                "cluster secret must be at least {MIN_CLUSTER_SECRET_BYTES} bytes, got {}",
                secret.len()
            )));
        }
        let molten_key = molten_raft_runtime::ClusterKey::from_secret(secret)
            .map_err(|err| RaftClusterError::InvalidConfig(err.to_string()))?;
        Ok(Self {
            forward_root: blake3::derive_key(CLUSTER_KEY_CONTEXT, secret),
            molten_key,
        })
    }

    /// Borrow the derived Aspen `molten-raft-runtime` cluster key for Iroh QUIC peering.
    #[must_use]
    pub(super) const fn molten_key(&self) -> &molten_raft_runtime::ClusterKey {
        &self.molten_key
    }

    /// Derive a cryptographically distinct BLAKE3 keyed-MAC subkey for
    /// follower-to-leader HTTP forwarding (never reuses the raw Raft frame key).
    pub(super) fn http_forward_hasher(&self) -> blake3::Hasher {
        let derived = zeroize::Zeroizing::new(blake3::derive_key(
            HTTP_FORWARD_KEY_CONTEXT,
            &self.forward_root,
        ));
        blake3::Hasher::new_keyed(&derived)
    }
}

impl std::fmt::Debug for ClusterKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ClusterKey(<redacted>)")
    }
}
