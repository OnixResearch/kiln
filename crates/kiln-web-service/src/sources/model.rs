//! Data models and policy validation for local source views.

fn default_none<T>() -> Option<T> {
    None
}

#[derive(Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct SourcePolicy {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub path: std::path::PathBuf,
    #[serde(default = "default_none")]
    pub channel: Option<String>,
    #[serde(default = "default_none")]
    pub executable: Option<std::path::PathBuf>,
}

#[derive(Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub schema: String,
    pub sources: Vec<SourcePolicy>,
}

impl Profile {
    // r[impl kiln.dashboard.source.authority]
    pub fn admit(&self) -> Result<(), String> {
        if self.schema != "kiln.web-sources.v1" || self.sources.len() > super::MAX_SOURCES {
            return Err("source policy schema or repository bound rejected".into());
        }
        let mut ids = std::collections::BTreeSet::new();
        let mut paths = std::collections::BTreeSet::new();
        for source in &self.sources {
            if !crate::profile::identifier(&source.id)
                || source.id.len() > super::MAX_ID_BYTES
                || source.label.is_empty()
                || source.label.len() > super::MAX_ID_BYTES
                || source.label.chars().any(char::is_control)
                || !super::KINDS.contains(&source.kind.as_str())
                || !crate::cfgmodel::absolute(&source.path)
                || !ids.insert(&source.id)
                || !paths.insert(&source.path)
            {
                return Err("source repository policy rejected".into());
            }
            admit_kind_fields(source)?;
        }
        Ok(())
    }

    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        let bytes = crate::worker::files::regular(path, super::MAX_POLICY_BYTES, false)
            .map_err(|_| "source policy unavailable or unsafe")?;
        let profile: Self =
            serde_json::from_slice(&bytes).map_err(|_| "source policy malformed")?;
        profile.admit()?;
        Ok(profile)
    }
}

fn admit_kind_fields(source: &SourcePolicy) -> Result<(), String> {
    match source.kind.as_str() {
        "pijul" => {
            let channel = source.channel.as_deref().unwrap_or("");
            if !crate::profile::identifier(channel) || channel.len() > super::MAX_ID_BYTES {
                return Err("Pijul source requires a bounded channel name".into());
            }
            if source
                .executable
                .as_deref()
                .is_some_and(|path| !crate::cfgmodel::absolute(path))
            {
                return Err("Pijul executable must be an absolute path".into());
            }
            Ok(())
        }
        _ if source.channel.is_some() || source.executable.is_some() => {
            Err("Git and Jujutsu sources take no channel or executable".into())
        }
        _ => Ok(()),
    }
}

/// Whether a [`super::Browser`] runs in local unrestricted mode or enforces
/// capability-restricted projection views (`SourceAuthority` + `AudienceView`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BrowserMode {
    LocalUnrestricted,
    RestrictedProjection,
}

/// Pure projection facts and currentness for one source repository under
/// restricted projection mode.
#[derive(Debug)]
pub struct RestrictedSourceRepo<'a> {
    pub policy_id: &'a str,
    pub admitted: &'a kiln_review_core::projection::AdmittedRepository,
    pub definition: &'a kiln_review_core::projection::AdmittedDefinition,
    pub facts: &'a kiln_review_core::projection::ProjectionFacts,
    pub current: &'a kiln_review_core::projection::authority::SourceCurrentness,
}

/// Caller-supplied `SourceAuthority`, credential/signer, repository projections,
/// handle key, and wall clock for restricted source browsing.
pub struct RestrictedSourceAccess<'a> {
    pub authority: &'a mut dyn kiln_review_core::projection::authority::SourceAuthority,
    pub profile: crate::worker::source_auth::RequestProfile<'a>,
    pub repos: &'a [RestrictedSourceRepo<'a>],
    pub handle_key: &'a kiln_review_core::projection::disclosure::HandleKey,
    pub now_unix_s: u64,
}

impl std::fmt::Debug for RestrictedSourceAccess<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RestrictedSourceAccess")
            .field("repos", &self.repos.len())
            .field("now_unix_s", &self.now_unix_s)
            .finish_non_exhaustive()
    }
}
