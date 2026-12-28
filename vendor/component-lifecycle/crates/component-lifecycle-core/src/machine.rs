//! Generation and episode fenced lifecycle transitions.

/// The public lifecycle phase.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LifecyclePhase {
    /// No activation has started.
    Dormant,
    /// Candidate activation is in progress.
    Activating,
    /// New work can enter.
    Active,
    /// New work is fenced while existing work drains.
    Draining,
    /// Cleanup execution is in progress.
    Cleaning,
    /// Activation, runtime operation, or cleanup failed.
    Failed,
    /// Cleanup completed for this episode.
    Cleaned,
}

#[doc = "component_lifecycle_sealed"]
#[derive(Clone, Debug, Eq, PartialEq)]
enum State {
    Dormant,
    Activating {
        target: crate::selection::TargetView,
        is_drain_requested: bool,
    },
    Active {
        committed: crate::selection::CommittedView,
    },
    Draining {
        committed: crate::selection::CommittedView,
    },
    Cleaning,
    Failed,
    Cleaned,
}

/// An exact lifecycle transition fence.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LifecycleFence {
    /// Exact component generation.
    pub component: crate::manifest::ComponentGeneration,
    /// Exact lifecycle episode.
    pub episode: crate::counter::LifecycleEpisode,
}

/// One deterministic lifecycle machine.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Lifecycle {
    fence: LifecycleFence,
    state: State,
    uses: crate::counter::UsageCount,
}

/// A lifecycle transition failure.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LifecycleError {
    /// The command names another component generation.
    StaleGeneration,
    /// The command names another lifecycle episode.
    StaleEpisode,
    /// The command is invalid in the current phase.
    InvalidPhase(LifecyclePhase),
    /// The committed view differs from the activation target.
    CommittedViewMismatch,
    /// A checked use-count operation failed.
    Usage(crate::counter::ScalarError),
    /// Cleanup cannot start while uses remain.
    UsesRemain(crate::counter::UsageCount),
}

impl Lifecycle {
    /// Creates a dormant lifecycle episode.
    #[must_use]
    pub const fn new(
        component: crate::manifest::ComponentGeneration,
        episode: crate::counter::LifecycleEpisode,
    ) -> Self {
        Self {
            fence: LifecycleFence { component, episode },
            state: State::Dormant,
            uses: crate::counter::UsageCount::zero(),
        }
    }

    /// Returns the exact lifecycle fence.
    #[must_use]
    pub const fn fence(&self) -> &LifecycleFence {
        &self.fence
    }

    /// Returns the public phase.
    #[must_use]
    pub const fn phase(&self) -> LifecyclePhase {
        match self.state {
            State::Dormant => LifecyclePhase::Dormant,
            State::Activating { .. } => LifecyclePhase::Activating,
            State::Active { .. } => LifecyclePhase::Active,
            State::Draining { .. } => LifecyclePhase::Draining,
            State::Cleaning => LifecyclePhase::Cleaning,
            State::Failed => LifecyclePhase::Failed,
            State::Cleaned => LifecyclePhase::Cleaned,
        }
    }

    /// Returns the admitted use count.
    #[must_use]
    pub const fn uses(&self) -> crate::counter::UsageCount {
        self.uses
    }

    /// Returns the committed provider view, when one exists.
    #[must_use]
    pub const fn committed_view(&self) -> Option<&crate::selection::CommittedView> {
        match &self.state {
            State::Active { committed } | State::Draining { committed } => Some(committed),
            State::Dormant
            | State::Activating { .. }
            | State::Cleaning
            | State::Failed
            | State::Cleaned => None,
        }
    }

    pub(crate) fn check_fence(&self, fence: &LifecycleFence) -> Result<(), LifecycleError> {
        if fence.component != self.fence.component {
            return Err(LifecycleError::StaleGeneration);
        }
        if fence.episode != self.fence.episode {
            return Err(LifecycleError::StaleEpisode);
        }
        Ok(())
    }

    /// Starts candidate activation against an exact target view.
    pub fn begin_activation(
        self,
        fence: &LifecycleFence,
        target: crate::selection::TargetView,
    ) -> Result<Self, LifecycleError> {
        self.check_fence(fence)?;
        if self.state != State::Dormant {
            return Err(LifecycleError::InvalidPhase(self.phase()));
        }
        Ok(Self {
            state: State::Activating {
                target,
                is_drain_requested: false,
            },
            ..self
        })
    }

