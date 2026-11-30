use alloc::string::String;
use serde::{Deserialize, Serialize};

use crate::monorepo::{finish, update_field};
use crate::types::{ContentId, Diagnostic, ExternalRef};

pub const WORKSPACE_PIN_SCHEMA: &str = "kiln.materialization.workspace-pin.v1";
const OVERLAY_IDENTITY_SCHEMA: &str = "kiln.materialization.overlay.v1";

/// Identity of one attempt's private writable overlay over an input.
pub fn overlay_identity(
    input: &ContentId,
    attempt: &ContentId,
    fence: u64,
) -> Result<ContentId, Diagnostic> {
    input.validate()?;
    attempt.validate()?;
    if fence == 0 {
        return Err(Diagnostic::new(
            "materialization_fence",
            "materialization.fence",
            "an overlay needs a non-zero attempt fence",
        ));
    }
    let mut hasher = blake3::Hasher::new();
    update_field(&mut hasher, "schema", OVERLAY_IDENTITY_SCHEMA.as_bytes());
    update_field(&mut hasher, "input", input.as_str().as_bytes());
    update_field(&mut hasher, "attempt", attempt.as_str().as_bytes());
    update_field(&mut hasher, "fence", &fence.to_le_bytes());
    Ok(finish(hasher))
}

/// Everything one attempt's projected workspace is prepared from: the
/// admitted repository and exact source revision, the projection definition
/// and resolved manifest, the materializer profile, the shared input and this
/// attempt's overlay generation. Dispatch and the retained overlay binding
/// carry the same pin.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspacePin {
    pub schema: String,
    pub repository: ContentId,
    pub source: ExternalRef,
    pub definition: ContentId,
    pub manifest: ContentId,
    pub profile: ContentId,
    pub input: ContentId,
    pub overlay: ContentId,
    pub attempt: ContentId,
    pub fence: u64,
}

impl WorkspacePin {
    /// The pin's identities are well formed and its overlay is the identity
    /// of its input, attempt and fence.
    // r[impl kiln.source.projection.materialization.scenario.pinned]
    pub fn validate(&self) -> Result<(), Diagnostic> {
        for identity in [
            &self.repository,
            &self.definition,
            &self.manifest,
            &self.profile,
        ] {
            identity.validate()?;
        }
        if self.schema != WORKSPACE_PIN_SCHEMA
            || overlay_identity(&self.input, &self.attempt, self.fence)? != self.overlay
        {
            return Err(Diagnostic::new(
                "materialization_pin",
                "materialization.pin",
                "workspace pin schema or overlay generation is inconsistent",
            ));
        }
        Ok(())
    }
}
