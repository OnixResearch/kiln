//! Distributed Nix realization over one authorized logical store endpoint.
//!
//! Keeps `kiln-fleet` out of Nix's internal remote-builder scheduler by
//! delegating transitive closure transfer and builder placement to the logical
//! store's Nix daemon, while strictly separating read-only binary-cache
//! verification ([`BinaryCacheReader`]) from signing/upload authority
//! ([`BinaryCachePublisher`] guarded by [`PublishAuthorization`]).

use std::collections::BTreeSet;

use kiln_core::discovery::{
    BuildProfile, CacheReadPolicy, LogicalStoreEndpoint, PublishAuthorization, RealizationKey,
    RealizationOutcome, RealizationProvenance, RealizedOutputFact,
};
use kiln_core::types::Diagnostic;
use kiln_nix_store::cache::{CacheProjection, verify_cache_read_facts};
use kiln_provider_api::{PortFailure, PortResult};
use serde::{Deserialize, Serialize};

/// Raw observation returned by a Nix daemon realization call before read-cache
/// signature verification.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DaemonRealizationReport {
    pub provenance: RealizationProvenance,
    pub output: RealizedOutputFact,
}

/// Receipt returned by a [`BinaryCachePublisher`] after signing and uploading
/// one realized output under an admitted [`PublishAuthorization`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CacheUploadReceipt {
    pub cache_uri: String,
    pub store_path: String,
    pub nar_sha256: String,
    pub signing_key_id: String,
}

/// Port for querying logical store builder capacity and executing daemon
/// closure-transfer realizations.
// r[impl kiln.ci.realize.store_boundary]
// r[impl kiln.ci.realize.multiarch]
pub trait NixDaemonRealizer {
    /// Return the target systems currently realizable by the logical store's
    /// local daemon and configured Nix remote builders.
    fn available_systems(&self, endpoint: &LogicalStoreEndpoint) -> PortResult<BTreeSet<String>>;

    /// Realize `key` for `system` through the logical store endpoint using
    /// daemon closure transfer and read-only substituter settings.
    fn realize_via_daemon(
        &mut self,
        endpoint: &LogicalStoreEndpoint,
        cache_read: &CacheReadPolicy,
        key: &RealizationKey,
        system: &str,
    ) -> PortResult<DaemonRealizationReport>;
}

/// Strictly read-only binary cache verification port.
///
/// Implementations verify NAR integrity and trusted signatures against
/// [`CacheReadPolicy`] and hold zero signing or upload capability.
// r[impl kiln.ci.realize.store_boundary]
pub trait BinaryCacheReader {
    fn verify_substituted_output(
        &self,
        store_dir: &str,
        cache_read: &CacheReadPolicy,
        substituter_uri: &str,
        output: &RealizedOutputFact,
    ) -> PortResult<Vec<String>>;
}

/// Strictly separated binary cache signing and upload port.
///
/// Requires a sealed [`PublishAuthorization`] witness that can only be minted
/// by [`BuildProfile::authorize_cache_publication`] for profiles with explicit
/// publisher authority.
// r[impl kiln.ci.realize.store_boundary]
pub trait BinaryCachePublisher {
    fn sign_and_upload(
        &mut self,
        authorization: &PublishAuthorization,
        output: &RealizedOutputFact,
    ) -> PortResult<CacheUploadReceipt>;
}

/// Default pure-fact [`BinaryCacheReader`] backed by `kiln-nix-store`'s
/// read-only cache admission and signature verification helpers.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct StoreFactCacheReader;

impl BinaryCacheReader for StoreFactCacheReader {
    fn verify_substituted_output(
        &self,
        store_dir: &str,
        cache_read: &CacheReadPolicy,
        substituter_uri: &str,
        output: &RealizedOutputFact,
    ) -> PortResult<Vec<String>> {
        if !cache_read.allows_substituter(substituter_uri) {
            return Err(domain(
                "nix_realize_untrusted_substituter",
                "nix.realize.substituter",
                "substituted output came from a binary cache outside the build profile's read policy",
            ));
        }
        let projection = CacheProjection::from_realized_outputs(store_dir, std::slice::from_ref(output))
            .map_err(PortFailure::Domain)?;
        let product = projection.products.first().ok_or_else(|| {
            domain(
                "nix_realize_projection_empty",
                "nix.realize.output",
                "read-only cache projection produced no product record",
            )
        })?;
        verify_cache_read_facts(cache_read, product).map_err(PortFailure::Domain)
    }
}

