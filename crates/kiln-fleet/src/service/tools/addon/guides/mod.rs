//! Operational MCP prompts and argument completion.

mod body;
mod items;
mod suggest;

pub(super) fn list() -> serde_json::Value {
    items::all()
}

pub(super) fn render(params: &serde_json::Value) -> Result<serde_json::Value, String> {
    body::build(params)
}

pub(super) fn complete_arg(params: &serde_json::Value) -> Result<serde_json::Value, String> {
    suggest::values(params)
}
