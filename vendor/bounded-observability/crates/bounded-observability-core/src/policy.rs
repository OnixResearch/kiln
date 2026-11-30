//! Checked observability profile types.

const ADJACENT_WINDOW_SIZE: usize = 2;

/// Supported profile schema version.
pub const PROFILE_SCHEMA_VERSION: u16 = 1;

/// Allowed field value type.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FieldType {
    /// UTF-8 text.
    Text,
    /// Signed integer.
    Signed,
    /// Unsigned integer.
    Unsigned,
    /// Boolean.
    Boolean,
}

/// Explicit field sensitivity.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Sensitivity {
    /// Public bounded data.
    Public,
    /// Bounded identifier data.
    Identifier,
    /// Secret data that cannot enter a sink.
    Secret,
    /// Potentially unrestricted payload data.
    Payload,
    /// Data forbidden for the selected envelope.
    Forbidden,
}

/// Approved field projection.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Projection {
    /// Keep the checked value.
    Keep,
    /// Remove the value completely.
    Remove,
    /// Keep only byte count and BLAKE3 identity.
    LengthAndIdentity,
    /// Reject the complete envelope.
    Deny,
}

/// Cardinality role for one admitted field.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CardinalityRole {
    /// Field contributes to series identity.
    Series,
    /// Field is bounded metadata outside series identity.
    Metadata,
}

/// One field rule in a closed profile.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FieldRule {
    /// Exact allowed field name.
    pub name: alloc::string::String,
    /// Required value type.
    pub value_type: FieldType,
    /// Explicit sensitivity class.
    pub sensitivity: Sensitivity,
    /// Approved projection.
    pub projection: Projection,
    /// Maximum source value bytes.
    pub max_bytes: u32,
    /// Cardinality role after projection.
    pub cardinality_role: CardinalityRole,
}

/// Deterministic sampling policy.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SamplingRule {
    /// Admit every otherwise valid envelope.
    All,
    /// Admit a deterministic numerator of each denominator.
    Threshold {
        /// Admitted slots.
        numerator: u32,
        /// Total slots. Must be positive.
        denominator: u32,
    },
}

/// New-series behavior at the active-series limit.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SeriesOverflow {
    /// Deny the new series.
    Deny,
    /// Coalesce into a profile-owned overflow series.
    Coalesce,
}

/// Delivery importance class.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObservationClass {
    /// Telemetry can report visible bounded loss.
    BestEffortTelemetry,
    /// Consumer completion requires admitted terminal delivery evidence.
    MandatoryEvidence,
}

/// Explicit envelope and queue-independent admission limits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProfileLimits {
    /// Maximum body name bytes.
    pub max_name_bytes: u32,
    /// Maximum fields per envelope.
    pub max_fields: u32,
    /// Maximum projected envelope bytes.
    pub max_envelope_bytes: u64,
    /// Maximum active series.
    pub max_active_series: u32,
    /// Maximum active-series inventory entries supplied to the core.
    pub max_inventory_entries: u32,
}

/// Versioned closed observability profile.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Profile {
    /// Profile schema version.
    pub schema_version: u16,
    /// Canonical profile identity.
    pub profile_identity: bounded_observability_identity::Identity,
    /// Only allowed envelope kind.
    pub envelope_kind: crate::model::EnvelopeKind,
    /// Closed field rules.
    pub field_rules: alloc::vec::Vec<FieldRule>,
    /// Explicit limits.
    pub limits: ProfileLimits,
    /// Sampling behavior.
    pub sampling: SamplingRule,
    /// Active-series overflow behavior.
    pub series_overflow: SeriesOverflow,
    /// Delivery importance.
    pub observation_class: ObservationClass,
}

/// Profile validation failure.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProfileError {
    /// Profile schema version is unsupported.
    UnsupportedVersion,
    /// One limit is zero or inconsistent.
    InvalidLimit,
    /// A field rule has an empty or oversized name.
    InvalidFieldName,
    /// A field rule has a zero byte bound.
    InvalidFieldBound,
    /// Field rules contain a duplicate name.
    DuplicateField,
    /// Sensitivity and projection are inconsistent.
    InvalidProjection,
    /// Sampling numerator or denominator is invalid.
    InvalidSampling,
    /// Too many field rules were supplied.
    TooManyFields,
}

