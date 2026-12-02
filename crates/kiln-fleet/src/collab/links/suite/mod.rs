//! Unit tests for `collab::links`.

mod cases;

fn principal(
    name: &str,
    role: kiln_fleet_core::tokens::TokenRole,
) -> kiln_fleet_core::multi_user::PrincipalIdentity {
    kiln_fleet_core::multi_user::PrincipalIdentity {
        machine: "britton-desktop".to_owned(),
        user_login: Some(name.to_owned()),
        token_id: Some(format!("tok-{name}")),
        role,
        allowed_repos: vec!["*".to_owned()],
    }
}

fn sample_config(
    dir: &std::path::Path,
    user_conns: serde_json::Value,
) -> Result<crate::config::FleetConfig, String> {
    let doc = serde_json::json!({
        "schema": "kiln.fleet.v1",
        "machine": "britton-desktop",
        "listen": ["127.0.0.1:8095"],
        "peers": { "aspen3.tail.ts.net": "aspen3" },
        "operators": ["britton-desktop"],
        "tailscale": "/usr/bin/tailscale",
        "implementer": {
            "database": dir.join("impl.db"),
            "enrollment": dir.join("enrollment.json"),
        },
        "inventory": dir.join("inventory.json"),
        "dispatch": { "enabled": false, "kinds": [] },
        "user_hc_connections": user_conns,
    });
    let bytes = serde_json::to_vec(&doc).map_err(|err| err.to_string())?;
    crate::config::FleetConfig::from_json(&bytes)
}
