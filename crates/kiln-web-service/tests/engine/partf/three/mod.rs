use base64::Engine as _;

mod a;
mod b;

fn dirty_manifest(base: &str, content: &[u8]) -> serde_json::Value {
    serde_json::json!({
        "schema": "kiln.dirty-snapshot.v1",
        "project_id": "fixture",
        "reference": "refs/heads/main",
        "base_revision": base,
        "files": [{
            "path": "source.txt",
            "executable": false,
            "body_base64": base64::engine::general_purpose::STANDARD.encode(content),
        }],
    })
}

fn provenance_str<'a>(
    record: &'a serde_json::Value,
    name: &str,
) -> crate::support::TestResult<&'a str> {
    let provenance = crate::support::client::field(record, "provenance")?;
    crate::support::client::str_field(provenance, name)
}
