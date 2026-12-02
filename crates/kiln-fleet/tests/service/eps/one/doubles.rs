#[derive(Debug)]
pub(crate) struct ServiceSlurmStub {
    pub(crate) sinfo_calls: std::sync::atomic::AtomicUsize,
    pub(crate) next_job_id: std::sync::atomic::AtomicU64,
    pub(crate) cancelled_ids: std::sync::Mutex<Vec<String>>,
}

impl ServiceSlurmStub {
    pub(crate) fn new(start_job_id: u64) -> Self {
        Self {
            sinfo_calls: std::sync::atomic::AtomicUsize::new(0),
            next_job_id: std::sync::atomic::AtomicU64::new(start_job_id),
            cancelled_ids: std::sync::Mutex::new(Vec::new()),
        }
    }
}

impl kiln_fleet::slurm::SlurmCommandRunner for ServiceSlurmStub {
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
            "sinfo" => {
                self.sinfo_calls
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(kiln_fleet::slurm::SlurmCommandOutput {
                    exit_code: Some(0),
                    stdout: "gpu-a100*|up|0/2/0/2|0/64/0/64|1-00:00:00|gpu:a100:4\n".to_owned(),
                    stderr: String::new(),
                })
            }
            "squeue" => Ok(kiln_fleet::slurm::SlurmCommandOutput {
                exit_code: Some(0),
                stdout: String::new(),
                stderr: String::new(),
            }),
            "sbatch" => {
                let id = self
                    .next_job_id
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(kiln_fleet::slurm::SlurmCommandOutput {
                    exit_code: Some(0),
                    stdout: format!("{id};onix-hpc\n"),
                    stderr: String::new(),
                })
            }
            "scancel" => {
                if let Ok(mut guard) = self.cancelled_ids.lock() {
                    guard.extend(args.iter().cloned());
                }
                Ok(kiln_fleet::slurm::SlurmCommandOutput {
                    exit_code: Some(0),
                    stdout: String::new(),
                    stderr: String::new(),
                })
            }
            other => Err(format!("unexpected binary {other}")),
        }
    }
}
