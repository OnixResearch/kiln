//! Pure `#![no_std]` fail-closed Rising-Tide rollout pre-flight gate (`no_std + alloc`).
//!
//! Evaluates an Aspen-backed slice of [`RisingTideReceiptSummary`] observations against a
//! [`RolloutRisingTidePolicy`] before fleet canary promotion begins.
//!
//! # Anti-Substitution Contract
//!
//! - `loopback_unit` and `cassette_replay` NEVER satisfy `deterministic_chaoscontrol_vm`,
//!   `fresh_physical_host`, or `cross_host_live` — even when `allow_hardware_break_glass` is set.
//! - Each required [`VerificationClass`] must be proven by a valid, fresh-generation, `pass`
//!   receipt of that exact class with explicit non-empty `non_claims`.
//! - `not-applicable` and `fail` verdicts NEVER pass.
//! - Empty or malformed `non_claims` are ALWAYS denied.
//! - Stale or mismatched `generation_blake3` receipts are ALWAYS denied.
//! - `allow_hardware_break_glass` may waive an *absent* `fresh_physical_host` receipt ONLY when
//!   a valid, fresh `deterministic_chaoscontrol_vm` receipt passed and no receipt in the slice
//!   failed, was `not-applicable`, was stale, or omitted `non_claims`.

#![forbid(unsafe_code)]

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use crate::support::{bounded_line, bounded_token};

/// Canonical lowercase hex length for BLAKE3 digests (32 bytes = 64 hex chars).
pub const BLAKE3_HEX_LEN: usize = 64;
/// Maximum number of required verification classes accepted in one policy.
pub const MAX_REQUIRED_VERIFICATION_CLASSES: usize = 16;
/// Maximum number of Aspen-backed receipts accepted in one gate evaluation.
pub const MAX_RISING_TIDE_RECEIPTS: usize = 256;
/// Maximum number of `non_claims` entries permitted per receipt.
pub const MAX_RECEIPT_NON_CLAIMS: usize = 64;
/// Maximum UTF-8 byte length for each `non_claims` line.
pub const MAX_NON_CLAIM_BYTES: usize = 256;
/// Maximum UTF-8 byte length for optional host tokens.
pub const MAX_RECEIPT_HOST_BYTES: usize = 128;
/// Maximum UTF-8 byte length for optional Aspen URI lines.
pub const MAX_ASPEN_URI_BYTES: usize = 256;

/// Canonical Preserves packed v2 identity scheme bound to Kamacite domain types.
pub const KAMACITE_PRESERVES_IDENTITY_SCHEME_V2: &str = "kamacite-preserves-packed-canonical-v2";

/// Returns `true` iff `value` is a canonical lowercase 64-character hex BLAKE3 digest.
pub use kiln_types::is_valid_lowercase_blake3_hex as is_canonical_blake3_hex;

const fn is_forbidden_unicode_format_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'..='\u{1160}'
            | '\u{17B4}'..='\u{17B5}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF9}'..='\u{FFFB}'
    )
}

fn hash_preserves_v2_tag_and_json<T: serde::Serialize>(type_tag: &str, value: &T) -> String {
    let mut hasher = blake3::Hasher::new();
    let push_len_bytes = |h: &mut blake3::Hasher, bytes: &[u8]| {
        let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        h.update(&len.to_be_bytes());
        h.update(bytes);
    };
    push_len_bytes(
        &mut hasher,
        KAMACITE_PRESERVES_IDENTITY_SCHEME_V2.as_bytes(),
    );
    push_len_bytes(&mut hasher, type_tag.as_bytes());
    let encoded = serde_json::to_vec(value).unwrap_or_default();
    push_len_bytes(&mut hasher, &encoded);
    alloc::string::ToString::to_string(&hasher.finalize().to_hex())
}

/// Rising-Tide verification evidence classes with strict anti-substitution semantics.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum VerificationClass {
    LoopbackUnit,
    CassetteReplay,
    DeterministicChaoscontrolVm,
    FreshPhysicalHost,
    CrossHostLive,
}

