mod db;
mod ops;
mod spec;
mod tally;
#[cfg(test)]
mod tests;
mod view;

pub use spec::WorkerStatusProfile;

pub(crate) struct Store {
    profile: WorkerStatusProfile,
    connection: rusqlite::Connection,
}
