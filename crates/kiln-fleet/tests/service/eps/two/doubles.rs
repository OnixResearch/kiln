#[derive(Debug)]
pub(crate) struct DagSlurmStub {
    pub(crate) next_job_id: std::sync::atomic::AtomicU64,
    pub(crate) sbatch_args: std::sync::Mutex<Vec<Vec<String>>>,
}

impl DagSlurmStub {
    pub(crate) fn new(start_job_id: u64) -> Self {
        Self {
            next_job_id: std::sync::atomic::AtomicU64::new(start_job_id),
            sbatch_args: std::sync::Mutex::new(Vec::new()),
        }
    }
}

impl kiln_fleet::slurm::SlurmCommandRunner for DagSlurmStub {
    fn run(
        &self,
        program: &std::path::Path,
        args: &[String],
        _current_dir: &std::path::Path,
        _stdin: Option<&[u8]>,
    ) -> Result<kiln_fleet::slurm::SlurmCommandOutput, String> {
        let bin = program
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        match bin {
            "sinfo" => Ok(kiln_fleet::slurm::SlurmCommandOutput {
                exit_code: Some(0),
                stdout: "cpu|up|0/4/0/4|0/64/0/64|infinite|(null)\n".to_owned(),
                stderr: String::new(),
            }),
            "squeue" => Ok(kiln_fleet::slurm::SlurmCommandOutput {
                exit_code: Some(0),
                stdout: String::new(),
                stderr: String::new(),
            }),
            "sbatch" => {
                if let Ok(mut guard) = self.sbatch_args.lock() {
                    guard.push(args.to_vec());
                }
                let id = self
                    .next_job_id
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(kiln_fleet::slurm::SlurmCommandOutput {
                    exit_code: Some(0),
                    stdout: format!("{id};onix-hpc\n"),
                    stderr: String::new(),
                })
            }
            other => Err(format!("unexpected binary {other}")),
        }
    }
}

pub(crate) fn seed_cairn_change(
    checkout: &std::path::Path,
    change_id: &str,
    has_design: bool,
    tasks: Option<&str>,
    deps: &[&str],
) -> crate::support::harness::TestResult {
    let dir = checkout.join(".cairn").join("changes").join(change_id);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(
        dir.join("proposal.md"),
        format!("# Proposal: {change_id}\n\nShip {change_id}.\n"),
    )?;
    if has_design {
        std::fs::write(dir.join("design.md"), format!("# Design: {change_id}\n"))?;
    }
    if let Some(tasks_md) = tasks {
        std::fs::write(dir.join("tasks.md"), tasks_md)?;
    }
    if !deps.is_empty() {
        std::fs::write(
            dir.join("dependencies.json"),
            serde_json::to_vec(&serde_json::json!({ "depends_on": deps }))?,
        )?;
    }
    Ok(())
}

pub(crate) struct ScriptedTransport {
    pub(crate) responses: std::sync::Mutex<Vec<kiln_provider_api::PortResult<Vec<u8>>>>,
    pub(crate) requests: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
}

impl kiln_adapter_linear::mirror::LinearMirrorTransport for ScriptedTransport {
    fn post_graphql(&self, payload: &serde_json::Value) -> kiln_provider_api::PortResult<Vec<u8>> {
        if let Ok(mut guard) = self.requests.lock() {
            guard.push(payload.clone());
        }
        let Ok(mut guard) = self.responses.lock() else {
            return Err(kiln_provider_api::PortFailure::Infrastructure(
                kiln_provider_api::InfrastructureFailure {
                    code: "lock_poisoned".to_owned(),
                    message: "responses mutex poisoned".to_owned(),
                },
            ));
        };
        if guard.is_empty() {
            return Err(kiln_provider_api::PortFailure::Infrastructure(
                kiln_provider_api::InfrastructureFailure {
                    code: "linear_server_error".to_owned(),
                    message: "simulated 503".to_owned(),
                },
            ));
        }
        guard.remove(0)
    }
}

pub(crate) fn json_port_ok(value: &serde_json::Value) -> kiln_provider_api::PortResult<Vec<u8>> {
    serde_json::to_vec(value).map_err(|err| {
        kiln_provider_api::PortFailure::Infrastructure(kiln_provider_api::InfrastructureFailure {
            code: "encode_error".to_owned(),
            message: err.to_string(),
        })
    })
}
