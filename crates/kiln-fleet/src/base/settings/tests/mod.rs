mod basic;
mod extensions;
mod features;
mod manifest;
mod triggers;

pub(crate) fn document() -> serde_json::Value {
    serde_json::json!({
        "schema": "kiln.fleet.v1",
        "machine": "britton-desktop",
        "listen": ["127.0.0.1:8095", "100.110.43.11:8095"],
        "peers": { "aspen3-1.bison-tailor.ts.net.": "aspen3" },
        "operators": ["britton-desktop"],
        "tailscale": "/run/current-system/sw/bin/tailscale",
        "implementer": { "database": "/var/lib/kiln/implementer.sqlite", "enrollment": "/etc/kiln/enrollment.json" },
        "inventory": "/etc/kiln/fleet-inventory.json",
        "swarm": {
            "enabled": true,
            "executable": "/run/current-system/sw/bin/iroh-news",
            "state_dir": "/var/lib/kiln/swarm",
            "from": "kiln <kiln@swarm.local>"
        },
        "decision_group": "bots.general",
        "capture": {
            "git": "/run/current-system/sw/bin/git",
            "tar": "/run/current-system/sw/bin/tar",
            "export_root": "/var/lib/kiln/exports",
            "verification_profiles": "/etc/kiln/profiles",
            "repositories": { "OnixResearch/kiln": { "authority": "/etc/kiln/authority.json" } },
            "verify_argv": ["/run/current-system/sw/bin/kiln-web-service", "verify-implementation", "--attempt", "{attempt}", "--handoff", "{handoff}"],
            "publish_argv": null
        },
        "policy": { "tick_ms": 15000 },
        "dispatch": { "enabled": true, "kinds": ["omp", "claude"] }
    })
}

pub(super) fn parse(value: &serde_json::Value) -> Result<super::FleetConfig, String> {
    super::FleetConfig::from_json(&serde_json::to_vec(value).map_err(|error| error.to_string())?)
}

pub(super) fn is_refused(edit: impl FnOnce(&mut serde_json::Value)) -> bool {
    let mut value = document();
    edit(&mut value);
    parse(&value).is_err()
}

/// Set `pointer`, inserting the last key into its parent object.
pub(super) fn set(value: &mut serde_json::Value, pointer: &str, replacement: serde_json::Value) {
    let Some((parent, key)) = pointer.rsplit_once('/') else {
        return;
    };
    if let Some(serde_json::Value::Object(object)) = value.pointer_mut(parent) {
        object.insert(key.to_owned(), replacement);
    }
}