impl VerificationClass {
    /// Canonical wire string for this verification class.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LoopbackUnit => "loopback_unit",
            Self::CassetteReplay => "cassette_replay",
            Self::DeterministicChaoscontrolVm => "deterministic_chaoscontrol_vm",
            Self::FreshPhysicalHost => "fresh_physical_host",
            Self::CrossHostLive => "cross_host_live",
        }
    }

    /// True for local/synthetic evidence classes that can never substitute for VM, physical-host,
    /// or cross-host live proofs.
    #[must_use]
    pub const fn is_synthetic_tier(self) -> bool {
        match self {
            Self::LoopbackUnit | Self::CassetteReplay => true,
            Self::DeterministicChaoscontrolVm | Self::FreshPhysicalHost | Self::CrossHostLive => {
                false
            }
        }
    }

    /// True for strong execution classes (`deterministic_chaoscontrol_vm`, `fresh_physical_host`,
    /// `cross_host_live`).
    #[must_use]
    pub const fn is_live_or_vm_tier(self) -> bool {
        !self.is_synthetic_tier()
    }

    /// Deterministic lowercase 64-hex BLAKE3 identity under
    /// [`KAMACITE_PRESERVES_IDENTITY_SCHEME_V2`].
    #[must_use]
    pub fn canonical_preserves_v2_blake3(self) -> String {
        hash_preserves_v2_tag_and_json("kiln.rising_tide_gate.VerificationClass", &self)
    }
}

impl fmt::Display for VerificationClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Verdict recorded on an Aspen-backed Rising-Tide receipt.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum ReceiptVerdict {
    Pass,
    Fail,
    #[serde(alias = "not_applicable")]
    NotApplicable,
}

impl ReceiptVerdict {
    /// Canonical wire string for this receipt verdict.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::NotApplicable => "not-applicable",
        }
    }

    /// Deterministic lowercase 64-hex BLAKE3 identity under
    /// [`KAMACITE_PRESERVES_IDENTITY_SCHEME_V2`].
    #[must_use]
    pub fn canonical_preserves_v2_blake3(self) -> String {
        hash_preserves_v2_tag_and_json("kiln.rising_tide_gate.ReceiptVerdict", &self)
    }
}

impl fmt::Display for ReceiptVerdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Aspen-backed verification receipt summary evaluated by [`RisingTideRolloutGate`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RisingTideReceiptSummary {
    pub receipt_blake3: String,
    pub generation_blake3: String,
    pub verification_class: VerificationClass,
    pub verdict: ReceiptVerdict,
    #[serde(default = "crate::support::vec")]
    pub non_claims: Vec<String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub host: Option<String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub aspen_uri: Option<String>,
}

impl RisingTideReceiptSummary {
    /// Deterministic lowercase 64-hex BLAKE3 identity under
    /// [`KAMACITE_PRESERVES_IDENTITY_SCHEME_V2`].
    #[must_use]
    pub fn canonical_preserves_v2_blake3(&self) -> String {
        hash_preserves_v2_tag_and_json("kiln.rising_tide_gate.RisingTideReceiptSummary", self)
    }
}

/// Fail-closed policy governing pre-flight Rising-Tide verification requirements for a rollout.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RolloutRisingTidePolicy {
    pub required_classes: Vec<VerificationClass>,
    pub expected_generation_blake3: String,
    #[serde(default = "crate::support::false_flag")]
    pub allow_hardware_break_glass: bool,
}

impl RolloutRisingTidePolicy {
    /// Standard production fleet rollout policy requiring deterministic ChaosControl VM,
    /// fresh physical host, and cross-host live proofs with hardware break-glass disabled.
    #[must_use]
    pub fn standard_fleet(expected_generation_blake3: String) -> Self {
        Self {
            required_classes: alloc::vec![
                VerificationClass::DeterministicChaoscontrolVm,
                VerificationClass::FreshPhysicalHost,
                VerificationClass::CrossHostLive,
            ],
            expected_generation_blake3,
            allow_hardware_break_glass: false,
        }
    }

    /// Deterministic lowercase 64-hex BLAKE3 identity under
    /// [`KAMACITE_PRESERVES_IDENTITY_SCHEME_V2`].
    #[must_use]
    pub fn canonical_preserves_v2_blake3(&self) -> String {
        hash_preserves_v2_tag_and_json("kiln.rising_tide_gate.RolloutRisingTidePolicy", self)
    }
}

