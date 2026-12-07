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
    let head_rv = snap_val.get("head_rv").and_then(serde_json::Value::as_u64);
    Some(super::model::CachedFleetData {
        available: true,
        version: Some(snap_version),
        head_rv,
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
        head_rv: None,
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

/// CI-derived inputs of the attention summary, valid for one engine state version.
#[derive(Default)]
struct CiInputs {
    version: Option<u64>,
    runs: Vec<crate::engine::model::RunView>,
    repos: Vec<String>,
}

/// Publish the engine's immutable live snapshot when its version moved.
///
/// `announced` is the engine's latest committed version read from the commit
/// channel without the engine mutex: when it equals the version already
/// published and cached in `inputs`, nothing changed and the engine is not
/// locked at all. Otherwise one lock takes the shared snapshot `Arc` (built at
/// most once per version) and refreshes the attention inputs.
fn sync_ci_channel(
    hub: &super::fanout::EventHub,
    engine: &std::sync::Mutex<crate::engine::Engine>,
    inputs: &mut CiInputs,
    announced: Option<u64>,
) -> bool {
    let published = hub
        .state
        .lock()
        .ok()
        .map(|state| (state.ci_version, state.ci_snapshot.is_some()));
    if let (Some(announced), Some(cached), Some((published_version, true))) =
        (announced, inputs.version, published)
        && announced == cached
        && published_version == cached
    {
        return false;
    }
    let Ok(guard) = engine.lock() else {
        return false;
    };
    let snapshot = guard.live_snapshot().ok();
    inputs.version = Some(guard.state_version());
    inputs.runs = guard.attention_runs();
    inputs.repos = guard.project_repositories();
    drop(guard);
    snapshot.is_some_and(|snapshot| {
        hub.publish_ci_shared(snapshot.version, std::sync::Arc::clone(&snapshot.json))
    })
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

#[cfg(test)]
pub(crate) fn watcher_step(
    hub: &super::fanout::EventHub,
    engine: &std::sync::Mutex<crate::engine::Engine>,
    fleet: Option<&crate::fleet::Client>,
    implementation_work: Option<&std::path::Path>,
) {
    let mut inputs = CiInputs::default();
    let mut has_changed = sync_ci_channel(hub, engine, &mut inputs, None);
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
            inputs.runs,
            inputs.repos,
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

const WATCH_RECONNECT_INITIAL_BACKOFF_MS: u64 = 100;
const WATCH_RECONNECT_MAX_BACKOFF_MS: u64 = 5_000;

pub(crate) struct HydratedFleetState {
    pub(crate) snapshot: serde_json::Value,
    pub(crate) head_rv: u64,
}

impl HydratedFleetState {
    fn to_cached_data(&self) -> Option<super::model::CachedFleetData> {
        let claims = self
            .snapshot
            .get("claims")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({ "claims": [], "foreign_claims": [] }));
        let decisions = self
            .snapshot
            .get("decisions")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({ "decisions": [] }));
        let attempts = self
            .snapshot
            .get("attempts")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({ "attempts": [] }));
        let claims_bytes = serde_json::to_vec(&claims).ok()?;
        let decisions_bytes = serde_json::to_vec(&decisions).ok()?;
        let attempts_bytes = serde_json::to_vec(&attempts).ok()?;
        let snapshot_bytes = serde_json::to_vec(&self.snapshot).ok()?;
        let version = self
            .snapshot
            .get("version")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| blake3::hash(&snapshot_bytes).to_hex().to_string());
        Some(super::model::CachedFleetData {
            available: true,
            version: Some(version),
            head_rv: Some(self.head_rv),
            snapshot_bytes: Some(std::sync::Arc::new(snapshot_bytes)),
            claims_bytes: Some(std::sync::Arc::new(claims_bytes)),
            decisions_bytes: Some(std::sync::Arc::new(decisions_bytes)),
            attempts_bytes: Some(std::sync::Arc::new(attempts_bytes)),
        })
    }

    pub(crate) fn apply_watch_event(&mut self, event: &kiln_fleet_core::watch::WatchEvent) -> bool {
        use kiln_fleet_core::watch::{WatchEventKind, WatchResourceKind};

        if event.kind == WatchEventKind::Bookmark || event.resource == WatchResourceKind::Bookmark {
            if event.rv > self.head_rv {
                self.head_rv = event.rv;
            }
            if let Some(obj) = self.snapshot.as_object_mut() {
                obj.insert("head_rv".to_owned(), serde_json::json!(self.head_rv));
                obj.insert("observed_ms".to_owned(), serde_json::json!(event.observed_ms));
            }
            return false;
        }

        let payload = event
            .payload_json
            .as_deref()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok());
        let is_delete = event.kind == WatchEventKind::Deleted;

        match event.resource {
            WatchResourceKind::Claim => {
                if let Some(items) = ensure_nested_array(&mut self.snapshot, "claims", "claims") {
                    apply_array_delta(items, &["identity", "id"], &event.key, payload, is_delete);
                }
            }
            WatchResourceKind::Swarm => {
                if let Some(items) =
                    ensure_nested_array(&mut self.snapshot, "claims", "foreign_claims")
                {
                    apply_array_delta(
                        items,
                        &["identity", "id", "article_id"],
                        &event.key,
                        payload,
                        is_delete,
                    );
                }
            }
            WatchResourceKind::Decision => {
                if let Some(items) =
                    ensure_nested_array(&mut self.snapshot, "decisions", "decisions")
                {
                    apply_array_delta(
                        items,
                        &["id", "decision_id"],
                        &event.key,
                        payload,
                        is_delete,
                    );
                }
            }
            WatchResourceKind::Attempt => {
                if let Some(items) = ensure_nested_array(&mut self.snapshot, "attempts", "attempts")
                {
                    apply_array_delta(
                        items,
                        &["attempt_id", "id"],
                        &event.key,
                        payload,
                        is_delete,
                    );
                }
            }
            WatchResourceKind::Work => {
                if is_delete {
                    if let Some(items) = ensure_nested_array(&mut self.snapshot, "work", "ranked") {
                        apply_array_delta(items, &["id", "work_id"], &event.key, None, true);
                    }
                    if let Some(items) = ensure_nested_array(&mut self.snapshot, "work", "blocked")
                    {
                        apply_array_delta(items, &["id", "work_id"], &event.key, None, true);
                    }
                } else if let Some(items) =
                    ensure_nested_array(&mut self.snapshot, "work", "ranked")
                {
                    apply_array_delta(items, &["id", "work_id"], &event.key, payload, false);
                }
            }
            WatchResourceKind::Machine => {
                if let Some(items) = ensure_nested_array(&mut self.snapshot, "machines", "machines")
                {
                    apply_array_delta(items, &["name", "machine"], &event.key, payload, is_delete);
                }
            }
            WatchResourceKind::MachineDrift => {
                if let Some(drift_map) = ensure_object_field(&mut self.snapshot, "drift") {
                    if is_delete {
                        drift_map.remove(&event.key);
                    } else if let Some(val) = payload {
                        let is_report = val.get("drift").is_some();
                        if is_report {
                            drift_map.insert(event.key.clone(), val);
                        } else {
                            let entry = drift_map.entry(event.key.clone()).or_insert_with(|| {
                                serde_json::json!({
                                    "machine": event.key,
                                    "spec": null,
                                    "status": null,
                                    "drift": null,
                                })
                            });
                            if let Some(entry_obj) = entry.as_object_mut() {
                                entry_obj.insert("spec".to_owned(), val);
                            }
                        }
                    }
                }
            }
            WatchResourceKind::MachineScheduling => {
                if let Some(sched) = ensure_object_field(&mut self.snapshot, "scheduling") {
                    if is_delete {
                        if let Some(pauses) =
                            sched.get_mut("pauses").and_then(serde_json::Value::as_object_mut)
                        {
                            pauses.remove(&event.key);
                        }
                        if let Some(taints) =
                            sched.get_mut("taints").and_then(serde_json::Value::as_object_mut)
                        {
                            taints.remove(&event.key);
                        }
                    } else if let Some(val) = payload {
                        let target_field = if val.is_array() { "taints" } else { "pauses" };
                        let map = sched
                            .entry(target_field.to_owned())
                            .or_insert_with(|| serde_json::json!({}));
                        if let Some(map_obj) = map.as_object_mut() {
                            map_obj.insert(event.key.clone(), val);
                        }
                    }
                }
            }
            WatchResourceKind::DisruptionBudget => {
                if let Some(sched) = ensure_object_field(&mut self.snapshot, "scheduling") {
                    if is_delete {
                        sched.insert("disruption_budgets".to_owned(), serde_json::json!([]));
                    } else if let Some(val) = payload {
                        sched.insert("disruption_budgets".to_owned(), val);
                    }
                }
            }
            WatchResourceKind::Finalizer => {
                if let Some(finalizers) = ensure_object_field(&mut self.snapshot, "finalizers") {
                    if is_delete {
                        finalizers.remove(&event.key);
                    } else if let Some(val) = payload {
                        finalizers.insert(event.key.clone(), val);
                    }
                }
            }
            WatchResourceKind::Bookmark => return false,
        }

        if event.rv > self.head_rv {
            self.head_rv = event.rv;
        }
        if let Some(obj) = self.snapshot.as_object_mut() {
            obj.insert("head_rv".to_owned(), serde_json::json!(self.head_rv));
            obj.insert("observed_ms".to_owned(), serde_json::json!(event.observed_ms));
            obj.remove("version");
        }
        let digest = serde_json::to_vec(&self.snapshot)
            .map(|bytes| blake3::hash(&bytes).to_hex().to_string())
            .unwrap_or_else(|_| format!("{:064x}", self.head_rv));
        if let Some(obj) = self.snapshot.as_object_mut() {
            obj.insert("version".to_owned(), serde_json::Value::String(digest));
        }
        true
    }
}

