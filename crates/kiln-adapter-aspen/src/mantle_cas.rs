//! Pure FCIS adapter logic for Aspen-backed replicated Mantle CAS storage.
//!
//! All placement, validation, and Merkle/set-difference delta-sync planning
//! happens here without any network, clock, or filesystem I/O. Imperative
//! shells execute the returned plans over Tailscale/Aspen transports.

use std::collections::BTreeSet;
use std::fmt;
use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};

/// Canonical store prefix required for all Mantle CAS objects.
pub const MANTLE_STORE_PREFIX: &str = "/mantle/store";

/// Expected lowercase hexadecimal length of a BLAKE3-256 digest.
pub const BLAKE3_HEX_LEN: usize = 64;

/// Upper bound on total distinct objects permitted in a single delta-sync plan.
pub const MAX_SYNC_OBJECTS: usize = 4096;

/// Domain separation tag for deterministic `AspenCasSyncPlan` digests.
const CAS_SYNC_PLAN_DOMAIN: &[u8] = b"kiln.aspen.mantle_cas.sync_plan.v1";

/// Typed fail-closed errors for Aspen Mantle CAS placement and sync planning.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AspenCasError {
    /// A BLAKE3 digest was not exactly 64 lowercase hexadecimal characters.
    InvalidDigest { digest: String },
    /// A CAS object referenced a store prefix other than `/mantle/store`.
    InvalidStorePrefix { prefix: String },
    /// A replica node was configured with a non-Tailscale, non-loopback IP.
    NonTailscaleReplica { host: String, ip: String },
    /// Fewer healthy, non-draining nodes with sufficient capacity were available
    /// than required by `min_replicas`.
    InsufficientReplicas { required: usize, available: usize },
    /// The object size exceeded the placement policy's `max_object_bytes`.
    ObjectTooLarge {
        size_bytes: u64,
        max_object_bytes: u64,
    },
    /// The replica node pool was empty.
    EmptyReplicaPool,
    /// A delta-sync request exceeded `MAX_SYNC_OBJECTS`.
    SyncBatchLimitExceeded { count: usize, max_objects: usize },
}

impl fmt::Display for AspenCasError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDigest { digest } => {
                write!(
                    f,
                    "invalid BLAKE3 digest (expected 64 lowercase hex chars): {digest}"
                )
            }
            Self::InvalidStorePrefix { prefix } => {
                write!(
                    f,
                    "invalid Mantle CAS store prefix '{prefix}' (expected '{MANTLE_STORE_PREFIX}')"
                )
            }
            Self::NonTailscaleReplica { host, ip } => {
                write!(
                    f,
                    "replica '{host}' has non-Tailscale IP '{ip}' (expected 100.64.0.0/10 or 127.0.0.1)"
                )
            }
            Self::InsufficientReplicas {
                required,
                available,
            } => {
                write!(
                    f,
                    "insufficient eligible CAS replicas: required {required}, available {available}"
                )
            }
            Self::ObjectTooLarge {
                size_bytes,
                max_object_bytes,
            } => {
                write!(
                    f,
                    "CAS object size {size_bytes} bytes exceeds policy maximum {max_object_bytes} bytes"
                )
            }
            Self::EmptyReplicaPool => write!(f, "CAS replica pool is empty"),
            Self::SyncBatchLimitExceeded { count, max_objects } => {
                write!(
                    f,
                    "CAS delta-sync object count {count} exceeds limit {max_objects}"
                )
            }
        }
    }
}

impl std::error::Error for AspenCasError {}

/// Reference to a content-addressed Mantle CAS object replicated via Aspen.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AspenCasObjectRef {
    pub digest_blake3: String,
    pub size_bytes: u64,
    pub chunk_count: u32,
    pub store_prefix: String,
}

impl AspenCasObjectRef {
    /// Constructs and validates a new `AspenCasObjectRef`.
    pub fn new(
        digest_blake3: impl Into<String>,
        size_bytes: u64,
        chunk_count: u32,
        store_prefix: impl Into<String>,
    ) -> Result<Self, AspenCasError> {
        let obj = Self {
            digest_blake3: digest_blake3.into(),
            size_bytes,
            chunk_count,
            store_prefix: store_prefix.into(),
        };
        obj.validate()?;
        Ok(obj)
    }

    /// Validates the BLAKE3 digest format and `/mantle/store` prefix invariant.
    pub fn validate(&self) -> Result<(), AspenCasError> {
        validate_blake3_hex(&self.digest_blake3)?;
        if self.store_prefix != MANTLE_STORE_PREFIX {
            return Err(AspenCasError::InvalidStorePrefix {
                prefix: self.store_prefix.clone(),
            });
        }
        Ok(())
    }
}