/// Structured diagnostic explaining why [`RisingTideRolloutGate`] denied promotion.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum RisingTideGateDenialReason {
    InvalidPolicy {
        field: String,
        detail: String,
    },
    InvalidReceipt {
        receipt_blake3: String,
        field: String,
        detail: String,
    },
    NotApplicableVerdict {
        receipt_blake3: String,
        verification_class: VerificationClass,
    },
    FailedReceipt {
        receipt_blake3: String,
        verification_class: VerificationClass,
    },
    EmptyNonClaims {
        receipt_blake3: String,
        verification_class: VerificationClass,
    },
    StaleGeneration {
        receipt_blake3: String,
        expected_generation_blake3: String,
        observed_generation_blake3: String,
    },
    SubstitutionRejected {
        required: VerificationClass,
        observed_non_substitutable: Vec<VerificationClass>,
    },
    MissingRequiredClass {
        required: VerificationClass,
    },
}

impl fmt::Display for RisingTideGateDenialReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPolicy { field, detail } => {
                write!(f, "invalid rising-tide policy `{field}`: {detail}")
            }
            Self::InvalidReceipt {
                receipt_blake3,
                field,
                detail,
            } => write!(
                f,
                "invalid rising-tide receipt `{receipt_blake3}` field `{field}`: {detail}"
            ),
            Self::NotApplicableVerdict {
                receipt_blake3,
                verification_class,
            } => write!(
                f,
                "receipt `{receipt_blake3}` ({verification_class}) has forbidden `not-applicable` verdict"
            ),
            Self::FailedReceipt {
                receipt_blake3,
                verification_class,
            } => write!(
                f,
                "receipt `{receipt_blake3}` ({verification_class}) recorded `fail` verdict"
            ),
            Self::EmptyNonClaims {
                receipt_blake3,
                verification_class,
            } => write!(
                f,
                "receipt `{receipt_blake3}` ({verification_class}) omitted required non_claims"
            ),
            Self::StaleGeneration {
                receipt_blake3,
                expected_generation_blake3,
                observed_generation_blake3,
            } => write!(
                f,
                "receipt `{receipt_blake3}` is stale (expected generation `{expected_generation_blake3}`, observed `{observed_generation_blake3}`)"
            ),
            Self::SubstitutionRejected {
                required,
                observed_non_substitutable,
            } => {
                let classes: Vec<&'static str> = observed_non_substitutable
                    .iter()
                    .map(|class| class.as_str())
                    .collect();
                write!(
                    f,
                    "required verification class `{required}` cannot be satisfied by non-substitutable classes [{}]",
                    classes.join(", ")
                )
            }
            Self::MissingRequiredClass { required } => {
                write!(f, "missing required verification class `{required}`")
            }
        }
    }
}

/// Pure fail-closed verdict returned by [`RisingTideRolloutGate::evaluate`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case", deny_unknown_fields)]
pub enum RisingTideGateDecision {
    Allow,
    Deny {
        reasons: Vec<RisingTideGateDenialReason>,
    },
}

impl RisingTideGateDecision {
    /// True iff the pre-flight Rising-Tide gate explicitly allowed rollout promotion.
    #[must_use]
    pub const fn is_allowed(&self) -> bool {
        match self {
            Self::Allow => true,
            Self::Deny { .. } => false,
        }
    }

    /// True iff the pre-flight Rising-Tide gate denied rollout promotion.
    #[must_use]
    pub const fn is_denied(&self) -> bool {
        !self.is_allowed()
    }

    /// Structured denial reasons (empty when allowed).
    #[must_use]
    pub fn reasons(&self) -> &[RisingTideGateDenialReason] {
        match self {
            Self::Allow => &[],
            Self::Deny { reasons } => reasons.as_slice(),
        }
    }

    /// Concise human-readable verdict summary.
    #[must_use]
    pub fn summary(&self) -> String {
        match self {
            Self::Allow => String::from("rising-tide rollout gate allowed"),
            Self::Deny { reasons } => {
                let joined: Vec<String> = reasons.iter().map(|r| format!("{r}")).collect();
                format!("rising-tide rollout gate denied: {}", joined.join("; "))
            }
        }
    }

    /// Deterministic lowercase 64-hex BLAKE3 identity under
    /// [`KAMACITE_PRESERVES_IDENTITY_SCHEME_V2`].
    #[must_use]
    pub fn canonical_preserves_v2_blake3(&self) -> String {
        hash_preserves_v2_tag_and_json("kiln.rising_tide_gate.RisingTideGateDecision", self)
    }
}

