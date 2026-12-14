//! Unit tests for CLI payload building, authorship validation, and cursor queries.

mod coercion;
mod contribute;
mod pagination;
mod shadow_status;
mod worker_daemon;

pub(super) fn option_map(
    pairs: &[(&'static str, &[&str])],
) -> std::collections::BTreeMap<&'static str, Vec<String>> {
    pairs
        .iter()
        .map(|(key, values)| (*key, values.iter().map(|v| (*v).to_owned()).collect()))
        .collect()
}