/// A candidate Aspen replica host in the Tailscale mesh.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AspenCasReplicaNode {
    pub host: String,
    pub tailscale_ip: String,
    pub healthy: bool,
    pub draining: bool,
    pub available_bytes: u64,
}

impl AspenCasReplicaNode {
    /// Constructs and validates a new `AspenCasReplicaNode`.
    pub fn new(
        host: impl Into<String>,
        tailscale_ip: impl Into<String>,
        healthy: bool,
        draining: bool,
        available_bytes: u64,
    ) -> Result<Self, AspenCasError> {
        let node = Self {
            host: host.into(),
            tailscale_ip: tailscale_ip.into(),
            healthy,
            draining,
            available_bytes,
        };
        node.validate()?;
        Ok(node)
    }

    /// Validates that the node's IP is in Tailscale CGNAT (`100.64.0.0/10`) or `127.0.0.1`.
    pub fn validate(&self) -> Result<(), AspenCasError> {
        validate_tailscale_ip(&self.host, &self.tailscale_ip)?;
        Ok(())
    }
}

/// Placement policy governing CAS object replication across Aspen nodes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AspenCasPlacementPolicy {
    pub min_replicas: usize,
    pub max_object_bytes: u64,
}

/// Deterministic set-difference sync plan between local and remote CAS stores.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AspenCasSyncPlan {
    pub push_to_remote: Vec<String>,
    pub pull_from_remote: Vec<String>,
    pub already_synced_count: usize,
    pub sync_plan_digest: String,
}

/// Validates that `digest` is exactly 64 lowercase ASCII hex characters.
pub fn validate_blake3_hex(digest: &str) -> Result<(), AspenCasError> {
    let is_valid = digest.len() == BLAKE3_HEX_LEN
        && digest
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    if !is_valid {
        return Err(AspenCasError::InvalidDigest {
            digest: digest.to_string(),
        });
    }
    Ok(())
}

/// Validates that `ip` is an IPv4 address in `100.64.0.0/10` (Tailscale CGNAT) or `127.0.0.1`.
pub fn validate_tailscale_ip(host: &str, ip: &str) -> Result<Ipv4Addr, AspenCasError> {
    let Ok(addr) = ip.parse::<Ipv4Addr>() else {
        return Err(AspenCasError::NonTailscaleReplica {
            host: host.to_string(),
            ip: ip.to_string(),
        });
    };
    let octets = addr.octets();
    let is_tailscale_cgnat = octets[0] == 100 && (64..=127).contains(&octets[1]);
    let is_loopback = addr == Ipv4Addr::LOCALHOST;
    if is_tailscale_cgnat || is_loopback {
        Ok(addr)
    } else {
        Err(AspenCasError::NonTailscaleReplica {
            host: host.to_string(),
            ip: ip.to_string(),
        })
    }
}

/// Plans deterministic replica host placement for a Mantle CAS object.
///
/// Fails closed if the object reference is invalid, exceeds `max_object_bytes`,
/// the replica pool is empty, any node in the pool has a non-Tailscale IP, or
/// fewer than `min_replicas` healthy, non-draining nodes have enough free space.
///
/// Eligible nodes are ordered deterministically by descending `available_bytes`,
/// breaking ties by ascending `host` and then `tailscale_ip`.
pub fn plan_cas_replication(
    obj: &AspenCasObjectRef,
    nodes: &[AspenCasReplicaNode],
    policy: &AspenCasPlacementPolicy,
) -> Result<Vec<String>, AspenCasError> {
    obj.validate()?;

    if obj.size_bytes > policy.max_object_bytes {
        return Err(AspenCasError::ObjectTooLarge {
            size_bytes: obj.size_bytes,
            max_object_bytes: policy.max_object_bytes,
        });
    }

    if nodes.is_empty() {
        return Err(AspenCasError::EmptyReplicaPool);
    }

    for node in nodes {
        node.validate()?;
    }

    let mut eligible: Vec<&AspenCasReplicaNode> = nodes
        .iter()
        .filter(|node| node.healthy && !node.draining && node.available_bytes >= obj.size_bytes)
        .collect();

    eligible.sort_by(|left, right| {
        right
            .available_bytes
            .cmp(&left.available_bytes)
            .then_with(|| left.host.cmp(&right.host))
            .then_with(|| left.tailscale_ip.cmp(&right.tailscale_ip))
    });

    let mut seen_hosts = BTreeSet::new();
    let mut selected_hosts = Vec::with_capacity(eligible.len());
    for node in eligible {
        if seen_hosts.insert(node.host.as_str()) {
            selected_hosts.push(node.host.clone());
        }
    }

    if selected_hosts.len() < policy.min_replicas {
        return Err(AspenCasError::InsufficientReplicas {
            required: policy.min_replicas,
            available: selected_hosts.len(),
        });
    }

    selected_hosts.truncate(policy.min_replicas);
    Ok(selected_hosts)
}

