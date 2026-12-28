//! Diagnostic text of Campaign refusals: the stable name as lowercase words and the context the
//! refusal carries.

impl super::CampaignError {
    /// The identities the refusal names, each after its label; absent context is `None`.
    const fn identities(&self) -> [(&'static str, Option<crate::identity::Id>); 2] {
        if let Self::StaleState { current, presented } = self {
            return [
                (": current state ", *current),
                (", presented state ", *presented),
            ];
        }
        if let Self::MissingCandidate { candidate_id }
        | Self::MissingGuidance { candidate_id }
        | Self::UnbriefedCandidate { candidate_id } = self
        {
            return [(": candidate ", *candidate_id), ("", None)];
        }
        if let Self::MissingSelection { selection_id } = self {
            return [(": selection ", *selection_id), ("", None)];
        }
        if let Self::MissingParentMoment { moment_id } = self {
            return [(": parent moment ", *moment_id), ("", None)];
        }
        [("", None), ("", None)]
    }
}

// r[impl campaign.errors.standard]
// r[impl campaign.advisory.review.refusals]
impl core::fmt::Display for super::CampaignError {
    /// Writes the stable name as lowercase words followed by the refusal's context, for example
    /// `bound exceeded: max_candidate_batch`.
    #[cfg_attr(
        dylint_lib = "octet",
        allow(
            tigerstyle::mutating_input_in_pure,
            reason = "ERROR owns diagnostic text; core::fmt::Display fixes the formatter sink, and formatting mutates no Campaign value"
        )
    )]
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        for (index, character) in self.name().char_indices() {
            if character.is_ascii_uppercase() && index > 0 {
                core::fmt::Write::write_char(formatter, ' ')?;
            }
            core::fmt::Write::write_char(formatter, character.to_ascii_lowercase())?;
        }
        if let Self::BoundExceeded { bound } = self {
            return write!(formatter, ": {bound}");
        }
        if let Self::UngrantedAdvice { action } | Self::AdviceLimitExceeded { action } = self {
            return write!(formatter, ": {action}");
        }
        for (label, identity) in self.identities() {
            if let Some(identity) = identity {
                write!(formatter, "{label}{identity}")?;
            }
        }
        Ok(())
    }
}
