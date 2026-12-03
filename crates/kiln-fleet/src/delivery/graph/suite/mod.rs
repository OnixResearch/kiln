//! Unit test harness and shared fixtures for `delivery::graph`.

mod intake;
mod neg;
mod probe;
mod pure;
mod runner;

const MAX_RECORDED_SBATCH_CALLS: usize = 64;

fn summary(
    id: &str,
    stage: crate::cairn_lifecycle::CairnStage,
    is_archived: bool,
    deps: &[&str],
) -> crate::cairn_lifecycle::CairnChangeSummary {
    crate::cairn_lifecycle::CairnChangeSummary {
        repository: "onixresearch/kiln".to_owned(),
        change_id: id.to_owned(),
        stage,
        archived: is_archived,
        has_proposal: true,
        has_design: matches!(
            stage,
            crate::cairn_lifecycle::CairnStage::Design
                | crate::cairn_lifecycle::CairnStage::Tasks
                | crate::cairn_lifecycle::CairnStage::Ready
        ),
        has_tasks: matches!(
            stage,
            crate::cairn_lifecycle::CairnStage::Tasks | crate::cairn_lifecycle::CairnStage::Ready
        ),
        task_done: 0,
        task_total: if stage == crate::cairn_lifecycle::CairnStage::Ready {
            2
        } else {
            0
        },
        tasks_complete: false,
        launchable: !is_archived,
        root_ready: !is_archived && deps.is_empty(),
        incomplete_ancestors: u32::try_from(deps.len()).unwrap_or(u32::MAX),
        launch_block_reason: is_archived.then(|| "archived".to_owned()),
        depends_on: deps.iter().map(|s| (*s).to_owned()).collect(),
        summary: format!("Summary for {id}"),
        updated_ms: 1_000,
    }
}

fn write_cairn_change(
    checkout: &std::path::Path,
    change_id: &str,
    stage: crate::cairn_lifecycle::CairnStage,
    deps: &[&str],
    is_all_done: bool,
) -> Result<(), String> {
    let dir = checkout.join(".cairn").join("changes").join(change_id);
    std::fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
    std::fs::write(
        dir.join("proposal.md"),
        format!("# Proposal: {change_id}\n\nImplement {change_id}.\n"),
    )
    .map_err(|err| err.to_string())?;
    if matches!(
        stage,
        crate::cairn_lifecycle::CairnStage::Design
            | crate::cairn_lifecycle::CairnStage::Tasks
            | crate::cairn_lifecycle::CairnStage::Ready
    ) {
        std::fs::write(dir.join("design.md"), format!("# Design: {change_id}\n"))
            .map_err(|err| err.to_string())?;
    }
    if matches!(
        stage,
        crate::cairn_lifecycle::CairnStage::Tasks | crate::cairn_lifecycle::CairnStage::Ready
    ) {
        let tasks = if stage == crate::cairn_lifecycle::CairnStage::Ready {
            if is_all_done {
                "- [x] Task one\n- [x] Task two\n"
            } else {
                "- [x] Task one\n- [ ] Task two\n"
            }
        } else {
            "Notes without checklist items yet.\n"
        };
        std::fs::write(dir.join("tasks.md"), tasks).map_err(|err| err.to_string())?;
    }
    if !deps.is_empty() {
        let deps_json = serde_json::json!({ "depends_on": deps }).to_string();
        std::fs::write(dir.join("dependencies.json"), deps_json).map_err(|err| err.to_string())?;
    }
    Ok(())
}

#[derive(Debug)]
struct SequentialMockSlurm {
    next_id: std::sync::atomic::AtomicU64,
    recorded_sbatch: std::sync::Mutex<Vec<Vec<String>>>,
}

impl SequentialMockSlurm {
    fn new(start: u64) -> Self {
        Self {
            next_id: std::sync::atomic::AtomicU64::new(start),
            recorded_sbatch: std::sync::Mutex::new(Vec::new()),
        }
    }
}

