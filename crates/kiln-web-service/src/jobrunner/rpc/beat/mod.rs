mod daemon;
mod model;
#[cfg(test)]
mod tests;

pub use self::daemon::cli_main;
pub use self::model::{HeartbeatProfile, SlotGuard};

pub(crate) fn acquire_slot(
    profile: &crate::jobrunner::exec::cfg::WorkerProfile,
) -> Result<Option<SlotGuard>, String> {
    model::acquire_slot(profile)
}