/// Pure fail-closed pre-flight Rising-Tide rollout gate bound to a [`RolloutRisingTidePolicy`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RisingTideRolloutGate {
    policy: RolloutRisingTidePolicy,
}

impl RisingTideRolloutGate {
    /// Construct a new [`RisingTideRolloutGate`] for `policy`.
    #[must_use]
    pub const fn new(policy: RolloutRisingTidePolicy) -> Self {
        Self { policy }
    }

    /// Borrow the underlying [`RolloutRisingTidePolicy`].
    #[must_use]
    pub const fn policy(&self) -> &RolloutRisingTidePolicy {
        &self.policy
    }

    /// Deterministically evaluate an Aspen-backed slice of [`RisingTideReceiptSummary`]
    /// against this gate's policy fail-closed.
    #[must_use]
    pub fn evaluate(&self, receipts: &[RisingTideReceiptSummary]) -> RisingTideGateDecision {
        evaluate_rising_tide_rollout_gate(receipts, &self.policy)
    }
}

fn validate_policy(
    policy: &RolloutRisingTidePolicy,
    reasons: &mut Vec<RisingTideGateDenialReason>,
) -> bool {
    let mut expected_gen_valid = true;
    if policy.required_classes.is_empty() {
        reasons.push(RisingTideGateDenialReason::InvalidPolicy {
            field: String::from("required_classes"),
            detail: String::from("required_classes must not be empty"),
        });
    } else if policy.required_classes.len() > MAX_REQUIRED_VERIFICATION_CLASSES {
        reasons.push(RisingTideGateDenialReason::InvalidPolicy {
            field: String::from("required_classes"),
            detail: format!("required_classes exceeds cap ({MAX_REQUIRED_VERIFICATION_CLASSES})"),
        });
    }
    if kiln_types::Blake3Hex::new(&policy.expected_generation_blake3).is_err() {
        expected_gen_valid = false;
        reasons.push(RisingTideGateDenialReason::InvalidPolicy {
            field: String::from("expected_generation_blake3"),
            detail: String::from(
                "expected_generation_blake3 must be canonical lowercase 64-hex BLAKE3",
            ),
        });
    }
    expected_gen_valid
}

