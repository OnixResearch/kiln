/// Panel selection for modular `/cockpit` rendering.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CockpitModules {
    machines: bool,
    slurm: bool,
    cairn: bool,
    work: bool,
    merge_queue: bool,
    finalizers: bool,
    claims: bool,
    apis: bool,
    egglog: bool,
}

impl Default for CockpitModules {
    fn default() -> Self {
        Self::default_enabled()
    }
}

impl CockpitModules {
    /// Default cockpit layout: Machines, Slurm, Cairn, Work, Merge Queue,
    /// Finalizers, Claims, and APIs enabled; Egglog Formal Proof Runner
    /// disabled by default.
    #[must_use]
    pub const fn default_enabled() -> Self {
        Self {
            machines: true,
            slurm: true,
            cairn: true,
            work: true,
            merge_queue: true,
            finalizers: true,
            claims: true,
            apis: true,
            egglog: false,
        }
    }

    const fn none() -> Self {
        Self {
            machines: false,
            slurm: false,
            cairn: false,
            work: false,
            merge_queue: false,
            finalizers: false,
            claims: false,
            apis: false,
            egglog: false,
        }
    }

    /// Parse optional `?modules=machines,claims,egglog` query parameters.
    ///
    /// Parsing is comma-separated, case-insensitive, and bounded. Unknown
    /// module names are safely ignored; an absent, empty, oversized, or
    /// entirely unrecognized `modules` value falls back to
    /// [`Self::default_enabled`].
    #[must_use]
    pub fn from_query(query: Option<&str>) -> Self {
        let Some(raw) = query else {
            return Self::default_enabled();
        };
        let raw = raw.strip_prefix('?').unwrap_or(raw);
        if raw.is_empty() || raw.len() > super::constants::MAX_MODULES_QUERY_BYTES {
            return Self::default_enabled();
        }
        let mut modules_value: Option<String> = None;
        for pair in raw.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (raw_key, raw_val) = pair.split_once('=').unwrap_or((pair, ""));
            let key = super::util::percent_decode(raw_key);
            if key.eq_ignore_ascii_case("modules") {
                modules_value = Some(super::util::percent_decode(raw_val));
            }
        }
        let Some(value) = modules_value else {
            return Self::default_enabled();
        };
        Self::from_csv(&value)
    }

    /// Parse a comma-separated module list (`"slurm,cairn"`), falling back to
    /// [`Self::default_enabled`] when empty, oversized, or unrecognized.
    #[must_use]
    pub fn from_csv(value: &str) -> Self {
        if value.is_empty() || value.len() > super::constants::MAX_MODULES_QUERY_BYTES {
            return Self::default_enabled();
        }
        let mut parsed = Self::none();
        let mut has_match = false;
        for token in value.split(',').take(super::constants::MAX_MODULE_TOKENS) {
            if let Some(module) = super::tabs::CockpitModule::from_name(token) {
                parsed = parsed.with_module(module, true);
                has_match = true;
            }
        }
        if has_match {
            parsed
        } else {
            Self::default_enabled()
        }
    }

    /// Return whether `module` is enabled in this layout.
    #[must_use]
    pub const fn is_enabled(&self, module: super::tabs::CockpitModule) -> bool {
        match module {
            super::tabs::CockpitModule::Machines => self.machines,
            super::tabs::CockpitModule::Slurm => self.slurm,
            super::tabs::CockpitModule::Cairn => self.cairn,
            super::tabs::CockpitModule::Work => self.work,
            super::tabs::CockpitModule::MergeQueue => self.merge_queue,
            super::tabs::CockpitModule::Finalizers => self.finalizers,
            super::tabs::CockpitModule::Claims => self.claims,
            super::tabs::CockpitModule::Apis => self.apis,
            super::tabs::CockpitModule::Egglog => self.egglog,
        }
    }

    /// Return a copy of this layout with [`super::tabs::CockpitModule::Egglog`]
    /// set to `is_enabled`.
    #[must_use]
    pub const fn with_egglog(self, is_enabled: bool) -> Self {
        self.with_module(super::tabs::CockpitModule::Egglog, is_enabled)
    }

    /// Return a copy of this layout with `module` set to `is_enabled`.
    #[must_use]
    pub const fn with_module(
        mut self,
        module: super::tabs::CockpitModule,
        is_enabled: bool,
    ) -> Self {
        match module {
            super::tabs::CockpitModule::Machines => self.machines = is_enabled,
            super::tabs::CockpitModule::Slurm => self.slurm = is_enabled,
            super::tabs::CockpitModule::Cairn => self.cairn = is_enabled,
            super::tabs::CockpitModule::Work => self.work = is_enabled,
            super::tabs::CockpitModule::MergeQueue => self.merge_queue = is_enabled,
            super::tabs::CockpitModule::Finalizers => self.finalizers = is_enabled,
            super::tabs::CockpitModule::Claims => self.claims = is_enabled,
            super::tabs::CockpitModule::Apis => self.apis = is_enabled,
            super::tabs::CockpitModule::Egglog => self.egglog = is_enabled,
        }
        self
    }

    const fn is_empty(&self) -> bool {
        !(self.machines
            || self.slurm
            || self.cairn
            || self.work
            || self.merge_queue
            || self.finalizers
            || self.claims
            || self.apis
            || self.egglog)
    }

    /// Return comma-separated enabled module names when non-default, for form preservation.
    #[must_use]
    pub fn to_csv_if_custom(self) -> Option<String> {
        if self == Self::default_enabled() || self.is_empty() {
            return None;
        }
        let mut names = Vec::with_capacity(super::tabs::CockpitModule::ALL.len());
        for module in super::tabs::CockpitModule::ALL {
            if self.is_enabled(module) {
                names.push(module.as_str());
            }
        }
        Some(names.join(","))
    }

    #[must_use]
    pub fn to_href(self) -> String {
        let route = super::constants::ROUTE;
        match self.to_csv_if_custom() {
            None => route.to_owned(),
            Some(csv) => format!("{route}?modules={csv}"),
        }
    }
}
