//! Synthetic worker heartbeat observations through the real admitted worker API.

const HEARTBEAT_TTL_MS: u64 = 120_000;
const HEARTBEAT_REFRESH_MS: u64 = HEARTBEAT_TTL_MS / 2;
const EXPIRING_HEARTBEAT_MS: u64 = 300;

pub(crate) struct Heartbeats {
    target: String,
    started_at_ms: u64,
    last_sent_ms: u64,
    sequence: u64,
}

struct Pulse<'a> {
    project: &'a str,
    target: &'a str,
    started: u64,
    now: u64,
    sequence: u64,
    ttl: u64,
}

impl Heartbeats {
    pub(crate) fn refresh(
        &mut self,
        engine: &mut kiln_web_service::engine::Engine,
    ) -> crate::app::Result {
        let now = crate::app::now_ms()?;
        if now.saturating_sub(self.last_sent_ms) < HEARTBEAT_REFRESH_MS {
            return Ok(());
        }
        self.sequence += 1;
        send(
            engine,
            &Pulse {
                project: "docs",
                target: &self.target,
                started: self.started_at_ms,
                now,
                sequence: self.sequence,
                ttl: HEARTBEAT_TTL_MS,
            },
        )?;
        self.last_sent_ms = now;
        Ok(())
    }
}

fn send(engine: &mut kiln_web_service::engine::Engine, pulse: &Pulse<'_>) -> crate::app::Result {
    let body = serde_json::to_vec(&serde_json::json!({
        "schema": "kiln.worker-heartbeat.v1",
        "worker_id": format!("synthetic-{}", pulse.project),
        "project_id": pulse.project,
        "target_id": pulse.target,
        "session_id": blake3::hash(format!("synthetic-{}", pulse.project).as_bytes()).to_hex().to_string(),
        "session_started_at_ms": pulse.started,
        "sequence": pulse.sequence,
        "sent_at_ms": pulse.now,
        "ttl_ms": pulse.ttl,
        "observed_slots": 4,
        "active_slots": 1
    }))?;
    crate::app::accepted(engine.api(
        "POST",
        "/api/workers/heartbeat",
        &body,
        kiln_web_service::engine::Role::Worker,
    )?)?;
    Ok(())
}

fn build_worker_entries(
    root: &std::path::Path,
) -> crate::app::Result<(Vec<serde_json::Value>, Vec<String>)> {
    let pairs = ["docs", "release"]
        .into_iter()
        .map(|project| {
            let target = kiln_web_service::profile::worker_target_identity(
                &format!("example-{project}"),
                &root.join(format!("{project}-simulator.sock")),
                "linux-x86_64",
            )?
            .as_str()
            .to_owned();
            let worker = serde_json::json!({
                "worker_id": format!("synthetic-{project}"),
                "principal": "system:worker",
                "project_id": project,
                "target_id": target,
                "maximum_slots": 4
            });
            Ok((worker, target))
        })
        .collect::<crate::app::Result<Vec<_>>>()?;
    let workers: Vec<_> = pairs.iter().map(|(worker, _)| worker.clone()).collect();
    let targets: Vec<_> = pairs.into_iter().map(|(_, target)| target).collect();
    Ok((workers, targets))
}

// r[impl kiln.web.exploration.scenario.coverage]
/// Seed two targets; returns the refresh state and the target whose only heartbeat expires.
pub(crate) fn configure(
    root: &std::path::Path,
    engine: &mut kiln_web_service::engine::Engine,
) -> crate::app::Result<(Heartbeats, String)> {
    let (workers, targets) = build_worker_entries(root)?;
    let profile: kiln_web_service::engine::WorkerStatusProfile =
        serde_json::from_value(serde_json::json!({
            "schema": "kiln.worker-status.v1",
            "maximum_ttl_ms": HEARTBEAT_TTL_MS,
            "maximum_clock_skew_ms": 1000,
            "workers": workers
        }))?;
    engine.configure_worker_status(profile)?;
    let now = crate::app::now_ms()?;
    let docs_target = targets.first().ok_or("Docs target absent")?.clone();
    let expired_target = targets.get(1).ok_or("Release target absent")?.clone();
    send(
        engine,
        &Pulse {
            project: "docs",
            target: &docs_target,
            started: now,
            now,
            sequence: 1,
            ttl: HEARTBEAT_TTL_MS,
        },
    )?;
    send(
        engine,
        &Pulse {
            project: "release",
            target: &expired_target,
            started: now,
            now,
            sequence: 1,
            ttl: EXPIRING_HEARTBEAT_MS,
        },
    )?;
    let heartbeats = Heartbeats {
        target: docs_target,
        started_at_ms: now,
        last_sent_ms: now,
        sequence: 1,
    };
    Ok((heartbeats, expired_target))
}
