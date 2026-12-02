//! Fleet claim scope value types and canonical formatting.

/// Path text naming a whole repository.
pub const WHOLE_REPOSITORY_PATH: &str = ".";
/// Path text naming a whole machine.
pub const WHOLE_MACHINE_PATH: &str = "system";

/// What a claim scope is about.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FleetTarget {
    /// `owner/name`, stored lowercase.
    Repository(alloc::string::String),
    /// A machine label, `[a-z0-9][a-z0-9-]*`.
    Machine(alloc::string::String),
}

/// The part of a target a scope covers.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScopePath {
    /// `.` for a repository or `system` for a machine.
    Whole,
    /// A normalized repository-relative path, a unit name or an absolute
    /// machine path.
    Path(alloc::string::String),
}

/// One parsed, normalized claim scope.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FleetScope {
    pub target: FleetTarget,
    pub path: ScopePath,
}

impl FleetScope {
    /// Canonical target text: the lowercase repository or the machine label.
    #[must_use]
    pub fn target_text(&self) -> &str {
        match &self.target {
            FleetTarget::Repository(value) | FleetTarget::Machine(value) => value,
        }
    }

    /// Canonical path text; `.` or `system` for a whole target.
    #[must_use]
    pub fn path_text(&self) -> &str {
        match (&self.path, &self.target) {
            (ScopePath::Path(path), _) => path,
            (ScopePath::Whole, FleetTarget::Repository(_)) => WHOLE_REPOSITORY_PATH,
            (ScopePath::Whole, FleetTarget::Machine(_)) => WHOLE_MACHINE_PATH,
        }
    }

    /// Canonical `<target> <path>` text.
    #[must_use]
    pub fn text(&self) -> alloc::string::String {
        alloc::format!("{} {}", self.target_text(), self.path_text())
    }

    /// True when this scope covers the entire repository (`.`) or machine (`system`).
    #[must_use]
    pub fn is_whole(&self) -> bool {
        self.path == ScopePath::Whole
    }

    /// True when this scope covers an entire machine (`<machine> system`).
    #[must_use]
    pub fn is_whole_machine(&self) -> bool {
        matches!(self.target, FleetTarget::Machine(_)) && self.path == ScopePath::Whole
    }

    /// True when this scope covers an entire repository (`<owner>/<repo> .`).
    #[must_use]
    pub fn is_whole_repo(&self) -> bool {
        matches!(self.target, FleetTarget::Repository(_)) && self.path == ScopePath::Whole
    }

    /// Revalidate a scope that may have arrived through serde: it must be the
    /// exact normalized form [`super::parse_scope`] produces.
    ///
    /// # Errors
    /// Returns a `fleet_scope` diagnostic when the scope is not canonical.
    pub fn validate(&self) -> crate::types::CoreResult<()> {
        if super::codec::parse_scope(self.target_text(), self.path_text())? != *self {
            return Err(crate::types::Diagnostic::new(
                "fleet_scope",
                "scope",
                "fleet scope is not in its canonical form",
            ));
        }
        Ok(())
    }
}

/// Swarm claim verbs.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimVerb {
    Claim,
    Release,
}

impl ClaimVerb {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Claim => "CLAIM",
            Self::Release => "RELEASE",
        }
    }
}