fn ensure_object_field<'a>(
    root: &'a mut serde_json::Value,
    field: &str,
) -> Option<&'a mut serde_json::Map<String, serde_json::Value>> {
    if !root.is_object() {
        *root = serde_json::json!({});
    }
    let obj = root.as_object_mut()?;
    let entry = obj
        .entry(field.to_owned())
        .or_insert_with(|| serde_json::json!({}));
    if !entry.is_object() {
        *entry = serde_json::json!({});
    }
    entry.as_object_mut()
}

fn ensure_nested_array<'a>(
    root: &'a mut serde_json::Value,
    container: &str,
    field: &str,
) -> Option<&'a mut Vec<serde_json::Value>> {
    let parent = ensure_object_field(root, container)?;
    let entry = parent
        .entry(field.to_owned())
        .or_insert_with(|| serde_json::json!([]));
    if !entry.is_array() {
        *entry = serde_json::json!([]);
    }
    entry.as_array_mut()
}

fn item_matches_key(item: &serde_json::Value, key_fields: &[&str], key: &str) -> bool {
    key_fields
        .iter()
        .any(|field| item.get(*field).and_then(serde_json::Value::as_str) == Some(key))
}

fn apply_array_delta(
    items: &mut Vec<serde_json::Value>,
    key_fields: &[&str],
    key: &str,
    payload: Option<serde_json::Value>,
    is_delete: bool,
) {
    if is_delete {
        items.retain(|item| !item_matches_key(item, key_fields, key));
        return;
    }
    let Some(val) = payload else {
        return;
    };
    if let Some(existing) = items
        .iter_mut()
        .find(|item| item_matches_key(item, key_fields, key))
    {
        *existing = val;
    } else {
        items.push(val);
    }
}

