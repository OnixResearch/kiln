//! Unit test helpers for guest-move orchestration.

mod access;
mod fixture;
mod integrity;
mod stub;

pub(super) fn id(ch: char) -> kiln_types::ContentId {
    kiln_types::ContentId::from_blake3_hex(ch.to_string().repeat(64))
        .unwrap_or_else(|e| unreachable!("{e:?}"))
}

pub(super) fn profile() -> kiln_fleet_core::guest_move::GuestCompatibilityProfile {
    kiln_fleet_core::guest_move::GuestCompatibilityProfile {
        vmm_version: "v54.0".into(),
        vmm_binary: id('1'),
        kernel: id('2'),
        initrd: id('3'),
        cpu_profile: id('4'),
        memory_backing: id('5'),
        devices: id('6'),
        vcpus: 2,
        memory_mib: 1024,
    }
}

pub(super) fn make_service(dir: &std::path::Path) -> Result<crate::api::Service, String> {
    let enrollment = kiln_impl_core::Enrollment {
        repositories: std::collections::BTreeSet::from(["onixresearch/kiln".to_owned()]),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };
    let enrollment_path = dir.join("enrollment.json");
    std::fs::write(
        &enrollment_path,
        serde_json::to_vec(&enrollment).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let inventory_path = dir.join("inventory.json");
    std::fs::write(&inventory_path, br#"{"machines":[]}"#).map_err(|e| e.to_string())?;
    let db_path = dir.join("implementer.sqlite");
    let config_value = serde_json::json!({
        "schema": "kiln.fleet.v1",
        "machine": "coord",
        "listen": ["127.0.0.1:8095"],
        "peers": { "peer-a.local.": "peer-a" },
        "operators": ["coord"],
        "tailscale": dir.join("tailscale"),
        "implementer": {
            "database": db_path,
            "enrollment": enrollment_path,
        },
        "inventory": inventory_path,
        "swarm": null,
        "capture": null,
        "policy": {},
        "dispatch": { "enabled": false, "kinds": [] },
        "authority_operator": "coord",
    });
    let config: crate::config::FleetConfig =
        serde_json::from_value(config_value).map_err(|e| e.to_string())?;
    crate::api::Service::new(config)
}

pub(super) fn send_route(
    service: &crate::api::Service,
    machine: &str,
    method: &str,
    path: &str,
    body: &[u8],
) -> crate::http::Response {
    service.route(
        machine,
        &crate::http::Request {
            method: method.into(),
            path: path.into(),
            query: None,
            body: body.to_vec(),
            headers: Vec::new(),
            authorization: None,
            if_none_match: None,
        },
        1_000,
    )
}
