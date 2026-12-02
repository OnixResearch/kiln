const MAX_PROFILE_BYTES: usize = 1_048_576;
const MAX_CONTRACT_BYTES: usize = 4 * 1_048_576;
const MAX_GRANTS: usize = 128;
const MAX_GRANT_CAMPAIGNS: usize = 64;
const MAX_REVIEW_ROLES: usize = 32;
const MAX_ROLE_BYTES: usize = 128;
const MAX_PRINCIPAL_BYTES: usize = 256;
const MAX_DEFINITIONS: usize = 64;

const fn empty_definitions() -> Vec<Definition> {
    Vec::new()
}

const fn empty_review_roles() -> Vec<String> {
    Vec::new()
}

const fn no_expiry() -> Option<u64> {
    None
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Profile {
    pub schema: String,
    pub campaign_database: std::path::PathBuf,
    pub grants: Vec<Grant>,
    #[serde(default = "empty_definitions")]
    pub definitions: Vec<Definition>,
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Grant {
    pub principal: String,
    pub campaigns: Vec<String>,
    pub commands: Vec<kiln_implementer::campaign::OperatorCommandKind>,
    #[serde(default = "empty_review_roles")]
    pub review_roles: Vec<String>,
    /// The grant admits nothing at or after this host time.
    #[serde(default = "no_expiry")]
    pub not_after_ms: Option<u64>,
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Definition {
    pub contract: std::path::PathBuf,
    pub delivery_route: crate::implementation_campaign::NativeDeliveryRoute,
}

fn valid_principal(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_PRINCIPAL_BYTES
        && !value.chars().any(|c| c.is_control() || c.is_whitespace())
        && !value.contains('*')
}

pub(super) fn valid_campaign_id(value: &str) -> bool {
    !value.trim().is_empty()
        && value.len() <= kiln_core::implementation::campaign::MAX_ID_BYTES
        && !value.chars().any(char::is_control)
}

fn valid_role(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_ROLE_BYTES
        && !value.chars().any(|c| c.is_control() || c.is_whitespace())
        && !value.contains('*')
}

fn unique<'a, T: Ord + 'a>(values: impl IntoIterator<Item = &'a T>) -> bool {
    let mut seen = std::collections::BTreeSet::new();
    values.into_iter().all(|value| seen.insert(value))
}

impl Profile {
    pub(super) fn admit(&self) -> Result<(), &'static str> {
        let is_grants_valid = (1..=MAX_GRANTS).contains(&self.grants.len())
            && unique(self.grants.iter().map(|grant| &grant.principal))
            && self.grants.iter().all(|grant| {
                valid_principal(&grant.principal)
                    && (1..=MAX_GRANT_CAMPAIGNS).contains(&grant.campaigns.len())
                    && grant.campaigns.iter().all(|id| valid_campaign_id(id))
                    && unique(&grant.campaigns)
                    && !grant.commands.is_empty()
                    && unique(&grant.commands)
                    && grant.review_roles.len() <= MAX_REVIEW_ROLES
                    && grant.review_roles.iter().all(|role| valid_role(role))
                    && unique(&grant.review_roles)
            });
        let is_definitions_valid = self.definitions.len() <= MAX_DEFINITIONS
            && self
                .definitions
                .iter()
                .all(|definition| crate::cfgmodel::absolute(&definition.contract))
            && unique(
                self.definitions
                    .iter()
                    .map(|definition| &definition.contract),
            );
        if self.schema != super::PROFILE_SCHEMA
            || !crate::cfgmodel::absolute(&self.campaign_database)
            || !is_grants_valid
            || !is_definitions_valid
        {
            return Err("campaign control profile rejected");
        }
        Ok(())
    }

    pub(super) fn load(path: &std::path::Path) -> Result<Self, &'static str> {
        let bytes = crate::worker::files::regular(path, MAX_PROFILE_BYTES, false)
            .map_err(|_| "campaign control profile unavailable or unsafe")?;
        let profile: Self =
            serde_json::from_slice(&bytes).map_err(|_| "campaign control profile malformed")?;
        profile.admit()?;
        Ok(profile)
    }

    /// The caller's grant, if it is still current.
    pub(super) fn grant(&self, principal: &str, now_ms: u64) -> Option<&Grant> {
        self.grants.iter().find(|grant| {
            grant.principal == principal && grant.not_after_ms.is_none_or(|limit| now_ms < limit)
        })
    }
}

impl Grant {
    pub(super) fn permits(
        &self,
        campaign_id: &str,
        command: kiln_implementer::campaign::OperatorCommandKind,
    ) -> bool {
        self.campaigns.iter().any(|id| id == campaign_id) && self.commands.contains(&command)
    }

    /// A required review needs one of the member's review roles; a member that
    /// declares none admits any principal granted the command.
    pub(super) fn in_audience(&self, required_reviews: &[String]) -> bool {
        required_reviews.is_empty()
            || required_reviews
                .iter()
                .any(|role| self.review_roles.contains(role))
    }
}

/// One frozen definition read for this request.
pub(super) struct LoadedDefinition {
    pub(super) contract: kiln_core::implementation::campaign::CampaignContract,
    pub(super) route: crate::implementation_campaign::NativeDeliveryRoute,
    pub(super) identity: kiln_core::types::ContentId,
}

impl LoadedDefinition {
    pub(super) fn unsupported_goal(&self) -> bool {
        self.contract.members.iter().any(|member| {
            !crate::implementation_campaign::route_supports_goal(self.route, member.goal)
        })
    }
}

pub(super) fn read_definitions(profile: &Profile) -> Result<Vec<LoadedDefinition>, &'static str> {
    let mut campaign_ids = std::collections::BTreeSet::new();
    profile
        .definitions
        .iter()
        .map(|definition| {
            let bytes =
                crate::worker::files::regular(&definition.contract, MAX_CONTRACT_BYTES, false)
                    .map_err(|_| "campaign definition unavailable or unsafe")?;
            let contract: kiln_core::implementation::campaign::CampaignContract =
                serde_json::from_slice(&bytes).map_err(|_| "campaign definition malformed")?;
            let identity = contract
                .identity()
                .map_err(|_| "campaign definition invalid")?;
            if !campaign_ids.insert(contract.campaign_id.clone()) {
                return Err("campaign definitions repeat a campaign ID");
            }
            Ok(LoadedDefinition {
                contract,
                route: definition.delivery_route,
                identity,
            })
        })
        .collect()
}

pub(super) fn same_database(
    control: &std::path::Path,
    observation: &std::path::Path,
) -> Result<(), String> {
    let control = std::fs::canonicalize(control)
        .map_err(|_| "campaign control database unavailable".to_owned())?;
    let observation = std::fs::canonicalize(observation)
        .map_err(|_| "displayed campaign database unavailable".to_owned())?;
    if control != observation {
        return Err(
            "campaign control database differs from the --implementation-work database".into(),
        );
    }
    Ok(())
}
