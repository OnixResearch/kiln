fn read_cairn_version(database: &std::path::Path) -> Option<String> {
    let connection = rusqlite::Connection::open_with_flags(
        database,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    if connection.pragma_update(None, "query_only", true).is_err() {
        return None;
    }
    let table_sum = |table: &str| -> i64 {
        let is_present: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
                rusqlite::params![table],
                |row| row.get(0),
            )
            .unwrap_or(false);
        if !is_present {
            return 0;
        }
        connection
            .query_row(
                &format!("SELECT COALESCE(SUM(version), 0) FROM {table}"),
                [],
                |row| row.get(0),
            )
            .unwrap_or(0)
    };
    Some(format!(
        "{}:{}:{}",
        table_sum("implementation_state"),
        table_sum("implementation_campaign"),
        table_sum("implementation_campaign_continuation")
    ))
}

enum FleetFetch {
    Unchanged,
    Updated(super::model::CachedFleetData),
    Unavailable,
}

fn fetch_fleet_snapshot_fast(
    client: &crate::fleet::Client,
    version: &str,
) -> Option<super::model::CachedFleetData> {
    let snap_reply = client.call("GET", "/v1/snapshot", None).ok()?;
    if !(200..300).contains(&snap_reply.status) {
        return None;
    }
    let snap_val = serde_json::from_slice::<serde_json::Value>(&snap_reply.body).ok()?;
    let claims = snap_val.get("claims")?;
    let decisions = snap_val.get("decisions")?;
    let attempts = snap_val.get("attempts")?;
    let claims_bytes = serde_json::to_vec(claims).ok()?;
    let decisions_bytes = serde_json::to_vec(decisions).ok()?;
    let attempts_bytes = serde_json::to_vec(attempts).ok()?;
    let snap_version = snap_val
        .get("version")
        .and_then(serde_json::Value::as_str)
        .map_or_else(|| version.to_owned(), str::to_owned);
    Some(super::model::CachedFleetData {
        available: true,
        version: Some(snap_version),
        snapshot_bytes: Some(std::sync::Arc::new(snap_reply.body)),
        claims_bytes: Some(std::sync::Arc::new(claims_bytes)),
        decisions_bytes: Some(std::sync::Arc::new(decisions_bytes)),
        attempts_bytes: Some(std::sync::Arc::new(attempts_bytes)),
    })
}

fn fetch_fleet_snapshot_legacy(client: &crate::fleet::Client, version: String) -> FleetFetch {
    let fetch_reply = |path: &str| -> Option<Vec<u8>> {
        let reply = client.call("GET", path, None).ok()?;
        (200..300).contains(&reply.status).then_some(reply.body)
    };
    let Some(health_bytes) = fetch_reply("/v1/health") else {
        return FleetFetch::Unavailable;
    };
    let Some(claims_bytes) =
        fetch_reply("/v1/claims?include=foreign,expired").or_else(|| fetch_reply("/v1/claims"))
    else {
        return FleetFetch::Unavailable;
    };
    let Some(work_bytes) = fetch_reply("/v1/work") else {
        return FleetFetch::Unavailable;
    };
    let Some(attempts_bytes) = fetch_reply("/v1/attempts") else {
        return FleetFetch::Unavailable;
    };
    let Some(decisions_bytes) = fetch_reply("/v1/decisions") else {
        return FleetFetch::Unavailable;
    };
    let machines_bytes = fetch_reply("/v1/machines");
    let parse = |bytes: &[u8]| serde_json::from_slice::<serde_json::Value>(bytes).ok();
    let (Some(health), Some(claims), Some(work), Some(attempts), Some(decisions)) = (
        parse(&health_bytes),
        parse(&claims_bytes),
        parse(&work_bytes),
        parse(&attempts_bytes),
        parse(&decisions_bytes),
    ) else {
        return FleetFetch::Unavailable;
    };
    let machines = machines_bytes.as_deref().and_then(parse);
    let mut snapshot = serde_json::json!({
        "version": version,
        "health": health,
        "claims": claims,
        "work": work,
        "attempts": attempts,
        "decisions": decisions,
    });
    if let (Some(machines), Some(obj)) = (machines, snapshot.as_object_mut()) {
        obj.insert("machines".into(), machines);
    }
    let Ok(snapshot_bytes) = serde_json::to_vec(&snapshot) else {
        return FleetFetch::Unavailable;
    };
    FleetFetch::Updated(super::model::CachedFleetData {
        available: true,
        version: Some(version),
        snapshot_bytes: Some(std::sync::Arc::new(snapshot_bytes)),
        claims_bytes: Some(std::sync::Arc::new(claims_bytes)),
        decisions_bytes: Some(std::sync::Arc::new(decisions_bytes)),
        attempts_bytes: Some(std::sync::Arc::new(attempts_bytes)),
    })
}