fn validate_and_index_receipt(
    receipt: &RisingTideReceiptSummary,
    policy: &RolloutRisingTidePolicy,
    expected_gen_valid: bool,
    seen_digests: &mut BTreeSet<String>,
    reasons: &mut Vec<RisingTideGateDenialReason>,
) -> Option<VerificationClass> {
    let mut receipt_valid = true;

    if kiln_types::Blake3Hex::new(&receipt.receipt_blake3).is_err() {
        receipt_valid = false;
        reasons.push(RisingTideGateDenialReason::InvalidReceipt {
            receipt_blake3: receipt.receipt_blake3.clone(),
            field: String::from("receipt_blake3"),
            detail: String::from("receipt_blake3 must be canonical lowercase 64-hex BLAKE3"),
        });
    } else if !seen_digests.insert(receipt.receipt_blake3.clone()) {
        receipt_valid = false;
        reasons.push(RisingTideGateDenialReason::InvalidReceipt {
            receipt_blake3: receipt.receipt_blake3.clone(),
            field: String::from("receipt_blake3"),
            detail: String::from("duplicate receipt_blake3 in candidate receipt slice"),
        });
    }

    if kiln_types::Blake3Hex::new(&receipt.generation_blake3).is_err() {
        receipt_valid = false;
        reasons.push(RisingTideGateDenialReason::InvalidReceipt {
            receipt_blake3: receipt.receipt_blake3.clone(),
            field: String::from("generation_blake3"),
            detail: String::from("generation_blake3 must be canonical lowercase 64-hex BLAKE3"),
        });
    } else if expected_gen_valid && receipt.generation_blake3 != policy.expected_generation_blake3 {
        receipt_valid = false;
        reasons.push(RisingTideGateDenialReason::StaleGeneration {
            receipt_blake3: receipt.receipt_blake3.clone(),
            expected_generation_blake3: policy.expected_generation_blake3.clone(),
            observed_generation_blake3: receipt.generation_blake3.clone(),
        });
    }

    if let Some(host) = receipt.host.as_deref()
        && (!bounded_token(host, MAX_RECEIPT_HOST_BYTES)
            || host.starts_with('-')
            || host.chars().any(is_forbidden_unicode_format_char))
    {
        receipt_valid = false;
        reasons.push(RisingTideGateDenialReason::InvalidReceipt {
            receipt_blake3: receipt.receipt_blake3.clone(),
            field: String::from("host"),
            detail: String::from("host must be a non-empty bounded ASCII token"),
        });
    }

    if let Some(uri) = receipt.aspen_uri.as_deref()
        && (!bounded_line(uri, MAX_ASPEN_URI_BYTES)
            || uri.chars().any(is_forbidden_unicode_format_char))
    {
        receipt_valid = false;
        reasons.push(RisingTideGateDenialReason::InvalidReceipt {
            receipt_blake3: receipt.receipt_blake3.clone(),
            field: String::from("aspen_uri"),
            detail: String::from("aspen_uri must be a non-empty bounded single-line string"),
        });
    }

    if receipt.non_claims.is_empty() {
        receipt_valid = false;
        reasons.push(RisingTideGateDenialReason::EmptyNonClaims {
            receipt_blake3: receipt.receipt_blake3.clone(),
            verification_class: receipt.verification_class,
        });
    } else if receipt.non_claims.len() > MAX_RECEIPT_NON_CLAIMS {
        receipt_valid = false;
        reasons.push(RisingTideGateDenialReason::InvalidReceipt {
            receipt_blake3: receipt.receipt_blake3.clone(),
            field: String::from("non_claims"),
            detail: format!("non_claims exceeds cap ({MAX_RECEIPT_NON_CLAIMS})"),
        });
    } else if receipt.non_claims.iter().any(|line| {
        !bounded_line(line, MAX_NON_CLAIM_BYTES)
            || line.chars().any(is_forbidden_unicode_format_char)
    }) {
        receipt_valid = false;
        reasons.push(RisingTideGateDenialReason::InvalidReceipt {
            receipt_blake3: receipt.receipt_blake3.clone(),
            field: String::from("non_claims"),
            detail: String::from(
                "every non_claims entry must be a non-empty single-line bounded string",
            ),
        });
    }

    match receipt.verdict {
        ReceiptVerdict::Pass => receipt_valid.then_some(receipt.verification_class),
        ReceiptVerdict::Fail => {
            reasons.push(RisingTideGateDenialReason::FailedReceipt {
                receipt_blake3: receipt.receipt_blake3.clone(),
                verification_class: receipt.verification_class,
            });
            None
        }
        ReceiptVerdict::NotApplicable => {
            reasons.push(RisingTideGateDenialReason::NotApplicableVerdict {
                receipt_blake3: receipt.receipt_blake3.clone(),
                verification_class: receipt.verification_class,
            });
            None
        }
    }
}

/// Deterministically evaluate an Aspen-backed slice of [`RisingTideReceiptSummary`]
/// against `policy` fail-closed.
#[must_use]
pub fn evaluate_rising_tide_rollout_gate(
    receipts: &[RisingTideReceiptSummary],
    policy: &RolloutRisingTidePolicy,
) -> RisingTideGateDecision {
    let mut reasons: Vec<RisingTideGateDenialReason> = Vec::new();
    let expected_gen_valid = validate_policy(policy, &mut reasons);

    if receipts.len() > MAX_RISING_TIDE_RECEIPTS {
        reasons.push(RisingTideGateDenialReason::InvalidReceipt {
            receipt_blake3: String::from("slice"),
            field: String::from("receipts"),
            detail: format!("receipt count exceeds cap ({MAX_RISING_TIDE_RECEIPTS})"),
        });
        return RisingTideGateDecision::Deny { reasons };
    }

    let mut seen_digests: BTreeSet<String> = BTreeSet::new();
    let mut satisfied_classes: BTreeSet<VerificationClass> = BTreeSet::new();
    for receipt in receipts {
        if let Some(class) = validate_and_index_receipt(
            receipt,
            policy,
            expected_gen_valid,
            &mut seen_digests,
            &mut reasons,
        ) {
            let _inserted = satisfied_classes.insert(class);
        }
    }

    let synthetic_satisfied: Vec<VerificationClass> = satisfied_classes
        .iter()
        .copied()
        .filter(|class| class.is_synthetic_tier())
        .collect();

    let mut checked_required: BTreeSet<VerificationClass> = BTreeSet::new();
    for &required in &policy.required_classes {
        if !checked_required.insert(required) {
            continue;
        }
        if satisfied_classes.contains(&required) {
            continue;
        }
        let waived_by_hardware_break_glass = required == VerificationClass::FreshPhysicalHost
            && policy.allow_hardware_break_glass
            && satisfied_classes.contains(&VerificationClass::DeterministicChaoscontrolVm);
        if waived_by_hardware_break_glass {
            continue;
        }

        if required.is_live_or_vm_tier() && !synthetic_satisfied.is_empty() {
            reasons.push(RisingTideGateDenialReason::SubstitutionRejected {
                required,
                observed_non_substitutable: synthetic_satisfied.clone(),
            });
        } else {
            reasons.push(RisingTideGateDenialReason::MissingRequiredClass { required });
        }
    }

    if reasons.is_empty() {
        RisingTideGateDecision::Allow
    } else {
        RisingTideGateDecision::Deny { reasons }
    }
}

