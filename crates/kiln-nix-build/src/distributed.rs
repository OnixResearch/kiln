//! End-to-end streaming discovery and distributed Nix realization pipeline.
//!
//! Feeds bounded [`WireDiscoveryEvent`] streams into [`DiscoveryReducer`],
//! realizes ready deduplicated `(drv_path, output_name)` derivations via
//! [`DistributedNixRealizer`] as soon as their admitted input edges clear
//! (before discovery completes), and reduces the final candidate gate against
//! the [`SealedDiscovery`] witness.

use std::collections::{BTreeMap, VecDeque};

use kiln_adapter_nix::{
    BinaryCachePublisher, BinaryCacheReader, DistributedNixRealizer, NixDaemonRealizer,
};
use kiln_core::discovery::{
    AttributeRowOutcome, DiscoveryGateStatus, DiscoveryReducer, ReadyDerivation, RealizationKey,
    RealizationOutcome, SealedDiscovery, StreamDiscoveryBounds, WireDiscoveryEvent,
    reduce_sealed_gate,
};
use kiln_core::types::ContentId;
use kiln_provider_api::{PortFailure, PortResult};

/// Outcome returned when sealing a [`StreamingRealizationPipeline`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SealedPipelineRun {
    pub sealed: SealedDiscovery,
    pub gate: DiscoveryGateStatus,
    pub outcomes: BTreeMap<RealizationKey, RealizationOutcome>,
    pub realized_before_complete: usize,
}

/// Composes streaming discovery admission with distributed multi-architecture
/// realization so ready derivations execute before discovery finishes.
// r[impl kiln.ci.discovery.sealed]
// r[impl kiln.ci.discovery.canonical]
// r[impl kiln.ci.realize.store_boundary]
// r[impl kiln.ci.realize.multiarch]
#[derive(Debug)]
pub struct StreamingRealizationPipeline<D, R, P> {
    reducer: DiscoveryReducer,
    realizer: DistributedNixRealizer<D, R, P>,
    outcomes: BTreeMap<RealizationKey, RealizationOutcome>,
    realized_before_complete: usize,
}