enum SnapshotHydration {
    Modern(HydratedFleetState),
    LegacyUnsupported,
    Unavailable,
}

fn hydrate_fleet_snapshot(client: &crate::fleet::Client) -> SnapshotHydration {
    let Ok(reply) = client.call("GET", "/v1/snapshot", None) else {
        return SnapshotHydration::Unavailable;
    };
    if reply.status == 404 {
        return SnapshotHydration::LegacyUnsupported;
    }
    if !(200..300).contains(&reply.status) {
        return SnapshotHydration::Unavailable;
    }
    let Ok(snapshot) = serde_json::from_slice::<serde_json::Value>(&reply.body) else {
        return SnapshotHydration::Unavailable;
    };
    // Legacy fleet coordinators without /v1/snapshot may return 200 {"error":"not_found"}.
    if snapshot.get("claims").is_none()
        || snapshot.get("decisions").is_none()
        || snapshot.get("attempts").is_none()
    {
        return SnapshotHydration::LegacyUnsupported;
    }
    let head_rv = snapshot
        .get("head_rv")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    SnapshotHydration::Modern(HydratedFleetState { snapshot, head_rv })
}

/// Reconnect backoff that ends the moment shutdown wakes the hub instead of
/// polling the stop flag on a fixed slice.
fn sleep_interruptible(
    hub: &super::fanout::EventHub,
    stop: &std::sync::atomic::AtomicBool,
    duration_ms: u64,
) {
    let mut wake = hub.subscribe_wake();
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(duration_ms);
    while !stop.load(std::sync::atomic::Ordering::Acquire) {
        let Some(remaining) = deadline
            .checked_duration_since(std::time::Instant::now())
            .filter(|remaining| !remaining.is_zero())
        else {
            break;
        };
        super::wake::wait_for_hub(&mut wake, remaining);
    }
}

fn initial_fleet_hydrate(
    hub: &super::fanout::EventHub,
    client: &crate::fleet::Client,
) -> (Option<HydratedFleetState>, bool) {
    match hydrate_fleet_snapshot(client) {
        SnapshotHydration::Modern(hydrated) => {
            if let Some(cached) = hydrated.to_cached_data() {
                let _ = hub.publish_fleet_available(cached);
                hub.wake_watcher();
            }
            (Some(hydrated), false)
        }
        SnapshotHydration::LegacyUnsupported => {
            if sync_fleet_channel(hub, Some(client)) {
                hub.wake_watcher();
            }
            (None, true)
        }
        SnapshotHydration::Unavailable => {
            let _ = hub.publish_fleet_unavailable();
            hub.wake_watcher();
            (None, false)
        }
    }
}

#[cfg(test)]
pub(crate) fn run_fleet_watch_stream(
    hub: &super::fanout::EventHub,
    client: &crate::fleet::Client,
    stop: &std::sync::atomic::AtomicBool,
) {
    run_fleet_watch_stream_with_initial(hub, client, stop, None, false);
}

