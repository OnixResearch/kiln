//! Second half of extended MCP operation schemas (projects, cairn, windows, presence, slurm, herdr).

mod compute;
mod delivery;
mod panes;

pub(super) fn all() -> Vec<serde_json::Value> {
    let mut items = Vec::with_capacity(33);
    items.extend(delivery::all());
    items.extend(panes::all());
    items.extend(compute::all());
    items
}
