//! Canonical evidence classification labels.

/// Classifies one observation source label.
pub fn classify_source(
    label: &str,
) -> Result<super::ObservationSource, super::EvidenceAdmissionError> {
    match label {
        EXECUTED_LABEL => Ok(super::ObservationSource::Executed),
        RECORDED_LABEL => Ok(super::ObservationSource::Recorded),
        _ => Err(super::EvidenceAdmissionError::UnknownSource),
    }
}

/// Classifies one execution medium label.
pub fn classify_medium(
    label: &str,
) -> Result<super::ExecutionMedium, super::EvidenceAdmissionError> {
    match label {
        HOST_LABEL => Ok(super::ExecutionMedium::Host),
        SOFTWARE_API_LABEL => Ok(super::ExecutionMedium::SoftwareApi),
        ARCHITECTURE_SIMULATOR_LABEL => Ok(super::ExecutionMedium::ArchitectureSimulator),
        NATIVE_HARDWARE_LABEL => Ok(super::ExecutionMedium::NativeHardware),
        _ => Err(super::EvidenceAdmissionError::UnknownMedium),
    }
}

/// Classifies one evidence claim label.
pub fn classify_claim(label: &str) -> Result<super::EvidenceClaim, super::EvidenceAdmissionError> {
    match label {
        CURRENT_EXECUTION_LABEL => Ok(super::EvidenceClaim::CurrentExecution),
        NATIVE_DEVICE_EXECUTION_LABEL => Ok(super::EvidenceClaim::NativeDeviceExecution),
        DEVICE_ACCESS_LABEL => Ok(super::EvidenceClaim::DeviceAccess),
        FIRMWARE_BINDING_LABEL => Ok(super::EvidenceClaim::FirmwareBinding),
        RESET_RECOVERY_LABEL => Ok(super::EvidenceClaim::ResetRecovery),
        PORTABILITY_LABEL => Ok(super::EvidenceClaim::Portability),
        PERFORMANCE_LABEL => Ok(super::EvidenceClaim::Performance),
        _ => Err(super::EvidenceAdmissionError::UnknownClaim),
    }
}

/// Classifies one legacy evidence-class label.
pub fn classify_legacy_class(
    label: &str,
) -> Result<super::LegacyEvidenceClass, super::EvidenceAdmissionError> {
    match label {
        RECORDED_EXTERNAL_OBSERVATION_LABEL => {
            Ok(super::LegacyEvidenceClass::RecordedExternalObservation)
        }
        LIVE_MANDATORY_AMD_LABEL => Ok(super::LegacyEvidenceClass::LiveMandatoryAmd),
        LIVE_VULKAN_COMPUTE_LABEL => Ok(super::LegacyEvidenceClass::LiveVulkanCompute),
        LIVE_TT_METAL_BLACKHOLE_LABEL => Ok(super::LegacyEvidenceClass::LiveTtMetalBlackhole),
        _ => Err(super::EvidenceAdmissionError::UnknownLegacyClass),
    }
}

/// Returns the canonical observation-source label.
#[allow(
    unknown_lints,
    fragile_exhaustive_enum_match,
    reason = "the closed source type maps every admitted variant to one canonical label"
)]
#[must_use]
pub fn source_label(source: super::ObservationSource) -> &'static str {
    match source {
        super::ObservationSource::Executed => EXECUTED_LABEL,
        super::ObservationSource::Recorded => RECORDED_LABEL,
    }
}

/// Returns the canonical execution-medium label.
#[allow(
    unknown_lints,
    fragile_exhaustive_enum_match,
    reason = "the closed medium type maps every admitted variant to one canonical label"
)]
#[must_use]
pub fn medium_label(medium: super::ExecutionMedium) -> &'static str {
    match medium {
        super::ExecutionMedium::Host => HOST_LABEL,
        super::ExecutionMedium::SoftwareApi => SOFTWARE_API_LABEL,
        super::ExecutionMedium::ArchitectureSimulator => ARCHITECTURE_SIMULATOR_LABEL,
        super::ExecutionMedium::NativeHardware => NATIVE_HARDWARE_LABEL,
    }
}

/// Returns the canonical evidence-claim label.
#[allow(
    unknown_lints,
    fragile_exhaustive_enum_match,
    reason = "the closed claim type maps every admitted variant to one canonical label"
)]
#[must_use]
pub fn claim_label(claim: super::EvidenceClaim) -> &'static str {
    match claim {
        super::EvidenceClaim::CurrentExecution => CURRENT_EXECUTION_LABEL,
        super::EvidenceClaim::NativeDeviceExecution => NATIVE_DEVICE_EXECUTION_LABEL,
        super::EvidenceClaim::DeviceAccess => DEVICE_ACCESS_LABEL,
        super::EvidenceClaim::FirmwareBinding => FIRMWARE_BINDING_LABEL,
        super::EvidenceClaim::ResetRecovery => RESET_RECOVERY_LABEL,
        super::EvidenceClaim::Portability => PORTABILITY_LABEL,
        super::EvidenceClaim::Performance => PERFORMANCE_LABEL,
    }
}

/// Returns the canonical legacy evidence-class label.
#[allow(
    unknown_lints,
    fragile_exhaustive_enum_match,
    reason = "the closed legacy class type maps every admitted variant to one canonical label"
)]
#[must_use]
pub fn legacy_class_label(class: super::LegacyEvidenceClass) -> &'static str {
    match class {
        super::LegacyEvidenceClass::RecordedExternalObservation => {
            RECORDED_EXTERNAL_OBSERVATION_LABEL
        }
        super::LegacyEvidenceClass::LiveMandatoryAmd => LIVE_MANDATORY_AMD_LABEL,
        super::LegacyEvidenceClass::LiveVulkanCompute => LIVE_VULKAN_COMPUTE_LABEL,
        super::LegacyEvidenceClass::LiveTtMetalBlackhole => LIVE_TT_METAL_BLACKHOLE_LABEL,
    }
}

pub(super) const EXECUTED_LABEL: &str = "executed";
pub(super) const RECORDED_LABEL: &str = "recorded";
pub(super) const HOST_LABEL: &str = "host";
pub(super) const SOFTWARE_API_LABEL: &str = "software_api";
pub(super) const ARCHITECTURE_SIMULATOR_LABEL: &str = "architecture_simulator";
pub(super) const NATIVE_HARDWARE_LABEL: &str = "native_hardware";
pub(super) const CURRENT_EXECUTION_LABEL: &str = "current_execution";
pub(super) const NATIVE_DEVICE_EXECUTION_LABEL: &str = "native_device_execution";
pub(super) const DEVICE_ACCESS_LABEL: &str = "device_access";
pub(super) const FIRMWARE_BINDING_LABEL: &str = "firmware_binding";
pub(super) const RESET_RECOVERY_LABEL: &str = "reset_recovery";
pub(super) const PORTABILITY_LABEL: &str = "portability";
pub(super) const PERFORMANCE_LABEL: &str = "performance";
pub(super) const RECORDED_EXTERNAL_OBSERVATION_LABEL: &str = "recorded_external_observation";
pub(super) const LIVE_MANDATORY_AMD_LABEL: &str = "live_mandatory_amd";
pub(super) const LIVE_VULKAN_COMPUTE_LABEL: &str = "live_vulkan_compute";
pub(super) const LIVE_TT_METAL_BLACKHOLE_LABEL: &str = "live_tt_metal_blackhole";