    /// Records a drain request without interrupting in-progress activation.
    pub fn request_drain(self, fence: &LifecycleFence) -> Result<Self, LifecycleError> {
        self.check_fence(fence)?;
        let state = match self.state {
            State::Activating { target, .. } => State::Activating {
                target,
                is_drain_requested: true,
            },
            State::Active { committed } | State::Draining { committed } => {
                State::Draining { committed }
            }
            State::Dormant | State::Cleaning | State::Failed | State::Cleaned => {
                return Err(LifecycleError::InvalidPhase(self.phase()));
            }
        };
        Ok(Self { state, ..self })
    }

    /// Commits a successful activation and preserves transition inertia.
    pub fn activation_succeeded(
        self,
        fence: &LifecycleFence,
        committed: crate::selection::CommittedView,
    ) -> Result<Self, LifecycleError> {
        self.check_fence(fence)?;
        let State::Activating {
            target,
            is_drain_requested,
        } = &self.state
        else {
            return Err(LifecycleError::InvalidPhase(self.phase()));
        };
        if target.snapshot != *committed.snapshot()
            || target.bindings.as_slice() != committed.bindings()
        {
            return Err(LifecycleError::CommittedViewMismatch);
        }
        let state = if *is_drain_requested {
            State::Draining { committed }
        } else {
            State::Active { committed }
        };
        Ok(Self { state, ..self })
    }

    /// Records an activation or runtime failure.
    pub fn fail(self, fence: &LifecycleFence) -> Result<Self, LifecycleError> {
        self.check_fence(fence)?;
        if !matches!(
            self.state,
            State::Activating { .. } | State::Active { .. } | State::Draining { .. }
        ) {
            return Err(LifecycleError::InvalidPhase(self.phase()));
        }
        Ok(Self {
            state: State::Failed,
            ..self
        })
    }

    /// Admits one use only while the component is active.
    pub fn admit_use(self, fence: &LifecycleFence) -> Result<Self, LifecycleError> {
        self.check_fence(fence)?;
        if !matches!(self.state, State::Active { .. }) {
            return Err(LifecycleError::InvalidPhase(self.phase()));
        }
        let uses = self.uses.increment().map_err(LifecycleError::Usage)?;
        Ok(Self { uses, ..self })
    }

    /// Releases one prior admitted use.
    pub fn release_use(self, fence: &LifecycleFence) -> Result<Self, LifecycleError> {
        self.check_fence(fence)?;
        if !matches!(self.state, State::Active { .. } | State::Draining { .. }) {
            return Err(LifecycleError::InvalidPhase(self.phase()));
        }
        let uses = self.uses.decrement().map_err(LifecycleError::Usage)?;
        Ok(Self { uses, ..self })
    }

    /// Starts cleanup after drain completion or failure.
    pub fn begin_cleanup(self, fence: &LifecycleFence) -> Result<Self, LifecycleError> {
        self.check_fence(fence)?;
        if self.uses != crate::counter::UsageCount::zero() {
            return Err(LifecycleError::UsesRemain(self.uses));
        }
        if !matches!(self.state, State::Draining { .. } | State::Failed) {
            return Err(LifecycleError::InvalidPhase(self.phase()));
        }
        Ok(Self {
            state: State::Cleaning,
            ..self
        })
    }

    /// Records successful cleanup for this episode.
    pub fn cleanup_succeeded(self, fence: &LifecycleFence) -> Result<Self, LifecycleError> {
        self.check_fence(fence)?;
        if self.state != State::Cleaning {
            return Err(LifecycleError::InvalidPhase(self.phase()));
        }
        Ok(Self {
            state: State::Cleaned,
            ..self
        })
    }

    /// Records failed cleanup so a shell can retry it explicitly.
    pub fn cleanup_failed(self, fence: &LifecycleFence) -> Result<Self, LifecycleError> {
        self.check_fence(fence)?;
        if self.state != State::Cleaning {
            return Err(LifecycleError::InvalidPhase(self.phase()));
        }
        Ok(Self {
            state: State::Failed,
            ..self
        })
    }
}