impl<D, R, P> StreamingRealizationPipeline<D, R, P>
where
    D: NixDaemonRealizer,
    R: BinaryCacheReader,
    P: BinaryCachePublisher,
{
    pub fn new(
        source_identity: ContentId,
        bounds: StreamDiscoveryBounds,
        realizer: DistributedNixRealizer<D, R, P>,
    ) -> PortResult<Self> {
        let reducer = DiscoveryReducer::new(source_identity, bounds).map_err(PortFailure::Domain)?;
        Ok(Self {
            reducer,
            realizer,
            outcomes: BTreeMap::new(),
            realized_before_complete: 0,
        })
    }

    #[must_use]
    pub const fn realizer(&self) -> &DistributedNixRealizer<D, R, P> {
        &self.realizer
    }

    pub fn realizer_mut(&mut self) -> &mut DistributedNixRealizer<D, R, P> {
        &mut self.realizer
    }

    /// Admit one wire discovery event and immediately realize every newly ready
    /// deduplicated derivation (plus any dependents unblocked by those
    /// realizations) without waiting for discovery completion.
    pub fn push_event(&mut self, event: WireDiscoveryEvent) -> PortResult<Vec<RealizationOutcome>> {
        let step = self
            .reducer
            .push_event(event)
            .map_err(PortFailure::Domain)?;
        let mut queue: VecDeque<ReadyDerivation> = step.newly_ready.into_iter().collect();
        let mut produced = Vec::new();

        while let Some(ready) = queue.pop_front() {
            if self.outcomes.contains_key(&ready.key) {
                continue;
            }
            let outcome = self.realizer.realize(&ready.key, &ready.system)?;
            let succeeded = outcome.is_realized();
            if succeeded && !self.reducer.is_completed() {
                self.realized_before_complete = self.realized_before_complete.saturating_add(1);
            }
            self.outcomes.insert(ready.key.clone(), outcome.clone());
            produced.push(outcome);
            if succeeded {
                let unblocked = self
                    .reducer
                    .mark_derivation_realized(&ready.key.drv_path)
                    .map_err(PortFailure::Domain)?;
                queue.extend(unblocked);
            }
        }
        Ok(produced)
    }

    /// Seal the completed discovery stream and reduce the candidate gate over
    /// all recorded terminal realization outcomes.
    pub fn seal_and_reduce_gate(self) -> PortResult<SealedPipelineRun> {
        let sealed = self.reducer.seal().map_err(PortFailure::Domain)?;
        let evidence: BTreeMap<RealizationKey, AttributeRowOutcome> = self
            .outcomes
            .iter()
            .map(|(key, outcome)| (key.clone(), outcome.to_attribute_row_outcome()))
            .collect();
        let gate = reduce_sealed_gate(&sealed, &evidence);
        Ok(SealedPipelineRun {
            sealed,
            gate,
            outcomes: self.outcomes,
            realized_before_complete: self.realized_before_complete,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use kiln_adapter_nix::{
        BinaryCachePublisher, CacheUploadReceipt, DaemonRealizationReport, DistributedNixRealizer,
        NixDaemonRealizer, StoreFactCacheReader,
    };
    use kiln_core::discovery::{
        BuildProfile, CANONICAL_NIX_STORE_DIR, CachePublishAuthority, CacheReadPolicy,
        ClosureTransferMode, DiscoveryGateStatus, LogicalStoreEndpoint, PublishAuthorization,
        QUALIFIED_MULTIARCH_SYSTEMS, RealizationKey, RealizationProvenance, RealizedOutputFact,
        StreamDiscoveryBounds, WireAttributeRecord, WireCompletionMarker, WireDiscoveryEvent,
    };
    use kiln_core::types::{Alias, BLAKE3_HEX_BYTES, ContentId, Diagnostic, ProviderProfileId};
    use kiln_provider_api::{PortFailure, PortResult};
    use nix_derivation::StorePath;

    use super::StreamingRealizationPipeline;

    struct StubDaemon {
        available: BTreeSet<String>,
        reports: BTreeMap<(RealizationKey, String), DaemonRealizationReport>,
        calls: usize,
    }

    impl NixDaemonRealizer for StubDaemon {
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
            self.calls = self.calls.saturating_add(1);
            self.reports
                .get(&(key.clone(), system.to_string()))
                .cloned()
                .ok_or_else(|| {
                    PortFailure::Domain(Diagnostic::new(
                        "stub_missing",
                        "nix.daemon",
                        "missing fixture realization",
                    ))
                })
        }
    }

    #[derive(Default)]
    struct CountingPublisher {
        attempts: usize,
    }

    impl BinaryCachePublisher for CountingPublisher {
        fn sign_and_upload(
            &mut self,
            authorization: &PublishAuthorization,
            output: &RealizedOutputFact,
        ) -> PortResult<CacheUploadReceipt> {
            self.attempts = self.attempts.saturating_add(1);
            Ok(CacheUploadReceipt {
                cache_uri: authorization.cache_uri().to_string(),
                store_path: output.store_path.clone(),
                nar_sha256: output.nar_sha256.clone(),
                signing_key_id: authorization.signing_key_ref().native_id.as_str().to_string(),
            })
        }
    }

    fn store_path(seed: u8, name: &str) -> String {
        let base = StorePath::from_parts([seed; 20], name)
            .unwrap_or_else(|_| unreachable!())
            .to_basename();
        format!("/nix/store/{base}")
    }

    fn ro_profile() -> BuildProfile {
        BuildProfile {
            profile_id: ProviderProfileId::new("nix-pipeline-ro")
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
            cache_publish: CachePublishAuthority::ReadOnly,
            supported_systems: QUALIFIED_MULTIARCH_SYSTEMS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            delegate_remote_builders_to_daemon: true,
        }
    }

    // r[verify kiln.ci.discovery.sealed]
    // r[verify kiln.ci.discovery.canonical]
    // r[verify kiln.ci.realize.store_boundary]
    // r[verify kiln.ci.realize.multiarch]
    #[test]
    fn streaming_pipeline_realizes_before_completion_deduplicates_aliases_and_resolves_green() {
        let lib_drv = "/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-lib.drv";
        let app_drv = "/nix/store/cccccccccccccccccccccccccccccccc-app.drv";
        let lib_out = store_path(41, "lib");
        let app_out = store_path(42, "app");

        let mut reports = BTreeMap::new();
        reports.insert(
            (RealizationKey::new(lib_drv, "out"), "x86_64-linux".to_string()),
            DaemonRealizationReport {
                provenance: RealizationProvenance::Substituted {
                    substituter_uri: "https://cache.nixos.org".to_string(),
                    verified_signatures: Vec::new(),
                },
                output: RealizedOutputFact {
                    output_name: Alias::new("out").unwrap_or_else(|_| unreachable!()),
                    store_path: lib_out.clone(),
                    nar_sha256: "1".repeat(64),
                    nar_size: 1024,
                    references: Vec::new(),
                    signatures: vec!["cache.nixos.org-1:dHJ1c3RlZA==".to_string()],
                },
            },
        );
        reports.insert(
            (RealizationKey::new(app_drv, "out"), "aarch64-linux".to_string()),
            DaemonRealizationReport {
                provenance: RealizationProvenance::BuiltRemote {
                    store_uri: "daemon".to_string(),
                    builder_id: "arm64-builder-1".to_string(),
                    target_system: "aarch64-linux".to_string(),
                },
                output: RealizedOutputFact {
                    output_name: Alias::new("out").unwrap_or_else(|_| unreachable!()),
                    store_path: app_out.clone(),
                    nar_sha256: "2".repeat(64),
                    nar_size: 2048,
                    references: vec![lib_out.clone()],
                    signatures: Vec::new(),
                },
            },
        );

        let daemon = StubDaemon {
            available: BTreeSet::from(["x86_64-linux".to_string(), "aarch64-linux".to_string()]),
            reports,
            calls: 0,
        };
        let realizer = DistributedNixRealizer::new(
            ro_profile(),
            daemon,
            StoreFactCacheReader,
            CountingPublisher::default(),
        )
        .unwrap_or_else(|error| unreachable!("{error:?}"));
        let src = ContentId::from_blake3_hex("a".repeat(BLAKE3_HEX_BYTES))
            .unwrap_or_else(|_| unreachable!());
        let mut pipeline =
            StreamingRealizationPipeline::new(src, StreamDiscoveryBounds::DEFAULT, realizer)
                .unwrap_or_else(|error| unreachable!("{error:?}"));

        // App arrives before lib -> waits.
        let p1 = pipeline
            .push_event(WireDiscoveryEvent::Attribute(WireAttributeRecord {
                attr_path: vec!["packages".to_string(), "aarch64-linux".to_string(), "app".to_string()],
                system: "aarch64-linux".to_string(),
                drv_path: app_drv.to_string(),
                outputs: BTreeMap::from([("out".to_string(), app_out)]),
                input_drv_paths: vec![lib_drv.to_string()],
                required: true,
                cache_hint: None,
                live_progress_seq: Some(1),
            }))
            .unwrap_or_else(|error| unreachable!("{error:?}"));
        assert!(p1.is_empty());

        // Lib arrives -> BOTH lib AND app realize IMMEDIATELY before Complete!
        let p2 = pipeline
            .push_event(WireDiscoveryEvent::Attribute(WireAttributeRecord {
                attr_path: vec!["packages".to_string(), "x86_64-linux".to_string(), "lib".to_string()],
                system: "x86_64-linux".to_string(),
                drv_path: lib_drv.to_string(),
                outputs: BTreeMap::from([("out".to_string(), lib_out.clone())]),
                input_drv_paths: Vec::new(),
                required: true,
                cache_hint: None,
                live_progress_seq: Some(2),
            }))
            .unwrap_or_else(|error| unreachable!("{error:?}"));
        assert_eq!(p2.len(), 2);

        // Alias for lib arrives -> NOT rebuilt!
        let p3 = pipeline
            .push_event(WireDiscoveryEvent::Attribute(WireAttributeRecord {
                attr_path: vec!["default".to_string()],
                system: "x86_64-linux".to_string(),
                drv_path: lib_drv.to_string(),
                outputs: BTreeMap::from([("out".to_string(), lib_out)]),
                input_drv_paths: Vec::new(),
                required: true,
                cache_hint: None,
                live_progress_seq: Some(3),
            }))
            .unwrap_or_else(|error| unreachable!("{error:?}"));
        assert!(p3.is_empty());
        assert_eq!(pipeline.realizer().daemon().calls, 2);

        // Read-only profile denies upload before touching publisher.
        if let Some(first_outcome) = p2.first() {
            assert!(pipeline.realizer_mut().publish_realized(first_outcome).is_err());
            assert_eq!(pipeline.realizer().cache_publisher().attempts, 0);
        }

        let _ = pipeline
            .push_event(WireDiscoveryEvent::Complete(WireCompletionMarker {
                exit_status: 0,
                evaluator_eof_clean: true,
                expected_record_count: Some(3),
            }))
            .unwrap_or_else(|error| unreachable!("{error:?}"));
        let run = pipeline
            .seal_and_reduce_gate()
            .unwrap_or_else(|error| unreachable!("{error:?}"));
        assert_eq!(run.realized_before_complete, 2);
        assert_eq!(run.sealed.deduplicated_realization_count(), 2);
        assert!(run.gate.is_green());
        assert!(matches!(
            run.gate,
            DiscoveryGateStatus::Green {
                required_rows_verified: 3,
                deduplicated_realizations: 2,
                ..
            }
        ));
    }

    #[test]
    fn streaming_pipeline_fails_closed_when_darwin_capacity_is_unavailable() {
        let darwin_drv = "/nix/store/eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee-mac.drv";
        let darwin_out = store_path(45, "mac-pkg");
        let daemon = StubDaemon {
            available: BTreeSet::from(["x86_64-linux".to_string()]),
            reports: BTreeMap::new(),
            calls: 0,
        };
        let realizer = DistributedNixRealizer::new(
            ro_profile(),
            daemon,
            StoreFactCacheReader,
            CountingPublisher::default(),
        )
        .unwrap_or_else(|error| unreachable!("{error:?}"));
        let src = ContentId::from_blake3_hex("b".repeat(BLAKE3_HEX_BYTES))
            .unwrap_or_else(|_| unreachable!());
        let mut pipeline =
            StreamingRealizationPipeline::new(src, StreamDiscoveryBounds::DEFAULT, realizer)
                .unwrap_or_else(|error| unreachable!("{error:?}"));
        let produced = pipeline
            .push_event(WireDiscoveryEvent::Attribute(WireAttributeRecord {
                attr_path: vec![
                    "packages".to_string(),
                    "aarch64-darwin".to_string(),
                    "mac".to_string(),
                ],
                system: "aarch64-darwin".to_string(),
                drv_path: darwin_drv.to_string(),
                outputs: BTreeMap::from([("out".to_string(), darwin_out)]),
                input_drv_paths: Vec::new(),
                required: true,
                cache_hint: None,
                live_progress_seq: None,
            }))
            .unwrap_or_else(|error| unreachable!("{error:?}"));
        assert_eq!(produced.len(), 1);
        let _ = pipeline
            .push_event(WireDiscoveryEvent::Complete(WireCompletionMarker {
                exit_status: 0,
                evaluator_eof_clean: true,
                expected_record_count: Some(1),
            }))
            .unwrap_or_else(|error| unreachable!("{error:?}"));
        let run = pipeline
            .seal_and_reduce_gate()
            .unwrap_or_else(|error| unreachable!("{error:?}"));
        assert!(!run.gate.is_green());
        assert!(matches!(run.gate, DiscoveryGateStatus::Failed { .. }));
    }
}