#[cfg(test)]
mod tests {
    use alloc::format;
    use alloc::string::String;
    use alloc::vec;

    use super::{
        ReceiptVerdict, RisingTideGateDecision, RisingTideGateDenialReason,
        RisingTideReceiptSummary, RisingTideRolloutGate, RolloutRisingTidePolicy,
        VerificationClass, evaluate_rising_tide_rollout_gate,
    };

    fn hex64(ch: char) -> String {
        core::iter::repeat_n(ch, 64).collect()
    }

    fn valid_receipt(
        digest_char: char,
        gen_char: char,
        class: VerificationClass,
    ) -> RisingTideReceiptSummary {
        RisingTideReceiptSummary {
            receipt_blake3: hex64(digest_char),
            generation_blake3: hex64(gen_char),
            verification_class: class,
            verdict: ReceiptVerdict::Pass,
            non_claims: vec![String::from(
                "Scoped strictly to this verification class; does not substitute for unrun tiers.",
            )],
            host: Some(String::from("aspen2")),
            aspen_uri: Some(String::from("aspen://receipts/wave/sample.json")),
        }
    }

    #[test]
    fn allows_when_all_required_classes_pass_for_expected_generation_with_non_claims() {
        let policy = RolloutRisingTidePolicy::standard_fleet(hex64('a'));
        let receipts = vec![
            valid_receipt('1', 'a', VerificationClass::LoopbackUnit),
            valid_receipt('2', 'a', VerificationClass::DeterministicChaoscontrolVm),
            valid_receipt('3', 'a', VerificationClass::FreshPhysicalHost),
            valid_receipt('4', 'a', VerificationClass::CrossHostLive),
        ];
        let gate = RisingTideRolloutGate::new(policy);
        assert_eq!(gate.evaluate(&receipts), RisingTideGateDecision::Allow);
    }

    #[test]
    fn anti_substitution_forbids_loopback_and_cassette_for_vm_host_and_cross_host() {
        let receipts = vec![
            valid_receipt('1', 'a', VerificationClass::LoopbackUnit),
            valid_receipt('2', 'a', VerificationClass::CassetteReplay),
        ];

        for required in [
            VerificationClass::DeterministicChaoscontrolVm,
            VerificationClass::FreshPhysicalHost,
            VerificationClass::CrossHostLive,
        ] {
            let policy = RolloutRisingTidePolicy {
                required_classes: vec![required],
                expected_generation_blake3: hex64('a'),
                allow_hardware_break_glass: false,
            };
            let decision = evaluate_rising_tide_rollout_gate(&receipts, &policy);
            assert!(
                decision.is_denied(),
                "synthetic must not satisfy {required}"
            );
            assert!(decision.reasons().contains(
                &RisingTideGateDenialReason::SubstitutionRejected {
                    required,
                    observed_non_substitutable: vec![
                        VerificationClass::LoopbackUnit,
                        VerificationClass::CassetteReplay,
                    ],
                }
            ));
        }
    }