/// Computes a pure, order-independent delta-sync plan between local and remote
/// sets of BLAKE3 CAS object digests, bounded by `MAX_SYNC_OBJECTS`.
pub fn compute_cas_delta_sync<S: AsRef<str>, T: AsRef<str>>(
    local_digests: &[S],
    remote_digests: &[T],
) -> Result<AspenCasSyncPlan, AspenCasError> {
    if local_digests.len() > MAX_SYNC_OBJECTS {
        return Err(AspenCasError::SyncBatchLimitExceeded {
            count: local_digests.len(),
            max_objects: MAX_SYNC_OBJECTS,
        });
    }
    if remote_digests.len() > MAX_SYNC_OBJECTS {
        return Err(AspenCasError::SyncBatchLimitExceeded {
            count: remote_digests.len(),
            max_objects: MAX_SYNC_OBJECTS,
        });
    }

    let mut local_set = BTreeSet::new();
    for digest in local_digests {
        let value = digest.as_ref();
        validate_blake3_hex(value)?;
        local_set.insert(value.to_string());
    }

    let mut remote_set = BTreeSet::new();
    for digest in remote_digests {
        let value = digest.as_ref();
        validate_blake3_hex(value)?;
        remote_set.insert(value.to_string());
    }

    let push_to_remote: Vec<String> = local_set.difference(&remote_set).cloned().collect();
    let pull_from_remote: Vec<String> = remote_set.difference(&local_set).cloned().collect();
    let already_synced_count = local_set.intersection(&remote_set).count();

    let total_unique = push_to_remote
        .len()
        .saturating_add(pull_from_remote.len())
        .saturating_add(already_synced_count);
    if total_unique > MAX_SYNC_OBJECTS {
        return Err(AspenCasError::SyncBatchLimitExceeded {
            count: total_unique,
            max_objects: MAX_SYNC_OBJECTS,
        });
    }

    let sync_plan_digest =
        compute_sync_plan_digest(&push_to_remote, &pull_from_remote, already_synced_count);

    Ok(AspenCasSyncPlan {
        push_to_remote,
        pull_from_remote,
        already_synced_count,
        sync_plan_digest,
    })
}