// r[impl kiln.transport.web_watch_streaming]
fn run_fleet_watch_stream_with_initial(
    hub: &super::fanout::EventHub,
    client: &crate::fleet::Client,
    stop: &std::sync::atomic::AtomicBool,
    mut state: Option<HydratedFleetState>,
    mut is_legacy_mode: bool,
) {
    let mut backoff_ms = WATCH_RECONNECT_INITIAL_BACKOFF_MS;

    while !stop.load(std::sync::atomic::Ordering::Acquire) {
        if is_legacy_mode {
            sleep_interruptible(hub, stop, WATCH_RECONNECT_INITIAL_BACKOFF_MS);
            if stop.load(std::sync::atomic::Ordering::Acquire) {
                break;
            }
            if sync_fleet_channel(hub, Some(client)) {
                hub.wake_watcher();
            }
            continue;
        }
        if state.is_none() {
            match hydrate_fleet_snapshot(client) {
                SnapshotHydration::Modern(hydrated) => {
                    if let Some(cached) = hydrated.to_cached_data() {
                        let _ = hub.publish_fleet_available(cached);
                        hub.wake_watcher();
                    }
                    state = Some(hydrated);
                    backoff_ms = WATCH_RECONNECT_INITIAL_BACKOFF_MS;
                }
                SnapshotHydration::LegacyUnsupported => {
                    is_legacy_mode = true;
                    if sync_fleet_channel(hub, Some(client)) {
                        hub.wake_watcher();
                    }
                    continue;
                }
                SnapshotHydration::Unavailable => {
                    let _ = hub.publish_fleet_unavailable();
                    hub.wake_watcher();
                    sleep_interruptible(hub, stop, backoff_ms);
                    backoff_ms = backoff_ms
                        .saturating_mul(2)
                        .min(WATCH_RECONNECT_MAX_BACKOFF_MS);
                    continue;
                }
            }
        }

        let Some(hydrated) = state.as_mut() else {
            continue;
        };

        match client.open_watch_stream(hydrated.head_rv) {
            Ok(mut stream) => {
                backoff_ms = WATCH_RECONNECT_INITIAL_BACKOFF_MS;
                let mut needs_resync = false;
                while !stop.load(std::sync::atomic::Ordering::Acquire) {
                    match stream.next_frame() {
                        crate::fleet::WatchRead::Frame(crate::fleet::WatchFrame::Watch(event)) => {
                            if event.rv > hydrated.head_rv
                                && hydrated.apply_watch_event(&event)
                                && let Some(cached) = hydrated.to_cached_data()
                            {
                                let _ = hub.publish_fleet_available(cached);
                                hub.wake_watcher();
                            }
                        }
                        crate::fleet::WatchRead::Frame(crate::fleet::WatchFrame::Bookmark(
                            bookmark,
                        )) => {
                            let _ = hydrated.apply_watch_event(&bookmark);
                        }
                        crate::fleet::WatchRead::Frame(
                            crate::fleet::WatchFrame::ResyncRequired { .. },
                        ) => {
                            needs_resync = true;
                            break;
                        }
                        crate::fleet::WatchRead::Idle => {}
                        crate::fleet::WatchRead::Eof | crate::fleet::WatchRead::Error => {
                            break;
                        }
                    }
                }
                if needs_resync {
                    state = None;
                } else if !stop.load(std::sync::atomic::Ordering::Acquire) {
                    sleep_interruptible(hub, stop, backoff_ms);
                    backoff_ms = backoff_ms
                        .saturating_mul(2)
                        .min(WATCH_RECONNECT_MAX_BACKOFF_MS);
                }
            }
            Err(crate::fleet::WatchOpenError::TooOld | crate::fleet::WatchOpenError::CursorAhead) => {
                state = None;
                backoff_ms = WATCH_RECONNECT_INITIAL_BACKOFF_MS;
            }
            Err(crate::fleet::WatchOpenError::Unavailable) => {
                sleep_interruptible(hub, stop, backoff_ms);
                backoff_ms = backoff_ms
                    .saturating_mul(2)
                    .min(WATCH_RECONNECT_MAX_BACKOFF_MS);
            }
        }
    }
}

/// Minimum spacing between watcher passes. Commits arrive at request rate, so
/// bursts coalesce into one pass per interval instead of one pass per commit.
const WATCH_PASS_MIN_INTERVAL: std::time::Duration = std::time::Duration::from_millis(20);

fn watcher_step_local(
    hub: &super::fanout::EventHub,
    engine: &std::sync::Mutex<crate::engine::Engine>,
    implementation_work: Option<&std::path::Path>,
    last_fleet_key: &mut Option<(bool, Option<String>, Option<u64>)>,
    inputs: &mut CiInputs,
    announced: Option<u64>,
    check_cairn: bool,
) {
    let mut has_changed = sync_ci_channel(hub, engine, inputs, announced);
    if check_cairn
        && let Some(db) = implementation_work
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
    let fleet_cached = hub.cached_fleet_attention();
    let current_fleet_key = fleet_cached
        .as_ref()
        .map(|f| (f.available, f.version.clone(), f.head_rv));
    if current_fleet_key != *last_fleet_key {
        *last_fleet_key = current_fleet_key;
        has_changed = true;
    }
    let needs_attention = has_changed
        || hub
            .state
            .lock()
            .is_ok_and(|state| state.attention_event.is_none());
    if needs_attention && let Ok(now_ms) = crate::engine::host_time_ms() {
        // The inputs are consumed; the next pass re-reads them from the engine.
        inputs.version = None;
        if let Some((digest, payload)) = crate::server::inv::attention_summary_for_event(
            now_ms,
            std::mem::take(&mut inputs.runs),
            std::mem::take(&mut inputs.repos),
            implementation_work,
            fleet_cached.as_ref(),
        ) {
            hub.publish_attention(digest, payload);
        }
    }
}

