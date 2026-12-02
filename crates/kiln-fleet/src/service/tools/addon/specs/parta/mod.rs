//! First half of extended MCP operation schemas (system, queue, placement, merge train).

mod placement;
mod queue;
mod system;

pub(super) fn all() -> Vec<serde_json::Value> {
    let mut items = Vec::with_capacity(50);
    items.extend(system::all());
    items.extend(queue::all());
    items.extend(placement::all());
    items
}