/// No-op fail-closed publisher used for read-only build profiles.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ReadOnlyCachePublisher;

impl BinaryCachePublisher for ReadOnlyCachePublisher {
    fn sign_and_upload(
        &mut self,
        _authorization: &PublishAuthorization,
        _output: &RealizedOutputFact,
    ) -> PortResult<CacheUploadReceipt> {
        Err(domain(
            "cache_publish_denied_read_only",
            "nix.realize.cache_publish",
            "read-only cache publisher cannot sign or upload store objects",
        ))
    }
}

/// Distributed Nix realization coordinator binding one [`BuildProfile`] to
/// separate daemon-realization, read-cache verification, and cache-publishing ports.
// r[impl kiln.ci.realize.store_boundary]
// r[impl kiln.ci.realize.multiarch]
#[derive(Debug)]
pub struct DistributedNixRealizer<D, R, P> {
    profile: BuildProfile,
    daemon: D,
    cache_reader: R,
    cache_publisher: P,
}

impl<D, R, P> DistributedNixRealizer<D, R, P>
where
    D: NixDaemonRealizer,
    R: BinaryCacheReader,
    P: BinaryCachePublisher,
{
    pub fn new(
        profile: BuildProfile,
        daemon: D,
        cache_reader: R,
        cache_publisher: P,
    ) -> PortResult<Self> {
        profile.validate().map_err(PortFailure::Domain)?;
        Ok(Self {
            profile,
            daemon,
            cache_reader,
            cache_publisher,
        })
    }

    #[must_use]
    pub const fn profile(&self) -> &BuildProfile {
        &self.profile
    }

    #[must_use]
    pub const fn daemon(&self) -> &D {
        &self.daemon
    }

    #[must_use]
    pub const fn cache_publisher(&self) -> &P {
        &self.cache_publisher
    }

    /// Realize one deduplicated `(drv_path, output_name)` target on `system`.
    ///
    /// Fails closed with [`RealizationOutcome::CapacityUnavailable`] when
    /// required architecture capacity is absent instead of skipping the row.
    pub fn realize(
        &mut self,
        key: &RealizationKey,
        system: &str,
    ) -> PortResult<RealizationOutcome> {
        let available = self
            .daemon
            .available_systems(&self.profile.logical_store)?;
        if let Err(unavailable) = self
            .profile
            .check_system_capacity(key, system, &available)
        {
            return Ok(*unavailable);
        }

        let report = match self.daemon.realize_via_daemon(
            &self.profile.logical_store,
            &self.profile.cache_read,
            key,
            system,
        ) {
            Ok(report) => report,
            Err(PortFailure::Domain(diagnostic)) => {
                return Ok(RealizationOutcome::BuildFailed {
                    key: key.clone(),
                    system: system.to_string(),
                    diagnostic,
                });
            }
            Err(other) => return Err(other),
        };

        if let Err(diagnostic) = report.output.validate(&self.profile.logical_store.store_dir) {
            return Ok(RealizationOutcome::BuildFailed {
                key: key.clone(),
                system: system.to_string(),
                diagnostic,
            });
        }

        let provenance = match report.provenance {
            RealizationProvenance::Substituted {
                substituter_uri, ..
            } => {
                match self.cache_reader.verify_substituted_output(
                    &self.profile.logical_store.store_dir,
                    &self.profile.cache_read,
                    &substituter_uri,
                    &report.output,
                ) {
                    Ok(verified_signatures) => RealizationProvenance::Substituted {
                        substituter_uri,
                        verified_signatures,
                    },
                    Err(PortFailure::Domain(diagnostic)) => {
                        return Ok(RealizationOutcome::SubstitutionVerificationFailed {
                            key: key.clone(),
                            system: system.to_string(),
                            diagnostic,
                        });
                    }
                    Err(other) => return Err(other),
                }
            }
            RealizationProvenance::BuiltLocal { store_uri } => {
                RealizationProvenance::BuiltLocal { store_uri }
            }
            RealizationProvenance::BuiltRemote {
                store_uri,
                builder_id,
                target_system,
            } => RealizationProvenance::BuiltRemote {
                store_uri,
                builder_id,
                target_system,
            },
        };

        Ok(RealizationOutcome::Realized {
            key: key.clone(),
            system: system.to_string(),
            provenance,
            output: report.output,
        })
    }

    /// Publish a realized output to the configured binary cache.
    ///
    /// Enforces [`BuildProfile::authorize_cache_publication`] BEFORE touching
    /// the [`BinaryCachePublisher`] port so read-only profiles never invoke
    /// external upload operations.
    pub fn publish_realized(
        &mut self,
        outcome: &RealizationOutcome,
    ) -> PortResult<CacheUploadReceipt> {
        let RealizationOutcome::Realized { system, output, .. } = outcome else {
            return Err(domain(
                "nix_realize_publish_non_realized",
                "nix.realize.publish",
                "only verified realized outputs may be published to a binary cache",
            ));
        };
        let authorization = self
            .profile
            .authorize_cache_publication(system)
            .map_err(PortFailure::Domain)?;
        self.cache_publisher
            .sign_and_upload(&authorization, output)
    }
}