impl Profile {
    /// Validates all closed-profile invariants.
    ///
    /// # Errors
    ///
    /// Returns [`ProfileError`] when any profile invariant fails.
    pub fn validate(&self) -> Result<(), ProfileError> {
        validate_schema(self.schema_version)?;
        validate_limits(self.limits)?;
        validate_sampling(self.sampling)?;
        validate_field_count(self.field_rules.as_slice(), self.limits.max_fields)?;
        validate_fields(self.field_rules.as_slice(), self.limits.max_name_bytes)
    }

    /// Returns the rule for an exact field name.
    #[must_use]
    pub fn field_rule(&self, name: &str) -> Option<&FieldRule> {
        self.field_rules.iter().find(|rule| rule.name == name)
    }
}

const fn validate_schema(schema_version: u16) -> Result<(), ProfileError> {
    if schema_version == PROFILE_SCHEMA_VERSION {
        Ok(())
    } else {
        Err(ProfileError::UnsupportedVersion)
    }
}

const fn validate_limits(limits: ProfileLimits) -> Result<(), ProfileError> {
    if limits.max_name_bytes == 0 {
        return Err(ProfileError::InvalidLimit);
    }
    if limits.max_fields == 0 {
        return Err(ProfileError::InvalidLimit);
    }
    if limits.max_envelope_bytes == 0 {
        return Err(ProfileError::InvalidLimit);
    }
    if limits.max_active_series == 0 {
        return Err(ProfileError::InvalidLimit);
    }
    if limits.max_inventory_entries < limits.max_active_series {
        return Err(ProfileError::InvalidLimit);
    }
    Ok(())
}

const fn validate_sampling(sampling: SamplingRule) -> Result<(), ProfileError> {
    match sampling {
        SamplingRule::All => Ok(()),
        SamplingRule::Threshold {
            numerator,
            denominator,
        } => {
            if denominator == 0 {
                return Err(ProfileError::InvalidSampling);
            }
            if numerator > denominator {
                return Err(ProfileError::InvalidSampling);
            }
            Ok(())
        }
    }
}

fn validate_field_count(rules: &[FieldRule], max_fields: u32) -> Result<(), ProfileError> {
    let count = u32::try_from(rules.len()).map_err(|_| ProfileError::TooManyFields)?;
    if count > max_fields {
        Err(ProfileError::TooManyFields)
    } else {
        Ok(())
    }
}

fn validate_fields(rules: &[FieldRule], max_name_bytes: u32) -> Result<(), ProfileError> {
    let mut names = rules
        .iter()
        .map(|rule| rule.name.as_str())
        .collect::<alloc::vec::Vec<_>>();
    names.sort_unstable();
    if names
        .windows(ADJACENT_WINDOW_SIZE)
        .any(|pair| pair[0] == pair[1])
    {
        return Err(ProfileError::DuplicateField);
    }
    for rule in rules {
        validate_field(rule, max_name_bytes)?;
    }
    Ok(())
}

fn validate_field(rule: &FieldRule, max_name_bytes: u32) -> Result<(), ProfileError> {
    let name_bytes = u32::try_from(rule.name.len()).map_err(|_| ProfileError::InvalidFieldName)?;
    if rule.name.is_empty() || name_bytes > max_name_bytes {
        return Err(ProfileError::InvalidFieldName);
    }
    if rule.max_bytes == 0 {
        return Err(ProfileError::InvalidFieldBound);
    }
    if projection_is_valid(rule.sensitivity, rule.projection, rule.cardinality_role) {
        Ok(())
    } else {
        Err(ProfileError::InvalidProjection)
    }
}

const fn projection_is_valid(
    sensitivity: Sensitivity,
    projection: Projection,
    role: CardinalityRole,
) -> bool {
    matches!(
        (sensitivity, projection, role),
        (
            Sensitivity::Public | Sensitivity::Identifier,
            Projection::Keep,
            CardinalityRole::Series | CardinalityRole::Metadata
        ) | (
            Sensitivity::Secret,
            Projection::Remove,
            CardinalityRole::Metadata
        ) | (
            Sensitivity::Payload,
            Projection::Remove | Projection::LengthAndIdentity,
            CardinalityRole::Metadata
        ) | (
            Sensitivity::Forbidden,
            Projection::Deny,
            CardinalityRole::Metadata
        )
    )
}