// r[impl kiln.transport.web_watch_streaming]
/// Coordinator watcher: blocks on engine commit announcements and hub wake
/// requests (`tokio::sync::watch`), runs one coalesced pass per change, and
/// falls back to `params.tick` only as an idle heartbeat for external state
/// (the Cairn database) that has no in-process change signal.
pub(crate) fn run_coordinator_watcher(params: WatcherParams<'_>) {
    let Ok(mut commits) = params.engine.lock().map(|guard| guard.subscribe_versions()) else {
        return;
    };
    let mut hub_wake = params.hub.subscribe_wake();
    let initial_fleet = params
        .fleet
        .map(|client| initial_fleet_hydrate(params.hub, client));
    std::thread::scope(|scope| {
        let _fleet_stream = params.fleet.zip(initial_fleet).map(|(client, (state, is_legacy))| {
            let hub = params.hub;
            let stop = params.stop;
            scope.spawn(move || {
                run_fleet_watch_stream_with_initial(hub, client, stop, state, is_legacy);
            })
        });
        let mut last_fleet_key = None;
        let mut inputs = CiInputs::default();
        let mut reason = super::wake::WakeReason::Heartbeat;
        while !params.stop.load(std::sync::atomic::Ordering::Acquire) {
            let pass_started = std::time::Instant::now();
            let announced = *commits.borrow();
            watcher_step_local(
                params.hub,
                params.engine,
                params.implementation_work,
                &mut last_fleet_key,
                &mut inputs,
                Some(announced),
                reason != super::wake::WakeReason::Commit,
            );
            if params.stop.load(std::sync::atomic::Ordering::Acquire) {
                break;
            }
            if let Some(gap) = WATCH_PASS_MIN_INTERVAL.checked_sub(pass_started.elapsed()) {
                std::thread::sleep(gap);
            }
            reason = super::wake::wait_for_change(
                &mut commits,
                &mut hub_wake,
                params.stop,
                params.tick,
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};

    fn write_chunked_sse_frame(
        sock: &mut std::net::TcpStream,
        event_name: &str,
        data: &str,
    ) -> std::io::Result<()> {
        let payload = format!("event: {event_name}\ndata: {data}\n\n");
        let chunk = format!("{:x}\r\n{}\r\n", payload.len(), payload);
        sock.write_all(chunk.as_bytes())?;
        sock.flush()
    }

    fn read_http_request_target(sock: &mut std::net::TcpStream) -> Option<String> {
        let mut buf = [0_u8; 2048];
        let mut total = Vec::new();
        loop {
            let n = sock.read(&mut buf).ok()?;
            if n == 0 {
                return None;
            }
            total.extend_from_slice(buf.get(..n)?);
            if total.windows(4).any(|w| w == b"\r\n\r\n") || total.len() >= 4096 {
                break;
            }
        }
        let text = String::from_utf8_lossy(&total);
        text.lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .map(str::to_owned)
    }

    fn base_snapshot_json(head_rv: u64, version_byte: &str) -> String {
        serde_json::json!({
            "version": version_byte.repeat(64),
            "head_rv": head_rv,
            "observed_ms": 1_000,
            "health": {"api": "v1", "machine": "local", "version": "0.1.0"},
            "claims": {"claims": [], "foreign_claims": [], "expired_count": 0},
            "work": {"ready_unclaimed": 0, "ranked": [], "blocked": []},
            "attempts": {"attempts": [], "truncated": false},
            "decisions": {"decisions": []},
            "machines": {"machines": []},
            "drift": {},
            "scheduling": {"pauses": {}, "taints": {}, "disruption_budgets": []},
            "finalizers": {}
        })
        .to_string()
    }

    // r[verify kiln.transport.web_watch_streaming]
    // r[verify kiln.transport.web_watch_streaming.scenario]
    #[test]
    fn web_watch_streaming_hydrates_once_and_applies_ten_live_sse_deltas_with_zero_polling()
    -> Result<(), String> {
        let listener =
            std::net::TcpListener::bind("127.0.0.1:0").map_err(|err| format!("bind: {err}"))?;
        let addr = listener
            .local_addr()
            .map_err(|err| format!("local_addr: {err}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|err| format!("nonblocking: {err}"))?;

        let version_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let snapshot_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let watch_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let server_stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));

        let vc = std::sync::Arc::clone(&version_calls);
        let sc = std::sync::Arc::clone(&snapshot_calls);
        let wc = std::sync::Arc::clone(&watch_calls);
        let ss = std::sync::Arc::clone(&server_stop);

        let mock_server = std::thread::spawn(move || {
            while !ss.load(std::sync::atomic::Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut sock, _)) => {
                        let _ = sock.set_nonblocking(false);
                        let _ = sock.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                        let Some(target) = read_http_request_target(&mut sock) else {
                            continue;
                        };
                        if target.starts_with("/v1/version") {
                            vc.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                            let body = r#"{"version":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}"#;
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = sock.write_all(resp.as_bytes());
                        } else if target == "/v1/snapshot" {
                            sc.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                            let body = base_snapshot_json(100, "a");
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = sock.write_all(resp.as_bytes());
                        } else if target == "/v1/watch?format=sse&stream=live&since=100" {
                            wc.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nTransfer-Encoding: chunked\r\nCache-Control: no-store\r\n\r\n";
                            if sock.write_all(head.as_bytes()).is_err() {
                                continue;
                            }
                            let bookmark = serde_json::json!({
                                "rv": 100,
                                "kind": "bookmark",
                                "resource": "bookmark",
                                "key": "bookmark",
                                "observed_ms": 1_000
                            })
                            .to_string();
                            let _ = write_chunked_sse_frame(&mut sock, "bookmark", &bookmark);

                            let deltas: Vec<serde_json::Value> = vec![
                                serde_json::json!({"rv": 101, "kind": "added", "resource": "claim", "key": "claim-1", "observed_ms": 1001, "payload_json": "{\"identity\":\"claim-1\",\"holder\":\"agent-a\"}"}),
                                serde_json::json!({"rv": 102, "kind": "modified", "resource": "claim", "key": "claim-1", "observed_ms": 1002, "payload_json": "{\"identity\":\"claim-1\",\"holder\":\"agent-b\"}"}),
                                serde_json::json!({"rv": 103, "kind": "added", "resource": "decision", "key": "dec-1", "observed_ms": 1003, "payload_json": "{\"id\":\"dec-1\",\"summary\":\"approve\"}"}),
                                serde_json::json!({"rv": 104, "kind": "added", "resource": "attempt", "key": "att-1", "observed_ms": 1004, "payload_json": "{\"attempt_id\":\"att-1\",\"state\":\"running\"}"}),
                                serde_json::json!({"rv": 105, "kind": "added", "resource": "machine_drift", "key": "aspen3", "observed_ms": 1005, "payload_json": "{\"machine\":\"aspen3\",\"drift\":\"converged\"}"}),
                                serde_json::json!({"rv": 106, "kind": "modified", "resource": "machine_scheduling", "key": "aspen3", "observed_ms": 1006, "payload_json": "{\"paused\":true}"}),
                                serde_json::json!({"rv": 107, "kind": "modified", "resource": "machine_scheduling", "key": "aspen3", "observed_ms": 1007, "payload_json": "[{\"key\":\"gpu\",\"effect\":\"NoSchedule\"}]"}),
                                serde_json::json!({"rv": 108, "kind": "modified", "resource": "disruption_budget", "key": "disruption_budgets", "observed_ms": 1008, "payload_json": "[{\"name\":\"prod\",\"min_available\":1}]"}),
                                serde_json::json!({"rv": 109, "kind": "added", "resource": "finalizer", "key": "att-1", "observed_ms": 1009, "payload_json": "{\"pending\":[\"cleanup\"]}"}),
                                serde_json::json!({"rv": 110, "kind": "deleted", "resource": "claim", "key": "claim-1", "observed_ms": 1010}),
                            ];

                            for (idx, delta) in deltas.iter().enumerate() {
                                if idx == 5 {
                                    // Pause > 250ms and emit keepalive comment to prove idle reads never drop or poll.
                                    std::thread::sleep(std::time::Duration::from_millis(320));
                                    let comment = b"d\r\n: keepalive\n\n\r\n";
                                    let _ = sock.write_all(comment);
                                    let _ = sock.flush();
                                }
                                let _ = write_chunked_sse_frame(&mut sock, "watch", &delta.to_string());
                            }
                            while !ss.load(std::sync::atomic::Ordering::Acquire) {
                                std::thread::sleep(std::time::Duration::from_millis(20));
                            }
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        let client = crate::fleet::Client::new(&crate::fleet::FleetProfile {
            schema: crate::fleet::FLEET_PROFILE_SCHEMA.into(),
            address: addr.to_string(),
            timeout_ms: 2_000,
            max_response_bytes: 1_048_576,
        })?;
        let hub = std::sync::Arc::new(super::super::fanout::EventHub::new());
        let stream_stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (mut async_sub, _initial) = hub
            .subscribe_async([false, true, false, false])
            .map_err(|err| format!("subscribe_async: {err}"))?;

        let hub_for_thread = std::sync::Arc::clone(&hub);
        let stop_for_thread = std::sync::Arc::clone(&stream_stop);
        let stream_thread = std::thread::spawn(move || {
            super::run_fleet_watch_stream(&hub_for_thread, &client, &stop_for_thread);
        });

        // Wait until head_rv reaches 110 (initial hydration + 10 live watch deltas).
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if hub
                .cached_fleet_attention()
                .is_some_and(|cached| cached.head_rv == Some(110))
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }

        let cached = hub
            .cached_fleet_attention()
            .ok_or_else(|| "missing cached fleet data".to_owned())?;
        assert_eq!(cached.head_rv, Some(110), "expected head_rv == 110 after 10 deltas");

        // Verify incremental state mutations were applied accurately.
        let snap_bytes = cached
            .snapshot_bytes
            .as_deref()
            .ok_or_else(|| "missing snapshot_bytes".to_owned())?;
        let snap: serde_json::Value =
            serde_json::from_slice(snap_bytes).map_err(|err| format!("parse snap: {err}"))?;
        assert_eq!(
            snap.pointer("/claims/claims")
                .and_then(serde_json::Value::as_array)
                .map(Vec::len),
            Some(0),
            "claim-1 must be deleted at rv=110"
        );
        assert_eq!(
            snap.pointer("/decisions/decisions/0/id")
                .and_then(serde_json::Value::as_str),
            Some("dec-1")
        );
        assert_eq!(
            snap.pointer("/attempts/attempts/0/attempt_id")
                .and_then(serde_json::Value::as_str),
            Some("att-1")
        );
        assert_eq!(
            snap.pointer("/drift/aspen3/drift")
                .and_then(serde_json::Value::as_str),
            Some("converged")
        );
        assert!(snap.pointer("/scheduling/pauses/aspen3").is_some());
        assert!(snap.pointer("/scheduling/taints/aspen3").is_some());
        assert_eq!(
            snap.pointer("/scheduling/disruption_budgets/0/name")
                .and_then(serde_json::Value::as_str),
            Some("prod")
        );
        assert!(snap.pointer("/finalizers/att-1").is_some());

        // Count async EventHub fanout events: 1 initial hydration + 10 mutations = 11 fleet events!
        let mut received_fleet = 0_usize;
        while let Ok(kiln_http_shell::watch_hub::WatchItem::Event(ev)) = async_sub.try_recv() {
            if ev.event_name() == "fleet" {
                received_fleet = received_fleet.saturating_add(1);
            }
        }
        assert_eq!(
            received_fleet, 11,
            "expected 1 cold hydration + 10 incremental delta broadcasts"
        );

        // Core requirement: ZERO periodic /v1/version calls, exactly 1 cold /v1/snapshot, 1 persistent /v1/watch!
        assert_eq!(
            version_calls.load(std::sync::atomic::Ordering::Acquire),
            0,
            "must issue ZERO /v1/version polling requests"
        );
        assert_eq!(
            snapshot_calls.load(std::sync::atomic::Ordering::Acquire),
            1,
            "must issue ONLY the initial cold /v1/snapshot request"
        );
        assert_eq!(
            watch_calls.load(std::sync::atomic::Ordering::Acquire),
            1,
            "must maintain a single persistent /v1/watch SSE stream across idle gap"
        );

        stream_stop.store(true, std::sync::atomic::Ordering::Release);
        server_stop.store(true, std::sync::atomic::Ordering::Release);
        stream_thread
            .join()
            .map_err(|_| "stream thread panicked".to_owned())?;
        mock_server
            .join()
            .map_err(|_| "mock server panicked".to_owned())?;
        Ok(())
    }

    // r[verify kiln.transport.web_watch_streaming]
    #[test]
    fn web_watch_streaming_resyncs_on_410_and_resync_required_and_resumes_after_eof()
    -> Result<(), String> {
        let listener =
            std::net::TcpListener::bind("127.0.0.1:0").map_err(|err| format!("bind: {err}"))?;
        let addr = listener
            .local_addr()
            .map_err(|err| format!("local_addr: {err}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|err| format!("nonblocking: {err}"))?;

        let version_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let snapshot_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let watch_targets = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let server_stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));

        let vc = std::sync::Arc::clone(&version_calls);
        let sc = std::sync::Arc::clone(&snapshot_calls);
        let wt = std::sync::Arc::clone(&watch_targets);
        let ss = std::sync::Arc::clone(&server_stop);

        let mock_server = std::thread::spawn(move || {
            while !ss.load(std::sync::atomic::Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut sock, _)) => {
                        let _ = sock.set_nonblocking(false);
                        let _ = sock.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                        let Some(target) = read_http_request_target(&mut sock) else {
                            continue;
                        };
                        if target.starts_with("/v1/version") {
                            vc.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                        } else if target == "/v1/snapshot" {
                            let n = sc.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                            let (rv, ch) = match n {
                                0 => (10_u64, "a"),
                                1 => (50_u64, "b"),
                                _ => (80_u64, "c"),
                            };
                            let body = base_snapshot_json(rv, ch);
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = sock.write_all(resp.as_bytes());
                        } else if target.starts_with("/v1/watch") {
                            if let Ok(mut guard) = wt.lock() {
                                guard.push(target.clone());
                            }
                            if target.ends_with("since=10") {
                                // Negative 1: 410 Gone (TooOld) must trigger clean snapshot resync.
                                let body = r#"{"code":"resync_required","error":"cursor evicted"}"#;
                                let resp = format!(
                                    "HTTP/1.1 410 Gone\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                    body.len()
                                );
                                let _ = sock.write_all(resp.as_bytes());
                            } else if target.ends_with("since=50") {
                                // Negative 2: SSE event: resync_required must trigger clean snapshot resync.
                                let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nTransfer-Encoding: chunked\r\n\r\n";
                                if sock.write_all(head.as_bytes()).is_ok() {
                                    let _ = write_chunked_sse_frame(
                                        &mut sock,
                                        "resync_required",
                                        r#"{"code":"resync_required","lagged_count":7}"#,
                                    );
                                    let _ = sock.write_all(b"0\r\n\r\n");
                                    let _ = sock.flush();
                                }
                            } else if target.ends_with("since=80") {
                                // Deliver rv=81 then close TCP (transient EOF) -> client MUST resume from since=81 without /v1/snapshot!
                                let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nTransfer-Encoding: chunked\r\n\r\n";
                                if sock.write_all(head.as_bytes()).is_ok() {
                                    let ev = serde_json::json!({
                                        "rv": 81, "kind": "added", "resource": "claim",
                                        "key": "c-81", "observed_ms": 2000,
                                        "payload_json": "{\"identity\":\"c-81\"}"
                                    })
                                    .to_string();
                                    let _ = write_chunked_sse_frame(&mut sock, "watch", &ev);
                                    let _ = sock.write_all(b"0\r\n\r\n");
                                    let _ = sock.flush();
                                }
                            } else if target.ends_with("since=81") {
                                // Resumed from since=81 without re-hydrating! Deliver rv=82.
                                let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nTransfer-Encoding: chunked\r\n\r\n";
                                if sock.write_all(head.as_bytes()).is_ok() {
                                    let ev = serde_json::json!({
                                        "rv": 82, "kind": "added", "resource": "claim",
                                        "key": "c-82", "observed_ms": 2001,
                                        "payload_json": "{\"identity\":\"c-82\"}"
                                    })
                                    .to_string();
                                    let _ = write_chunked_sse_frame(&mut sock, "watch", &ev);
                                    while !ss.load(std::sync::atomic::Ordering::Acquire) {
                                        std::thread::sleep(std::time::Duration::from_millis(20));
                                    }
                                }
                            }
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        let client = crate::fleet::Client::new(&crate::fleet::FleetProfile {
            schema: crate::fleet::FLEET_PROFILE_SCHEMA.into(),
            address: addr.to_string(),
            timeout_ms: 2_000,
            max_response_bytes: 1_048_576,
        })?;
        let hub = std::sync::Arc::new(super::super::fanout::EventHub::new());
        let stream_stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let hub_for_thread = std::sync::Arc::clone(&hub);
        let stop_for_thread = std::sync::Arc::clone(&stream_stop);
        let stream_thread = std::thread::spawn(move || {
            super::run_fleet_watch_stream(&hub_for_thread, &client, &stop_for_thread);
        });

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if hub
                .cached_fleet_attention()
                .is_some_and(|cached| cached.head_rv == Some(82))
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }

        assert_eq!(
            hub.cached_fleet_attention().and_then(|c| c.head_rv),
            Some(82)
        );
        assert_eq!(
            version_calls.load(std::sync::atomic::Ordering::Acquire),
            0,
            "resync must never fall back to /v1/version polling"
        );
        assert_eq!(
            snapshot_calls.load(std::sync::atomic::Ordering::Acquire),
            3,
            "expected exactly 3 snapshots: cold start, after 410, after resync_required (NOT after transient EOF)"
        );
        let recorded = watch_targets
            .lock()
            .map_err(|_| "lock poisoned".to_owned())?
            .clone();
        assert_eq!(
            recorded,
            vec![
                "/v1/watch?format=sse&stream=live&since=10".to_owned(),
                "/v1/watch?format=sse&stream=live&since=50".to_owned(),
                "/v1/watch?format=sse&stream=live&since=80".to_owned(),
                "/v1/watch?format=sse&stream=live&since=81".to_owned(),
            ]
        );

        stream_stop.store(true, std::sync::atomic::Ordering::Release);
        server_stop.store(true, std::sync::atomic::Ordering::Release);
        stream_thread
            .join()
            .map_err(|_| "stream thread panicked".to_owned())?;
        mock_server
            .join()
            .map_err(|_| "mock server panicked".to_owned())?;
        Ok(())
    }
}
