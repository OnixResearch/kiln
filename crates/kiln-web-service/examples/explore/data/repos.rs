//! Synthetic repository catalog payload and project label rewriter.

fn example_service_entry(now: u64) -> serde_json::Value {
    let service_id = crate::app::hex_id("synthetic-repo-example-service");
    let service_rev = crate::app::hex_id("synthetic-rev-service-v3");
    let rad_rid = "rad:z2wsvXm5S2sJGvuV1k5JHiwi1PbKE";
    let rad_remote = serde_json::json!({
        "provider": "radicle",
        "role": "canonical",
        "url": rad_rid,
        "native_id": rad_rid,
        "normalized_key": format!("radicle:{rad_rid}"),
        "default_ref": "main",
        "observed_revision": service_rev,
        "observed_at_ms": now.saturating_sub(30_000),
        "status": "observed"
    });
    serde_json::json!({
        "identity": service_id,
        "slug": "example-service",
        "label": "Example release service · synthetic",
        "canonical": rad_remote,
        "remotes": [
            rad_remote,
            {
                "provider": "github",
                "role": "mirror",
                "url": "https://github.com/example/service.git",
                "native_id": "example/service",
                "normalized_key": "github:example/service",
                "default_ref": "main",
                "observed_revision": service_rev,
                "observed_at_ms": now.saturating_sub(30_000),
                "status": "observed"
            }
        ],
        "local_copies": [{
            "machine": "example-desktop",
            "path": "/synthetic/workspace/example-service",
            "vcs": "jj",
            "head_commit": service_rev,
            "branch_or_bookmark": "main",
            "dirty": false,
            "ahead": 0,
            "behind": 0,
            "remotes": [rad_rid, "https://github.com/example/service.git"],
            "cairn_count": 2,
            "observed_at_ms": now.saturating_sub(5_000),
            "health": "available",
            "error": null
        }],
        "sync_status": "synced",
        "admission": {
            "catalog_imported": true,
            "ci_configured": true,
            "source_configured": true,
            "fleet_enrolled": true
        },
        "total_cairns": 2,
        "non_claims": ["Synthetic example repository record; no real checkout or Radicle node is contacted."]
    })
}

fn release_service_entry(now: u64) -> serde_json::Value {
    let release_id = crate::app::hex_id("synthetic-repo-release-service");
    let release_rev = crate::app::hex_id("synthetic-rev-release-v3");
    let gh_remote = serde_json::json!({
        "provider": "github",
        "role": "canonical",
        "url": "https://github.com/example/release-service.git",
        "native_id": "example/release-service",
        "normalized_key": "github:example/release-service",
        "default_ref": "main",
        "observed_revision": release_rev,
        "observed_at_ms": now.saturating_sub(45_000),
        "status": "observed"
    });
    serde_json::json!({
        "identity": release_id,
        "slug": "example/release-service",
        "label": "Release service · synthetic CI inputs",
        "canonical": gh_remote,
        "remotes": [gh_remote],
        "local_copies": [
            {
                "machine": "example-desktop",
                "path": "/synthetic/workspace/release-service",
                "vcs": "git",
                "head_commit": release_rev,
                "branch_or_bookmark": "main",
                "dirty": true,
                "ahead": 1,
                "behind": 0,
                "remotes": ["https://github.com/example/release-service.git"],
                "cairn_count": 1,
                "observed_at_ms": now.saturating_sub(5_000),
                "health": "available",
                "error": null
            },
            {
                "machine": "example-worker",
                "path": "/synthetic/worker/release-service",
                "vcs": "git",
                "head_commit": null,
                "branch_or_bookmark": null,
                "dirty": null,
                "ahead": null,
                "behind": null,
                "remotes": [],
                "cairn_count": null,
                "observed_at_ms": now.saturating_sub(5_000),
                "health": "unavailable",
                "error": "Simulated unreachable host"
            }
        ],
        "sync_status": "dirty",
        "admission": {
            "catalog_imported": true,
            "ci_configured": true,
            "source_configured": true,
            "fleet_enrolled": true
        },
        "total_cairns": 1,
        "non_claims": ["Synthetic example repository record; no real checkout or remote is queried."]
    })
}

