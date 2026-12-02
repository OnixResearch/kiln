//! Guidance projection, per-attempt contracts, transition history, and display.

mod log;
mod seal;
mod view;

pub use log::{
    Currency, HistoricalContract, SelectedWorkHistory, SelectedWorkObservation,
    SelectedWorkSurface, SurfaceObservation,
};
pub use seal::{
    AttemptSnapshotContract, SelectedWorkTransition, TransitionKind, bind_attempt,
    classify_observation,
};
pub use view::{
    BriefState, DisplayCoverage, DisplayObligation, GuidanceAvailability, ObligationBrief,
    ObligationGuidanceProjection, RestrictedSelectedWorkDisplay, guidance_projection,
    restricted_display,
};