fn compute_sync_plan_digest(
    push_to_remote: &[String],
    pull_from_remote: &[String],
    already_synced_count: usize,
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(CAS_SYNC_PLAN_DOMAIN);

    hasher.update(b"\0push\0");
    hasher.update(&(push_to_remote.len() as u64).to_le_bytes());
    for digest in push_to_remote {
        hasher.update(digest.as_bytes());
        hasher.update(b"\n");
    }

    hasher.update(b"\0pull\0");
    hasher.update(&(pull_from_remote.len() as u64).to_le_bytes());
    for digest in pull_from_remote {
        hasher.update(digest.as_bytes());
        hasher.update(b"\n");
    }

    hasher.update(b"\0synced\0");
    hasher.update(&(already_synced_count as u64).to_le_bytes());

    hasher.finalize().to_hex().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_digest(seed: &str) -> String {
        blake3::hash(seed.as_bytes()).to_hex().to_string()
    }

    fn sample_object(size_bytes: u64) -> AspenCasObjectRef {
        AspenCasObjectRef {
            digest_blake3: sample_digest("mantle-cas-object-v1"),
            size_bytes,
            chunk_count: 8,
            store_prefix: MANTLE_STORE_PREFIX.to_string(),
        }
    }

    fn fleet_nodes() -> Vec<AspenCasReplicaNode> {
        vec![
            AspenCasReplicaNode {
                host: "britton-desktop".to_string(),
                tailscale_ip: "100.64.0.10".to_string(),
                healthy: true,
                draining: false,
                available_bytes: 2_000_000_000,
            },
            AspenCasReplicaNode {
                host: "aspen3".to_string(),
                tailscale_ip: "100.100.42.3".to_string(),
                healthy: true,
                draining: false,
                available_bytes: 4_000_000_000,
            },
            AspenCasReplicaNode {
                host: "aspen1".to_string(),
                tailscale_ip: "100.127.255.1".to_string(),
                healthy: true,
                draining: false,
                available_bytes: 2_000_000_000,
            },
        ]
    }

    #[test]
    fn multi_node_replication_is_deterministic_and_order_independent() -> Result<(), AspenCasError>
    {
        let obj = sample_object(1_048_576);
        let policy = AspenCasPlacementPolicy {
            min_replicas: 3,
            max_object_bytes: 100_000_000,
        };

        let nodes_a = fleet_nodes();
        let mut nodes_b = fleet_nodes();
        nodes_b.reverse();

        let plan_a = plan_cas_replication(&obj, &nodes_a, &policy)?;
        let plan_b = plan_cas_replication(&obj, &nodes_b, &policy)?;

        // aspen3 has highest free space (4GB), then aspen1 and britton-desktop tie at 2GB
        // and tie-break lexicographically by host name.
        assert_eq!(plan_a, vec!["aspen3", "aspen1", "britton-desktop"]);
        assert_eq!(plan_a, plan_b);
        Ok(())
    }

    #[test]
    fn replication_selects_min_replicas_subset_deterministically() -> Result<(), AspenCasError> {
        let obj = sample_object(4096);
        let policy = AspenCasPlacementPolicy {
            min_replicas: 2,
            max_object_bytes: 100_000_000,
        };

        let plan = plan_cas_replication(&obj, &fleet_nodes(), &policy)?;
        assert_eq!(plan, vec!["aspen3", "aspen1"]);
        Ok(())
    }

    #[test]
    fn excludes_draining_offline_and_low_space_nodes() -> Result<(), AspenCasError> {
        let obj = sample_object(500_000);
        let policy = AspenCasPlacementPolicy {
            min_replicas: 1,
            max_object_bytes: 10_000_000,
        };

        let nodes = vec![
            AspenCasReplicaNode {
                host: "aspen1".to_string(),
                tailscale_ip: "100.64.1.1".to_string(),
                healthy: false,
                draining: false,
                available_bytes: 10_000_000,
            },
            AspenCasReplicaNode {
                host: "aspen3".to_string(),
                tailscale_ip: "100.64.1.3".to_string(),
                healthy: true,
                draining: true,
                available_bytes: 10_000_000,
            },
            AspenCasReplicaNode {
                host: "aspen2".to_string(),
                tailscale_ip: "100.64.1.2".to_string(),
                healthy: true,
                draining: false,
                available_bytes: 499_999,
            },
            AspenCasReplicaNode {
                host: "britton-desktop".to_string(),
                tailscale_ip: "127.0.0.1".to_string(),
                healthy: true,
                draining: false,
                available_bytes: 500_000,
            },
        ];

        let plan = plan_cas_replication(&obj, &nodes, &policy)?;
        assert_eq!(plan, vec!["britton-desktop"]);
        Ok(())
    }

    #[test]
    fn rejects_non_tailscale_replica_ips() {
        let obj = sample_object(1024);
        let policy = AspenCasPlacementPolicy {
            min_replicas: 1,
            max_object_bytes: 10_000,
        };

        for bad_ip in [
            "192.168.1.50",
            "10.0.0.5",
            "100.63.255.255",
            "100.128.0.0",
            "127.0.0.2",
            "8.8.8.8",
            "not-an-ip",
            "::1",
        ] {
            let nodes = vec![AspenCasReplicaNode {
                host: "rogue-node".to_string(),
                tailscale_ip: bad_ip.to_string(),
                healthy: true,
                draining: false,
                available_bytes: 10_000_000,
            }];
            let err = plan_cas_replication(&obj, &nodes, &policy);
            assert_eq!(
                err,
                Err(AspenCasError::NonTailscaleReplica {
                    host: "rogue-node".to_string(),
                    ip: bad_ip.to_string(),
                })
            );
        }
    }

    #[test]
    fn rejects_nix_store_and_other_invalid_prefixes() {
        let policy = AspenCasPlacementPolicy {
            min_replicas: 1,
            max_object_bytes: 10_000,
        };

        for bad_prefix in ["/nix/store", "/mantle/store/", "", "/var/mantle/store"] {
            let obj = AspenCasObjectRef {
                digest_blake3: sample_digest("prefix-check"),
                size_bytes: 1024,
                chunk_count: 1,
                store_prefix: bad_prefix.to_string(),
            };
            let err = plan_cas_replication(&obj, &fleet_nodes(), &policy);
            assert_eq!(
                err,
                Err(AspenCasError::InvalidStorePrefix {
                    prefix: bad_prefix.to_string(),
                })
            );
        }
    }

    #[test]
    fn rejects_invalid_blake3_digests() {
        let policy = AspenCasPlacementPolicy {
            min_replicas: 1,
            max_object_bytes: 10_000,
        };
        let uppercase = sample_digest("upper").to_uppercase();
        let short = "deadbeef".to_string();
        let non_hex = "g".repeat(BLAKE3_HEX_LEN);

        for bad_digest in [uppercase, short, non_hex] {
            let obj = AspenCasObjectRef {
                digest_blake3: bad_digest.clone(),
                size_bytes: 1024,
                chunk_count: 1,
                store_prefix: MANTLE_STORE_PREFIX.to_string(),
            };
            let err = plan_cas_replication(&obj, &fleet_nodes(), &policy);
            assert_eq!(err, Err(AspenCasError::InvalidDigest { digest: bad_digest }));
        }
    }

    #[test]
    fn fails_closed_on_insufficient_replicas_object_too_large_and_empty_pool() {
        let obj = sample_object(2048);

        // Empty replica pool
        let empty_policy = AspenCasPlacementPolicy {
            min_replicas: 1,
            max_object_bytes: 10_000,
        };
        assert_eq!(
            plan_cas_replication(&obj, &[], &empty_policy),
            Err(AspenCasError::EmptyReplicaPool)
        );

        // Object too large
        let small_limit_policy = AspenCasPlacementPolicy {
            min_replicas: 1,
            max_object_bytes: 1024,
        };
        assert_eq!(
            plan_cas_replication(&obj, &fleet_nodes(), &small_limit_policy),
            Err(AspenCasError::ObjectTooLarge {
                size_bytes: 2048,
                max_object_bytes: 1024,
            })
        );

        // Insufficient replicas when one node is draining and one is offline
        let mut degraded = fleet_nodes();
        for node in &mut degraded {
            if node.host == "aspen1" {
                node.healthy = false;
            } else if node.host == "aspen3" {
                node.draining = true;
            }
        }
        let strict_policy = AspenCasPlacementPolicy {
            min_replicas: 2,
            max_object_bytes: 10_000,
        };
        assert_eq!(
            plan_cas_replication(&obj, &degraded, &strict_policy),
            Err(AspenCasError::InsufficientReplicas {
                required: 2,
                available: 1,
            })
        );
    }

    #[test]
    fn delta_sync_plan_is_order_independent_and_deterministic() -> Result<(), AspenCasError> {
        let d1 = sample_digest("obj-1");
        let d2 = sample_digest("obj-2");
        let d3 = sample_digest("obj-3");
        let d4 = sample_digest("obj-4");

        let local_a = vec![d1.clone(), d2.clone(), d3.clone()];
        let remote_a = vec![d2.clone(), d3.clone(), d4.clone()];

        // Shuffled with duplicates
        let local_b = vec![d3.clone(), d1.clone(), d2.clone(), d1.clone()];
        let remote_b = vec![d4.clone(), d2.clone(), d3.clone(), d4.clone()];

        let plan_a = compute_cas_delta_sync(&local_a, &remote_a)?;
        let plan_b = compute_cas_delta_sync(&local_b, &remote_b)?;

        assert_eq!(plan_a, plan_b);
        assert_eq!(plan_a.push_to_remote, vec![d1]);
        assert_eq!(plan_a.pull_from_remote, vec![d4]);
        assert_eq!(plan_a.already_synced_count, 2);
        assert!(validate_blake3_hex(&plan_a.sync_plan_digest).is_ok());
        Ok(())
    }

    #[test]
    fn delta_sync_rejects_invalid_digest_and_batch_overflow() {
        let valid = sample_digest("valid");
        let bad = "NOT_A_VALID_DIGEST".to_string();

        assert_eq!(
            compute_cas_delta_sync(&[valid.clone(), bad.clone()], &[valid]),
            Err(AspenCasError::InvalidDigest { digest: bad })
        );

        let oversized: Vec<String> = (0..=MAX_SYNC_OBJECTS)
            .map(|idx| sample_digest(&format!("obj-{idx}")))
            .collect();
        let empty: Vec<String> = Vec::new();
        assert_eq!(
            compute_cas_delta_sync(&oversized, &empty),
            Err(AspenCasError::SyncBatchLimitExceeded {
                count: MAX_SYNC_OBJECTS + 1,
                max_objects: MAX_SYNC_OBJECTS,
            })
        );
    }
}