fn disconnected_cairn_entry(now: u64) -> serde_json::Value {
    let cairn_id = blake3::hash(b"synthetic/disconnected-cairn")
        .to_hex()
        .to_string();
    let cairn_rev = crate::app::hex_id("synthetic-rev-cairn-v1");
    serde_json::json!({
        "identity": cairn_id,
        "slug": "synthetic/disconnected-cairn",
        "label": "Disconnected Cairn workspace · synthetic",
        "canonical": null,
        "remotes": [],
        "local_copies": [{
            "machine": "example-desktop",
            "path": "/synthetic/workspace/disconnected-cairn",
            "vcs": "jj",
            "head_commit": cairn_rev,
            "branch_or_bookmark": "main",
            "dirty": false,
            "ahead": 0,
            "behind": 0,
            "remotes": [],
            "cairn_count": 4,
            "observed_at_ms": now.saturating_sub(10_000),
            "health": "available",
            "error": null
        }],
        "sync_status": "local_only",
        "admission": {
            "catalog_imported": false,
            "ci_configured": false,
            "source_configured": false,
            "fleet_enrolled": true
        },
        "total_cairns": 4,
        "non_claims": ["Synthetic local-only Cairn checkout; no external remote is declared."]
    })
}

pub(crate) fn catalog_json(now: u64) -> serde_json::Value {
    serde_json::json!({
        "synthetic": true,
        "schema": crate::data::REPOSITORIES_SCHEMA,
        "generated_at_ms": now,
        "repositories": [
            example_service_entry(now),
            release_service_entry(now),
            disconnected_cairn_entry(now),
        ],
        "hosts": [
            {
                "machine": "example-desktop",
                "health": "available",
                "copy_count": 3,
                "dirty_count": 1,
                "cairn_count": 7,
                "error": null,
                "observed_at_ms": now.saturating_sub(5_000)
            },
            {
                "machine": "example-worker",
                "health": "unavailable",
                "copy_count": 1,
                "dirty_count": 0,
                "cairn_count": 0,
                "error": "Simulated unreachable host",
                "observed_at_ms": now.saturating_sub(5_000)
            }
        ],
        "summary": {
            "total": 3,
            "synced": 1,
            "diverged": 0,
            "dirty": 1,
            "unknown": 0,
            "local_only": 1,
            "total_local_copies": 4,
            "total_cairns": 7
        },
        "sources": {
            "catalog": {"configured": true, "available": true, "count": 2, "error": null},
            "local_scan": {"configured": true, "available": true, "count": 3, "roots": ["/synthetic/workspace"], "error": null},
            "fleet": {"configured": true, "available": true, "count": 4, "error": null}
        },
        "bounded": true,
        "truncated": false,
        "non_claims": [
            "Synthetic example catalog; registration does not grant CI workflow execution or Fleet agent dispatch.",
            "Observed remotes and local copies are simulated snapshots and do not probe real upstreams.",
            "Radicle RIDs are recorded as read-only synthetic declarations; no Radicle command is run."
        ]
    })
}

pub(crate) fn digest(now: u64) -> String {
    let bytes = serde_json::to_vec(&catalog_json(now)).unwrap_or_else(|_| Vec::new());
    blake3::hash(&bytes).to_hex().to_string()
}

fn rewrite_row(row: &mut serde_json::Value) {
    if let Some(obj) = row.as_object_mut()
        && obj.contains_key("repository")
    {
        obj.insert(
            "repository".into(),
            serde_json::json!(crate::data::SYNTHETIC_PROJECT_REPOSITORY_LABEL),
        );
    }
}

pub(crate) fn rewrite_project_labels(value: &mut serde_json::Value) {
    if let Some(available) = value
        .get_mut("available")
        .and_then(serde_json::Value::as_array_mut)
    {
        for row in available {
            rewrite_row(row);
        }
    }
    if let Some(enrolled) = value
        .get_mut("enrolled")
        .and_then(serde_json::Value::as_array_mut)
    {
        for row in enrolled {
            rewrite_row(row);
        }
    }
    rewrite_row(value);
}
