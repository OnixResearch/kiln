/// Individual toggleable panels rendered inside the HTML Steering Cockpit.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum CockpitModule {
    Machines,
    Slurm,
    Cairn,
    Work,
    MergeQueue,
    Finalizers,
    Claims,
    Apis,
    Egglog,
}

impl CockpitModule {
    /// Canonical panel ordering for rendering and pure-HTML toggle links.
    pub const ALL: [Self; 9] = [
        Self::Machines,
        Self::Slurm,
        Self::Cairn,
        Self::Work,
        Self::MergeQueue,
        Self::Finalizers,
        Self::Claims,
        Self::Apis,
        Self::Egglog,
    ];

    /// Lowercase query-parameter identifier for this module.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Machines => "machines",
            Self::Slurm => "slurm",
            Self::Cairn => "cairn",
            Self::Work => "work",
            Self::MergeQueue => "merge_queue",
            Self::Finalizers => "finalizers",
            Self::Claims => "claims",
            Self::Apis => "apis",
            Self::Egglog => "egglog",
        }
    }

    /// Short operator-facing label for the module toggle bar.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Machines => "Machines",
            Self::Slurm => "Slurm",
            Self::Cairn => "Cairn",
            Self::Work => "Work",
            Self::MergeQueue => "Merge Queue",
            Self::Finalizers => "Finalizers",
            Self::Claims => "Claims",
            Self::Apis => "APIs",
            Self::Egglog => "Egglog",
        }
    }

    /// Case-insensitive parser for one module identifier token.
    #[must_use]
    pub fn from_name(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("machines") {
            Some(Self::Machines)
        } else if trimmed.eq_ignore_ascii_case("slurm") {
            Some(Self::Slurm)
        } else if trimmed.eq_ignore_ascii_case("cairn") {
            Some(Self::Cairn)
        } else if trimmed.eq_ignore_ascii_case("work") {
            Some(Self::Work)
        } else if trimmed.eq_ignore_ascii_case("merge_queue") {
            Some(Self::MergeQueue)
        } else if trimmed.eq_ignore_ascii_case("finalizers") {
            Some(Self::Finalizers)
        } else if trimmed.eq_ignore_ascii_case("claims") {
            Some(Self::Claims)
        } else if trimmed.eq_ignore_ascii_case("apis") {
            Some(Self::Apis)
        } else if trimmed.eq_ignore_ascii_case("egglog") {
            Some(Self::Egglog)
        } else {
            None
        }
    }
}