fn fetch_fleet_once(client: &crate::fleet::Client, last_version: Option<&str>) -> FleetFetch {
    let Ok(version_reply) = client.call("GET", "/v1/version", None) else {
        return FleetFetch::Unavailable;
    };
    if !(200..300).contains(&version_reply.status) {
        return FleetFetch::Unavailable;
    }
    let Ok(version_val) = serde_json::from_slice::<serde_json::Value>(&version_reply.body) else {
        return FleetFetch::Unavailable;
    };
    let Some(version) = version_val
        .get("version")
        .and_then(serde_json::Value::as_str)
        .filter(|value| {
            value.len() == 64
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
        .map(str::to_owned)
    else {
        return FleetFetch::Unavailable;
    };
    if last_version == Some(version.as_str()) {
        return FleetFetch::Unchanged;
    }
    if let Some(cached) = fetch_fleet_snapshot_fast(client, &version) {
        return FleetFetch::Updated(cached);
    }
    fetch_fleet_snapshot_legacy(client, version)
}

fn sync_ci_channel(
    hub: &super::fanout::EventHub,
    engine: &std::sync::Mutex<crate::engine::Engine>,
) -> (bool, Vec<crate::engine::model::RunView>, Vec<String>) {
    let last_ci = match hub.state.lock() {
        Ok(state) => Some((state.ci_version, state.ci_snapshot.is_some())),
        Err(_) => None,
    };
    let (ci_version, ci_runs, ci_repos, ci_json) = if let Ok(guard) = engine.lock() {
        let ver = guard.state_version();
        let is_snapshot_stale =
            last_ci.is_none_or(|(last_ver, has_snap)| !has_snap || ver != last_ver);
        let snapshot_json = if is_snapshot_stale {
            guard.live_snapshot_json().ok().map(|(_, bytes)| bytes)
        } else {
            None
        };
        (
            Some(ver),
            guard.attention_runs(),
            guard.project_repositories(),
            snapshot_json,
        )
    } else {
        (None, Vec::new(), Vec::new(), None)
    };
    let is_changed = match (ci_version, ci_json) {
        (Some(ver), Some(bytes)) => hub.publish_ci(ver, bytes),
        _ => false,
    };
    (is_changed, ci_runs, ci_repos)
}

fn sync_fleet_channel(hub: &super::fanout::EventHub, fleet: Option<&crate::fleet::Client>) -> bool {
    let Some(client) = fleet else {
        return false;
    };
    let last_fleet_version = hub.state.lock().ok().and_then(|state| {
        state
            .fleet
            .as_ref()
            .filter(|f| f.available)
            .and_then(|f| f.version.clone())
    });
    match fetch_fleet_once(client, last_fleet_version.as_deref()) {
        FleetFetch::Unchanged => false,
        FleetFetch::Updated(cached) => hub.publish_fleet_available(cached),
        FleetFetch::Unavailable => hub.publish_fleet_unavailable(),
    }
}

pub(crate) fn watcher_step(
    hub: &super::fanout::EventHub,
    engine: &std::sync::Mutex<crate::engine::Engine>,
    fleet: Option<&crate::fleet::Client>,
    implementation_work: Option<&std::path::Path>,
) {
    let (mut has_changed, ci_runs, ci_repos) = sync_ci_channel(hub, engine);
    if sync_fleet_channel(hub, fleet) {
        has_changed = true;
    }
    if let Some(db) = implementation_work
        && let Some(cairn_ver) = read_cairn_version(db)
    {
        let payload = serde_json::json!({
            "invalidated": true,
            "version": cairn_ver,
        })
        .to_string()
        .into_bytes();
        if hub.publish_cairn(cairn_ver, payload) {
            has_changed = true;
        }
    }
    let needs_attention = has_changed
        || hub
            .state
            .lock()
            .is_ok_and(|state| state.attention_event.is_none());
    if needs_attention && let Ok(now_ms) = crate::engine::host_time_ms() {
        let fleet_cached = hub.cached_fleet_attention();
        if let Some((digest, payload)) = crate::server::inv::attention_summary_for_event(
            now_ms,
            ci_runs,
            ci_repos,
            implementation_work,
            fleet_cached.as_ref(),
        ) {
            hub.publish_attention(digest, payload);
        }
    }
}

pub(crate) struct WatcherParams<'a> {
    pub(crate) hub: &'a super::fanout::EventHub,
    pub(crate) engine: &'a std::sync::Mutex<crate::engine::Engine>,
    pub(crate) fleet: Option<&'a crate::fleet::Client>,
    pub(crate) implementation_work: Option<&'a std::path::Path>,
    pub(crate) stop: &'a std::sync::atomic::AtomicBool,
    pub(crate) tick: std::time::Duration,
}

pub(crate) fn run_coordinator_watcher(params: WatcherParams<'_>) {
    while !params.stop.load(std::sync::atomic::Ordering::Acquire) {
        watcher_step(
            params.hub,
            params.engine,
            params.fleet,
            params.implementation_work,
        );
        if params.stop.load(std::sync::atomic::Ordering::Acquire) {
            break;
        }
        let Ok(mut state) = params.hub.state.lock() else {
            break;
        };
        if !state.watcher_wakeup {
            let (guard, _) = params
                .hub
                .watcher_cv
                .wait_timeout(state, params.tick)
                .unwrap_or_else(|e| e.into_inner());
            state = guard;
        }
        state.watcher_wakeup = false;
    }
}