impl crate::slurm::SlurmCommandRunner for SequentialMockSlurm {
    fn run(
        &self,
        program: &std::path::Path,
        args: &[String],
        _current_dir: &std::path::Path,
        _stdin: Option<&[u8]>,
    ) -> Result<crate::slurm::SlurmCommandOutput, String> {
        let bin = program.file_name().and_then(|n| n.to_str()).unwrap_or("");
        match bin {
            "sinfo" => Ok(crate::slurm::SlurmCommandOutput {
                exit_code: Some(0),
                stdout: "cpu|up|0/4/0/4|0/64/0/64|infinite|(null)\n".to_owned(),
                stderr: String::new(),
            }),
            "squeue" => Ok(crate::slurm::SlurmCommandOutput {
                exit_code: Some(0),
                stdout: String::new(),
                stderr: String::new(),
            }),
            "sbatch" => {
                if let Ok(mut guard) = self.recorded_sbatch.lock()
                    && guard.len() < MAX_RECORDED_SBATCH_CALLS
                {
                    guard.push(args.to_vec());
                }
                let id = self
                    .next_id
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(crate::slurm::SlurmCommandOutput {
                    exit_code: Some(0),
                    stdout: format!("{id};test-cluster\n"),
                    stderr: String::new(),
                })
            }
            other => Err(format!("unexpected binary {other}")),
        }
    }
}

fn test_registry_and_bridge(
    dir: &std::path::Path,
    checkout: &std::path::Path,
    runner: std::sync::Arc<SequentialMockSlurm>,
) -> Result<
    (
        crate::projects::ProjectRegistry,
        crate::slurm::SlurmClusterBridge,
    ),
    String,
> {
    let db = dir.join("impl.sqlite");
    let enroll_path = dir.join("enrollment.json");
    let inv_path = dir.join("inventory.json");
    let slurm_work = dir.join("slurm-work");
    std::fs::create_dir_all(&slurm_work).map_err(|err| err.to_string())?;

    let enrollment = kiln_impl_core::Enrollment {
        repositories: std::collections::BTreeSet::from(["onixresearch/kiln".to_owned()]),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };
    let cfg_json = serde_json::json!({
        "schema": "kiln.fleet.v1",
        "machine": "coord",
        "listen": ["127.0.0.1:0"],
        "peers": {},
        "operators": ["coord"],
        "tailscale": "/bin/true",
        "implementer": { "database": db, "enrollment": enroll_path },
        "inventory": inv_path,
        "dispatch": { "enabled": false, "kinds": [] },
    });
    let config = crate::config::FleetConfig::from_json(cfg_json.to_string().as_bytes())?;
    let registry = crate::projects::ProjectRegistry::load(&config, &enrollment)?;
    registry
        .enroll(
            "onixresearch/kiln",
            Some("kiln"),
            Some(checkout),
            crate::projects::ProjectMode::Dispatchable,
            1_000,
        )
        .map_err(|err| format!("{err:?}"))?;

    let slurm_cfg = crate::config::SlurmFleetConfig {
        enabled: true,
        cluster: "test-cluster".to_owned(),
        default_partition: "cpu".to_owned(),
        allowed_partitions: vec!["cpu".to_owned()],
        account: None,
        qos: None,
        sbatch: std::path::PathBuf::from("/usr/bin/sbatch"),
        squeue: std::path::PathBuf::from("/usr/bin/squeue"),
        scancel: std::path::PathBuf::from("/usr/bin/scancel"),
        sacct: std::path::PathBuf::from("/usr/bin/sacct"),
        sinfo: std::path::PathBuf::from("/usr/bin/sinfo"),
        work_dir: slurm_work,
        max_cpus: 32,
        max_memory_mb: 65_536,
        max_gpus: 0,
        max_time_limit_minutes: 1_440,
        max_in_flight: 16,
        gres_gpu_prefix: None,
    };
    let bridge = crate::slurm::SlurmClusterBridge::with_runner(
        Some(slurm_cfg),
        runner as std::sync::Arc<dyn crate::slurm::SlurmCommandRunner>,
    );
    Ok((registry, bridge))
}