    #[test]
    fn not_applicable_and_fail_verdicts_never_pass() {
        let policy = RolloutRisingTidePolicy {
            required_classes: vec![VerificationClass::CrossHostLive],
            expected_generation_blake3: hex64('a'),
            allow_hardware_break_glass: false,
        };

        let mut na_receipt = valid_receipt('1', 'a', VerificationClass::CrossHostLive);
        na_receipt.verdict = ReceiptVerdict::NotApplicable;
        let na_decision = evaluate_rising_tide_rollout_gate(&[na_receipt], &policy);
        assert!(na_decision.is_denied());
        assert!(na_decision.reasons().contains(
            &RisingTideGateDenialReason::NotApplicableVerdict {
                receipt_blake3: hex64('1'),
                verification_class: VerificationClass::CrossHostLive,
            }
        ));

        let mut fail_receipt = valid_receipt('2', 'a', VerificationClass::CrossHostLive);
        fail_receipt.verdict = ReceiptVerdict::Fail;
        let fail_decision = evaluate_rising_tide_rollout_gate(&[fail_receipt], &policy);
        assert!(fail_decision.is_denied());
        assert!(
            fail_decision
                .reasons()
                .contains(&RisingTideGateDenialReason::FailedReceipt {
                    receipt_blake3: hex64('2'),
                    verification_class: VerificationClass::CrossHostLive,
                })
        );
    }

    #[test]
    fn empty_non_claims_and_stale_generation_are_always_denied() {
        let policy = RolloutRisingTidePolicy {
            required_classes: vec![VerificationClass::FreshPhysicalHost],
            expected_generation_blake3: hex64('a'),
            allow_hardware_break_glass: false,
        };

        let mut empty_nc = valid_receipt('1', 'a', VerificationClass::FreshPhysicalHost);
        empty_nc.non_claims.clear();
        let nc_decision = evaluate_rising_tide_rollout_gate(&[empty_nc], &policy);
        assert!(nc_decision.is_denied());
        assert!(
            nc_decision
                .reasons()
                .contains(&RisingTideGateDenialReason::EmptyNonClaims {
                    receipt_blake3: hex64('1'),
                    verification_class: VerificationClass::FreshPhysicalHost,
                })
        );

        let stale = valid_receipt('2', 'b', VerificationClass::FreshPhysicalHost);
        let stale_decision = evaluate_rising_tide_rollout_gate(&[stale], &policy);
        assert!(stale_decision.is_denied());
        assert!(
            stale_decision
                .reasons()
                .contains(&RisingTideGateDenialReason::StaleGeneration {
                    receipt_blake3: hex64('2'),
                    expected_generation_blake3: hex64('a'),
                    observed_generation_blake3: hex64('b'),
                })
        );
    }

    #[test]
    fn hardware_break_glass_waives_absent_physical_host_only_with_chaoscontrol_vm_proof() {
        let mut policy = RolloutRisingTidePolicy::standard_fleet(hex64('a'));
        let vm_and_live = vec![
            valid_receipt('1', 'a', VerificationClass::DeterministicChaoscontrolVm),
            valid_receipt('2', 'a', VerificationClass::CrossHostLive),
        ];

        // Denied when allow_hardware_break_glass is false.
        let strict_decision = evaluate_rising_tide_rollout_gate(&vm_and_live, &policy);
        assert!(strict_decision.is_denied());
        assert!(strict_decision.reasons().contains(
            &RisingTideGateDenialReason::MissingRequiredClass {
                required: VerificationClass::FreshPhysicalHost,
            }
        ));

        // Allowed when allow_hardware_break_glass is true AND DeterministicChaoscontrolVm + CrossHostLive passed.
        policy.allow_hardware_break_glass = true;
        assert_eq!(
            evaluate_rising_tide_rollout_gate(&vm_and_live, &policy),
            RisingTideGateDecision::Allow
        );

        // Still denied under break-glass if only synthetic classes are present.
        let synthetic_only = vec![
            valid_receipt('3', 'a', VerificationClass::LoopbackUnit),
            valid_receipt('4', 'a', VerificationClass::CassetteReplay),
        ];
        assert!(evaluate_rising_tide_rollout_gate(&synthetic_only, &policy).is_denied());

        // Still denied under break-glass if an explicit not-applicable physical-host receipt is present.
        let mut na_host = valid_receipt('5', 'a', VerificationClass::FreshPhysicalHost);
        na_host.verdict = ReceiptVerdict::NotApplicable;
        let poisoned = vec![
            valid_receipt('1', 'a', VerificationClass::DeterministicChaoscontrolVm),
            valid_receipt('2', 'a', VerificationClass::CrossHostLive),
            na_host,
        ];
        assert!(evaluate_rising_tide_rollout_gate(&poisoned, &policy).is_denied());

        // Still denied under break-glass if CrossHostLive is missing.
        let vm_only = vec![valid_receipt(
            '1',
            'a',
            VerificationClass::DeterministicChaoscontrolVm,
        )];
        let vm_only_decision = evaluate_rising_tide_rollout_gate(&vm_only, &policy);
        assert!(vm_only_decision.is_denied());
        assert!(vm_only_decision.reasons().contains(
            &RisingTideGateDenialReason::MissingRequiredClass {
                required: VerificationClass::CrossHostLive,
            }
        ));
    }