fn domain(code: &str, field: &str, message: &str) -> PortFailure {
    PortFailure::Domain(Diagnostic::new(code, field, message))
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use kiln_core::discovery::{
        BuildProfile, CANONICAL_NIX_STORE_DIR, CachePublishAuthority, CacheReadPolicy,
        ClosureTransferMode, DiscoveryGateStatus, DiscoveryReducer, LogicalStoreEndpoint,
        PublishAuthorization, QUALIFIED_MULTIARCH_SYSTEMS, RealizationKey, RealizationOutcome,
        RealizationProvenance, RealizedOutputFact, StreamDiscoveryBounds, WireAttributeRecord,
        WireCompletionMarker, WireDiscoveryEvent, reduce_sealed_gate,
    };
    use kiln_core::types::{Alias, BLAKE3_HEX_BYTES, ContentId, ExternalRef, ProviderProfileId};
    use kiln_provider_api::PortResult;
    use nix_derivation::StorePath;

    use super::{
        BinaryCachePublisher, CacheUploadReceipt, DaemonRealizationReport, DistributedNixRealizer,
        NixDaemonRealizer, StoreFactCacheReader,
    };

    struct FakeDaemon {
        available: BTreeSet<String>,
        reports: BTreeMap<(RealizationKey, String), DaemonRealizationReport>,
        realize_calls: usize,
    }

    impl NixDaemonRealizer for FakeDaemon {
        fn available_systems(
            &self,
            _endpoint: &LogicalStoreEndpoint,
        ) -> PortResult<BTreeSet<String>> {
            Ok(self.available.clone())
        }

        fn realize_via_daemon(
            &mut self,
            _endpoint: &LogicalStoreEndpoint,
            _cache_read: &CacheReadPolicy,
            key: &RealizationKey,
            system: &str,
        ) -> PortResult<DaemonRealizationReport> {
            self.realize_calls = self.realize_calls.saturating_add(1);
            self.reports
                .get(&(key.clone(), system.to_string()))
                .cloned()
                .ok_or_else(|| {
                    super::domain(
                        "fake_daemon_missing",
                        "nix.daemon",
                        "no fixture realization configured for key",
                    )
                })
        }
    }

    #[derive(Default)]
    struct SpyCachePublisher {
        upload_attempts: usize,
        uploaded_paths: Vec<String>,
    }

    impl BinaryCachePublisher for SpyCachePublisher {
        fn sign_and_upload(
            &mut self,
            authorization: &PublishAuthorization,
            output: &RealizedOutputFact,
        ) -> PortResult<CacheUploadReceipt> {
            self.upload_attempts = self.upload_attempts.saturating_add(1);
            self.uploaded_paths.push(output.store_path.clone());
            Ok(CacheUploadReceipt {
                cache_uri: authorization.cache_uri().to_string(),
                store_path: output.store_path.clone(),
                nar_sha256: output.nar_sha256.clone(),
                signing_key_id: authorization.signing_key_ref().native_id.as_str().to_string(),
            })
        }
    }

    fn valid_store_path(seed: u8, name: &str) -> String {
        let base = StorePath::from_parts([seed; 20], name)
            .unwrap_or_else(|_| unreachable!())
            .to_basename();
        format!("/nix/store/{base}")
    }

    fn base_profile(cache_publish: CachePublishAuthority) -> BuildProfile {
        BuildProfile {
            profile_id: ProviderProfileId::new("nix-distributed-v1")
                .unwrap_or_else(|_| unreachable!()),
            logical_store: LogicalStoreEndpoint {
                store_uri: "daemon".to_string(),
                store_dir: CANONICAL_NIX_STORE_DIR.to_string(),
                transfer_mode: ClosureTransferMode::DaemonClosureTransfer,
            },
            cache_read: CacheReadPolicy {
                trusted_substituters: vec!["https://cache.nixos.org".to_string()],
                trusted_public_keys: vec![
                    "cache.nixos.org-1:6NCHdD59X431o0gWypbMrAURkbJ16ZPMQFGspcDShjY=".to_string(),
                ],
                require_signatures: true,
            },
            cache_publish,
            supported_systems: QUALIFIED_MULTIARCH_SYSTEMS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            delegate_remote_builders_to_daemon: true,
        }
    }

    fn fact(seed: u8, name: &str, signatures: Vec<String>) -> RealizedOutputFact {
        RealizedOutputFact {
            output_name: Alias::new("out").unwrap_or_else(|_| unreachable!()),
            store_path: valid_store_path(seed, name),
            nar_sha256: "d".repeat(64),
            nar_size: 4096,
            references: Vec::new(),
            signatures,
        }
    }

    // r[verify kiln.ci.realize.store_boundary]
    // r[verify kiln.ci.realize.store_boundary.scenario]
    #[test]
    fn read_only_profile_verifies_warm_substitution_and_denies_upload_before_external_call() {
        let key = RealizationKey::new(
            "/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-warm.drv",
            "out",
        );
        let warm_fact = fact(
            1,
            "warm-pkg",
            vec!["cache.nixos.org-1:dHJ1c3RlZFNpZw==".to_string()],
        );
        let mut reports = BTreeMap::new();
        reports.insert(
            (key.clone(), "x86_64-linux".to_string()),
            DaemonRealizationReport {
                provenance: RealizationProvenance::Substituted {
                    substituter_uri: "https://cache.nixos.org".to_string(),
                    verified_signatures: Vec::new(),
                },
                output: warm_fact,
            },
        );
        let daemon = FakeDaemon {
            available: BTreeSet::from(["x86_64-linux".to_string()]),
            reports,
            realize_calls: 0,
        };
        let mut realizer = DistributedNixRealizer::new(
            base_profile(CachePublishAuthority::ReadOnly),
            daemon,
            StoreFactCacheReader,
            SpyCachePublisher::default(),
        )
        .unwrap_or_else(|error| unreachable!("{error:?}"));

        let outcome = realizer
            .realize(&key, "x86_64-linux")
            .unwrap_or_else(|error| unreachable!("{error:?}"));
        assert!(matches!(
            outcome,
            RealizationOutcome::Realized {
                provenance: RealizationProvenance::Substituted {
                    ref verified_signatures,
                    ..
                },
                ..
            } if verified_signatures.len() == 1
        ));

        // Attempt publication on read-only profile: MUST fail BEFORE calling publisher!
        let err = realizer
            .publish_realized(&outcome)
            .err()
            .unwrap_or_else(|| unreachable!());
        assert!(matches!(
            err,
            kiln_provider_api::PortFailure::Domain(ref d) if d.code == "cache_publish_denied_read_only"
        ));
        assert_eq!(realizer.cache_publisher().upload_attempts, 0);
    }

    // r[verify kiln.ci.realize.multiarch]
    #[test]
    fn qualifies_cold_remote_builds_across_multiarch_and_authorizes_publisher_uploads() {
        let mut reports = BTreeMap::new();
        let targets = [
            ("x86_64-linux", 10_u8, "builder-x86"),
            ("aarch64-linux", 11_u8, "builder-arm64"),
            ("aarch64-darwin", 12_u8, "builder-mac-arm64"),
            ("x86_64-darwin", 13_u8, "builder-mac-x86"),
        ];
        for (system, seed, builder) in targets {
            let key = RealizationKey::new(
                format!("/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-{system}.drv"),
                "out",
            );
            reports.insert(
                (key, system.to_string()),
                DaemonRealizationReport {
                    provenance: RealizationProvenance::BuiltRemote {
                        store_uri: "daemon".to_string(),
                        builder_id: builder.to_string(),
                        target_system: system.to_string(),
                    },
                    output: fact(seed, system, Vec::new()),
                },
            );
        }

        let daemon = FakeDaemon {
            available: QUALIFIED_MULTIARCH_SYSTEMS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            reports,
            realize_calls: 0,
        };
        let profile = base_profile(CachePublishAuthority::AuthorizedPublisher {
            cache_uri: "https://cache.onix.internal".to_string(),
            signing_key_ref: ExternalRef::new("kiln-vault", "nix-signing-key", "onix-prod-1")
                .unwrap_or_else(|_| unreachable!()),
            allowed_systems: QUALIFIED_MULTIARCH_SYSTEMS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
        });
        let mut realizer = DistributedNixRealizer::new(
            profile,
            daemon,
            StoreFactCacheReader,
            SpyCachePublisher::default(),
        )
        .unwrap_or_else(|error| unreachable!("{error:?}"));

        for (system, _, builder) in targets {
            let key = RealizationKey::new(
                format!("/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-{system}.drv"),
                "out",
            );
            let outcome = realizer
                .realize(&key, system)
                .unwrap_or_else(|error| unreachable!("{error:?}"));
            assert!(matches!(
                outcome,
                RealizationOutcome::Realized {
                    provenance: RealizationProvenance::BuiltRemote {
                        ref builder_id,
                        ..
                    },
                    ..
                } if builder_id == builder
            ));
            let receipt = realizer
                .publish_realized(&outcome)
                .unwrap_or_else(|error| unreachable!("{error:?}"));
            assert_eq!(receipt.cache_uri, "https://cache.onix.internal");
            assert_eq!(receipt.signing_key_id, "onix-prod-1");
        }
        assert_eq!(realizer.cache_publisher().upload_attempts, 4);
    }

    // r[verify kiln.ci.realize.multiarch]
    // r[verify kiln.ci.realize.multiarch.scenario]
    #[test]
    fn unavailable_required_arch_fails_closed_and_prevents_green_candidate_gate() {
        let x86_drv = "/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-x86.drv";
        let arm_drv = "/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-arm64.drv";
        let x86_key = RealizationKey::new(x86_drv, "out");
        let arm_key = RealizationKey::new(arm_drv, "out");

        let mut reports = BTreeMap::new();
        reports.insert(
            (x86_key.clone(), "x86_64-linux".to_string()),
            DaemonRealizationReport {
                provenance: RealizationProvenance::BuiltLocal {
                    store_uri: "daemon".to_string(),
                },
                output: fact(20, "x86-out", Vec::new()),
            },
        );
        // Only x86_64-linux builder is available; aarch64-linux builder is absent!
        let daemon = FakeDaemon {
            available: BTreeSet::from(["x86_64-linux".to_string()]),
            reports,
            realize_calls: 0,
        };
        let mut realizer = DistributedNixRealizer::new(
            base_profile(CachePublishAuthority::ReadOnly),
            daemon,
            StoreFactCacheReader,
            SpyCachePublisher::default(),
        )
        .unwrap_or_else(|error| unreachable!("{error:?}"));

        let x86_outcome = realizer
            .realize(&x86_key, "x86_64-linux")
            .unwrap_or_else(|error| unreachable!("{error:?}"));
        assert!(x86_outcome.is_realized());

        let arm_outcome = realizer
            .realize(&arm_key, "aarch64-linux")
            .unwrap_or_else(|error| unreachable!("{error:?}"));
        assert!(matches!(
            arm_outcome,
            RealizationOutcome::CapacityUnavailable {
                ref required_system,
                ..
            } if required_system == "aarch64-linux"
        ));
        // Daemon was never even invoked for the missing arch!
        assert_eq!(realizer.daemon().realize_calls, 1);

        // Seal a discovery manifest containing both required rows and reduce gate.
        let src = ContentId::from_blake3_hex("9".repeat(BLAKE3_HEX_BYTES))
            .unwrap_or_else(|_| unreachable!());
        let mut reducer = DiscoveryReducer::new(src, StreamDiscoveryBounds::DEFAULT)
            .unwrap_or_else(|_| unreachable!());
        for (sys, drv_path, out_path) in [
            (
                "x86_64-linux",
                x86_drv,
                valid_store_path(20, "x86-out"),
            ),
            (
                "aarch64-linux",
                arm_drv,
                valid_store_path(21, "arm-out"),
            ),
        ] {
            let _ = reducer
                .push_event(WireDiscoveryEvent::Attribute(WireAttributeRecord {
                    attr_path: vec!["packages".to_string(), sys.to_string(), "app".to_string()],
                    system: sys.to_string(),
                    drv_path: drv_path.to_string(),
                    outputs: BTreeMap::from([("out".to_string(), out_path)]),
                    input_drv_paths: Vec::new(),
                    required: true,
                    cache_hint: None,
                    live_progress_seq: None,
                }))
                .unwrap_or_else(|_| unreachable!());
        }
        let _ = reducer
            .push_event(WireDiscoveryEvent::Complete(WireCompletionMarker {
                exit_status: 0,
                evaluator_eof_clean: true,
                expected_record_count: Some(2),
            }))
            .unwrap_or_else(|_| unreachable!());
        let sealed = reducer.seal().unwrap_or_else(|_| unreachable!());

        let mut evidence = BTreeMap::new();
        evidence.insert(x86_key, x86_outcome.to_attribute_row_outcome());
        evidence.insert(arm_key, arm_outcome.to_attribute_row_outcome());
        let gate = reduce_sealed_gate(&sealed, &evidence);
        assert!(!gate.is_green());
        assert!(matches!(gate, DiscoveryGateStatus::Failed { .. }));
    }

    #[test]
    fn rejects_untrusted_cache_substitution_and_shared_filesystem_profile() {
        let key = RealizationKey::new(
            "/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-untrusted.drv",
            "out",
        );
        let mut reports = BTreeMap::new();
        reports.insert(
            (key.clone(), "x86_64-linux".to_string()),
            DaemonRealizationReport {
                provenance: RealizationProvenance::Substituted {
                    substituter_uri: "https://cache.nixos.org".to_string(),
                    verified_signatures: Vec::new(),
                },
                output: fact(30, "rogue", vec!["rogue-key-1:AAAA".to_string()]),
            },
        );
        let daemon = FakeDaemon {
            available: BTreeSet::from(["x86_64-linux".to_string()]),
            reports,
            realize_calls: 0,
        };
        let mut realizer = DistributedNixRealizer::new(
            base_profile(CachePublishAuthority::ReadOnly),
            daemon,
            StoreFactCacheReader,
            SpyCachePublisher::default(),
        )
        .unwrap_or_else(|error| unreachable!("{error:?}"));

        let outcome = realizer
            .realize(&key, "x86_64-linux")
            .unwrap_or_else(|error| unreachable!("{error:?}"));
        assert!(matches!(
            outcome,
            RealizationOutcome::SubstitutionVerificationFailed { .. }
        ));

        let mut shared_fs = base_profile(CachePublishAuthority::ReadOnly);
        shared_fs.logical_store.store_uri = "file:///mnt/shared-nix-store".to_string();
        assert!(
            DistributedNixRealizer::new(
                shared_fs,
                FakeDaemon {
                    available: BTreeSet::new(),
                    reports: BTreeMap::new(),
                    realize_calls: 0,
                },
                StoreFactCacheReader,
                SpyCachePublisher::default(),
            )
            .is_err()
        );
    }
}
