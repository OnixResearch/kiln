//! Shared fixtures and test modules for the Slurm HPC bridge.

mod chaining;
mod flow;
mod inspect;
mod tabular;

#[derive(Debug)]
pub(super) struct MockRunner {
    pub(super) sinfo_stdout: String,
    pub(super) squeue_stdout: String,
    pub(super) sbatch_stdout: String,
    pub(super) sinfo_calls: std::sync::atomic::AtomicUsize,
    pub(super) squeue_calls: std::sync::atomic::AtomicUsize,
    pub(super) sbatch_args: std::sync::Mutex<Vec<Vec<String>>>,
    pub(super) scancel_args: std::sync::Mutex<Vec<Vec<String>>>,
}

impl MockRunner {
    pub(super) fn new(sinfo: &str, squeue: &str, sbatch: &str) -> Self {
        Self {
            sinfo_stdout: sinfo.to_owned(),
            squeue_stdout: squeue.to_owned(),
            sbatch_stdout: sbatch.to_owned(),
            sinfo_calls: std::sync::atomic::AtomicUsize::new(0),
            squeue_calls: std::sync::atomic::AtomicUsize::new(0),
            sbatch_args: std::sync::Mutex::new(Vec::new()),
            scancel_args: std::sync::Mutex::new(Vec::new()),
        }
    }
}

impl super::SlurmCommandRunner for MockRunner {
    fn run(
        &self,
        program: &std::path::Path,
        args: &[String],
        _current_dir: &std::path::Path,
        _stdin: Option<&[u8]>,
    ) -> Result<super::SlurmCommandOutput, String> {
        let bin = program
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        match bin {
            "sinfo" => {
                self.sinfo_calls
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(super::SlurmCommandOutput {
                    exit_code: Some(0),
                    stdout: self.sinfo_stdout.clone(),
                    stderr: String::new(),
                })
            }
            "squeue" => {
                self.squeue_calls
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(super::SlurmCommandOutput {
                    exit_code: Some(0),
                    stdout: self.squeue_stdout.clone(),
                    stderr: String::new(),
                })
            }
            "sbatch" => {
                if let Ok(mut guard) = self.sbatch_args.lock() {
                    guard.push(args.to_vec());
                }
                Ok(super::SlurmCommandOutput {
                    exit_code: Some(0),
                    stdout: self.sbatch_stdout.clone(),
                    stderr: String::new(),
                })
            }
            "scancel" => {
                if let Ok(mut guard) = self.scancel_args.lock() {
                    guard.push(args.to_vec());
                }
                Ok(super::SlurmCommandOutput {
                    exit_code: Some(0),
                    stdout: String::new(),
                    stderr: String::new(),
                })
            }
            other => Err(format!("unexpected mock binary {other}")),
        }
    }
}

pub(super) fn test_config(work_dir: std::path::PathBuf) -> crate::config::SlurmFleetConfig {
    crate::config::SlurmFleetConfig {
        enabled: true,
        cluster: "onix-hpc".to_owned(),
        default_partition: "gpu-a100".to_owned(),
        allowed_partitions: vec!["gpu-a100".to_owned(), "cpu".to_owned()],
        account: Some("research".to_owned()),
        qos: Some("normal".to_owned()),
        sbatch: std::path::PathBuf::from("/usr/bin/sbatch"),
        squeue: std::path::PathBuf::from("/usr/bin/squeue"),
        scancel: std::path::PathBuf::from("/usr/bin/scancel"),
        sacct: std::path::PathBuf::from("/usr/bin/sacct"),
        sinfo: std::path::PathBuf::from("/usr/bin/sinfo"),
        work_dir,
        max_cpus: 32,
        max_memory_mb: 65_536,
        max_gpus: 4,
        max_time_limit_minutes: 1_440,
        max_in_flight: 8,
        gres_gpu_prefix: Some("gpu:a100".to_owned()),
    }
}
