//! Static MCP resource catalog, dynamic templates, and URI resolution.

mod entries;
mod lookup;

pub(super) fn list() -> serde_json::Value {
    entries::build_static()
}

pub(super) fn templates() -> serde_json::Value {
    entries::build_templates()
}

pub(super) fn resolve(uri: &str) -> Option<super::ResolvedResource> {
    lookup::match_uri(uri)
}