    #[test]
    fn json_roundtrip_enforces_kebab_case_not_applicable_and_denies_unknown_fields()
    -> Result<(), serde_json::Error> {
        let json = format!(
            r#"{{
                "receipt_blake3": "{}",
                "generation_blake3": "{}",
                "verification_class": "cross_host_live",
                "verdict": "not-applicable",
                "non_claims": ["read-only probe"]
            }}"#,
            hex64('c'),
            hex64('d')
        );
        let parsed: RisingTideReceiptSummary = serde_json::from_str(&json)?;
        assert_eq!(parsed.verdict, ReceiptVerdict::NotApplicable);
        assert_eq!(parsed.verification_class, VerificationClass::CrossHostLive);

        let unknown = format!(
            r#"{{
                "receipt_blake3": "{}",
                "generation_blake3": "{}",
                "verification_class": "cross_host_live",
                "verdict": "pass",
                "non_claims": ["read-only probe"],
                "bogus": true
            }}"#,
            hex64('c'),
            hex64('d')
        );
        assert!(serde_json::from_str::<RisingTideReceiptSummary>(&unknown).is_err());
        Ok(())
    }

    #[test]
    fn rejects_uppercase_hex_unicode_format_chars_and_computes_preserves_v2_identity() {
        let policy = RolloutRisingTidePolicy {
            required_classes: vec![VerificationClass::CrossHostLive],
            expected_generation_blake3: hex64('a'),
            allow_hardware_break_glass: false,
        };
        let mut upper = valid_receipt('1', 'a', VerificationClass::CrossHostLive);
        upper.receipt_blake3 = hex64('A');
        assert!(evaluate_rising_tide_rollout_gate(&[upper], &policy).is_denied());

        let mut zwsp_nc = valid_receipt('2', 'a', VerificationClass::CrossHostLive);
        zwsp_nc.non_claims = vec![String::from("Scoped\u{200B}only")];
        assert!(evaluate_rising_tide_rollout_gate(&[zwsp_nc], &policy).is_denied());

        let mut flag_host = valid_receipt('3', 'a', VerificationClass::CrossHostLive);
        flag_host.host = Some(String::from("--evil-host"));
        assert!(evaluate_rising_tide_rollout_gate(&[flag_host], &policy).is_denied());

        let r = valid_receipt('4', 'a', VerificationClass::CrossHostLive);
        let d1 = r.canonical_preserves_v2_blake3();
        let d2 = r.canonical_preserves_v2_blake3();
        assert_eq!(d1, d2);
        assert!(kiln_types::Blake3Hex::new(&d1).is_ok());
        assert_ne!(
            VerificationClass::LoopbackUnit.canonical_preserves_v2_blake3(),
            VerificationClass::CrossHostLive.canonical_preserves_v2_blake3()
        );
        assert_ne!(
            ReceiptVerdict::Pass.canonical_preserves_v2_blake3(),
            ReceiptVerdict::Fail.canonical_preserves_v2_blake3()
        );
        assert!(kiln_types::Blake3Hex::new(policy.canonical_preserves_v2_blake3()).is_ok());
        assert!(
            kiln_types::Blake3Hex::new(
                RisingTideGateDecision::Allow.canonical_preserves_v2_blake3()
            )
            .is_ok()
        );
    }
}
