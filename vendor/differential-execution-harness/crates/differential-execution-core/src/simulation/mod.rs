//! Closed observation-source and execution-medium evidence classification.
//!
//! One observation carries two separate facts. The source records how the
//! observation was produced. The medium records which execution mechanism
//! produced it. Deterministic claim admission keeps simulator, software, host,
//! and recorded evidence inside their claim boundaries.

mod admission;
mod labels;

// r[impl onix.differential_harness.simulation_evidence.classification]
// r[impl onix.differential_harness.simulation_evidence.claim_boundary]
// r[impl onix.differential_harness.simulation_evidence.compatibility]

pub use admission::{admit_evidence_claims, admit_legacy_class, project_legacy_class};
pub use labels::{
    claim_label, classify_claim, classify_legacy_class, classify_medium, classify_source,
    legacy_class_label, medium_label, source_label,
};

/// How one observation was produced.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObservationSource {
    /// One admitted worker produced the observation during the current run.
    Executed,
    /// One stored observation was produced earlier and replayed now.
    Recorded,
}

/// Which execution mechanism produced one observation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExecutionMedium {
    /// A host CPU program produced the observation.
    Host,
    /// A software API implementation produced the observation.
    SoftwareApi,
    /// An architecture simulator produced the observation.
    ArchitectureSimulator,
    /// One native accelerator device produced the observation.
    NativeHardware,
}

/// One bounded claim an observation can support.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EvidenceClaim {
    /// The observation was produced during the current run.
    CurrentExecution,
    /// One native accelerator device executed the observation.
    NativeDeviceExecution,
    /// A physical accelerator device was opened and addressed.
    DeviceAccess,
    /// Physical device firmware was bound to the observation.
    FirmwareBinding,
    /// Device reset or recovery was observed.
    ResetRecovery,
    /// The result applies beyond one exact host or device.
    Portability,
    /// The result is a performance observation.
    Performance,
}

/// Split execution evidence facts for one observation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EvidenceFacts {
    /// Exact observation source.
    pub source: ObservationSource,
    /// Exact execution medium.
    pub medium: ExecutionMedium,
}

/// Legacy single-class evidence marker retained for stored receipts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LegacyEvidenceClass {
    /// A typed external receipt produced the observation.
    RecordedExternalObservation,
    /// One live mandatory-offload AMD process produced the observation.
    LiveMandatoryAmd,
    /// One live bounded Vulkan compute worker produced the observation.
    LiveVulkanCompute,
    /// One live bounded TT-Metal Blackhole worker produced the observation.
    LiveTtMetalBlackhole,
}

/// Evidence classification or claim failure.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EvidenceAdmissionError {
    /// A recorded observation cannot prove current execution.
    RecordedCannotProveCurrentExecution,
    /// A non-hardware medium cannot satisfy a native-device claim.
    NonHardwareCannotClaimNativeExecution,
    /// The legacy class contradicts the supplied split facts.
    ContradictoryLegacyFacts,
    /// An unknown source label was supplied.
    UnknownSource,
    /// An unknown medium label was supplied.
    UnknownMedium,
    /// An unknown claim label was supplied.
    UnknownClaim,
    /// An unknown legacy class label was supplied.
    UnknownLegacyClass,
}
