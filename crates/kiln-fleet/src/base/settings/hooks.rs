/// Static per-user `hc` terminal connection profile (`kiln.fleet.v1`).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UserHcConnectionConfig {
    pub owner: String,
    pub label: String,
    pub executable: std::path::PathBuf,
    #[serde(
        default = "crate::runtime::default_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub socket_path: Option<std::path::PathBuf>,
    #[serde(
        default = "crate::runtime::default_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub herdr_machine: Option<String>,
    #[serde(
        default = "crate::runtime::default_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub machine: Option<String>,
    #[serde(
        default = "crate::runtime::default_empty_map",
        skip_serializing_if = "std::collections::BTreeMap::is_empty"
    )]
    pub environment: std::collections::BTreeMap<String, String>,
}

impl UserHcConnectionConfig {
    /// Validate one static per-user `hc` connection profile.
    ///
    /// # Errors
    /// Returns the first violated constraint.
    pub fn validate(&self, id: &str) -> Result<(), String> {
        let parsed_id = kiln_fleet_core::wire_types::HcConnectionId::parse(id)
            .map_err(|err| format!("user_hc_connections.{id}: {err}"))?;
        if parsed_id.is_all() {
            return Err("user_hc_connections cannot use reserved id `all`".to_owned());
        }
        let _owner = kiln_fleet_core::wire_types::TenantId::parse(&self.owner)
            .map_err(|err| format!("user_hc_connections.{id}.owner: {err}"))?;
        let trimmed_label = self.label.trim();
        if trimmed_label.is_empty()
            || trimmed_label.len() > super::MAX_HC_CONNECTION_LABEL_BYTES
            || self.label.chars().any(char::is_control)
        {
            return Err(format!(
                "user_hc_connections.{id}.label must be non-empty single-line text within {} bytes",
                super::MAX_HC_CONNECTION_LABEL_BYTES
            ));
        }
        super::rules::absolute(
            &self.executable,
            &format!("user_hc_connections.{id}.executable"),
        )?;
        if self
            .executable
            .to_string_lossy()
            .chars()
            .any(char::is_control)
        {
            return Err(format!(
                "user_hc_connections.{id}.executable must not contain control characters"
            ));
        }
        self.validate_optional_fields(id)
    }

    fn validate_optional_fields(&self, id: &str) -> Result<(), String> {
        if let Some(socket_path) = &self.socket_path {
            super::rules::absolute(
                socket_path,
                &format!("user_hc_connections.{id}.socket_path"),
            )?;
            if socket_path.to_string_lossy().chars().any(char::is_control) {
                return Err(format!(
                    "user_hc_connections.{id}.socket_path must not contain control characters"
                ));
            }
        }
        if let Some(alias) = &self.herdr_machine
            && !super::rules::valid_herdr_machine_alias(alias)
        {
            return Err(format!(
                "user_hc_connections.{id}.herdr_machine {alias:?} is invalid"
            ));
        }
        if let Some(machine) = &self.machine
            && !super::rules::machine_label(machine)
        {
            return Err(format!(
                "user_hc_connections.{id}.machine {machine:?} is not a valid machine label"
            ));
        }
        if self.environment.len() > super::MAX_HC_CONNECTION_ENV_VARS {
            return Err(format!(
                "user_hc_connections.{id}.environment must define at most {} variables",
                super::MAX_HC_CONNECTION_ENV_VARS
            ));
        }
        for (key, value) in &self.environment {
            if !super::rules::valid_env_key(key) {
                return Err(format!(
                    "user_hc_connections.{id}.environment key {key:?} is invalid"
                ));
            }
            if value.len() > super::MAX_HC_CONNECTION_ENV_VALUE_BYTES
                || value.chars().any(char::is_control)
            {
                return Err(format!(
                    "user_hc_connections.{id}.environment.{key} exceeds bounds or contains control characters"
                ));
            }
        }
        Ok(())
    }
}

/// Optional Slurm cluster integration configuration (`kiln.fleet.v1`).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlurmFleetConfig {
    pub enabled: bool,
    pub cluster: String,
    pub default_partition: String,
    pub allowed_partitions: Vec<String>,
    #[serde(
        default = "crate::runtime::default_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub account: Option<String>,
    #[serde(
        default = "crate::runtime::default_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub qos: Option<String>,
    pub sbatch: std::path::PathBuf,
    pub squeue: std::path::PathBuf,
    pub scancel: std::path::PathBuf,
    pub sacct: std::path::PathBuf,
    pub sinfo: std::path::PathBuf,
    pub work_dir: std::path::PathBuf,
    pub max_cpus: u32,
    pub max_memory_mb: u64,
    pub max_gpus: u32,
    pub max_time_limit_minutes: u32,
    pub max_in_flight: usize,
    #[serde(
        default = "crate::runtime::default_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub gres_gpu_prefix: Option<String>,
}

impl SlurmFleetConfig {
    /// Validate Slurm cluster identifiers, executable paths, and resource bounds.
    ///
    /// # Errors
    /// Returns the first violated constraint.
    pub fn validate(&self) -> Result<(), String> {
        if !super::rules::slurm_identifier(&self.cluster, super::MAX_SLURM_CLUSTER_BYTES) {
            return Err("slurm.cluster must be a valid Slurm identifier".to_owned());
        }
        if !super::rules::slurm_identifier(
            &self.default_partition,
            super::MAX_SLURM_PARTITION_BYTES,
        ) {
            return Err("slurm.default_partition must be a valid Slurm partition name".to_owned());
        }
        if self.allowed_partitions.is_empty()
            || self.allowed_partitions.len() > super::MAX_SLURM_PARTITIONS
        {
            return Err(format!(
                "slurm.allowed_partitions must name 1..={} partitions",
                super::MAX_SLURM_PARTITIONS
            ));
        }
        let mut seen_partitions = std::collections::BTreeSet::new();
        for partition in &self.allowed_partitions {
            if !super::rules::slurm_identifier(partition, super::MAX_SLURM_PARTITION_BYTES)
                || !seen_partitions.insert(partition.as_str())
            {
                return Err(format!(
                    "slurm.allowed_partitions entry {partition:?} is invalid or duplicated"
                ));
            }
        }
        if !seen_partitions.contains(self.default_partition.as_str()) {
            return Err(format!(
                "slurm.default_partition {:?} must appear in slurm.allowed_partitions",
                self.default_partition
            ));
        }
        self.validate_paths_and_bounds()
    }

    fn validate_paths_and_bounds(&self) -> Result<(), String> {
        if let Some(account) = &self.account
            && !super::rules::slurm_identifier(account, super::MAX_SLURM_ACCOUNT_BYTES)
        {
            return Err(format!("slurm.account {account:?} is invalid"));
        }
        if let Some(qos) = &self.qos
            && !super::rules::slurm_identifier(qos, super::MAX_SLURM_QOS_BYTES)
        {
            return Err(format!("slurm.qos {qos:?} is invalid"));
        }
        if let Some(prefix) = &self.gres_gpu_prefix
            && !super::rules::slurm_gres_prefix(prefix)
        {
            return Err(format!("slurm.gres_gpu_prefix {prefix:?} is invalid"));
        }
        for (path, field) in [
            (&self.sbatch, "slurm.sbatch"),
            (&self.squeue, "slurm.squeue"),
            (&self.scancel, "slurm.scancel"),
            (&self.sacct, "slurm.sacct"),
            (&self.sinfo, "slurm.sinfo"),
            (&self.work_dir, "slurm.work_dir"),
        ] {
            super::rules::absolute(path, field)?;
        }
        if self.max_cpus == 0 || self.max_cpus > super::MAX_SLURM_CPUS_LIMIT {
            return Err(format!(
                "slurm.max_cpus must lie within 1..={}",
                super::MAX_SLURM_CPUS_LIMIT
            ));
        }
        if !(super::MIN_SLURM_MEMORY_MB..=super::MAX_SLURM_MEMORY_MB_LIMIT)
            .contains(&self.max_memory_mb)
        {
            return Err(format!(
                "slurm.max_memory_mb must lie within {}..={}",
                super::MIN_SLURM_MEMORY_MB,
                super::MAX_SLURM_MEMORY_MB_LIMIT
            ));
        }
        if self.max_gpus > super::MAX_SLURM_GPUS_LIMIT {
            return Err(format!(
                "slurm.max_gpus must not exceed {}",
                super::MAX_SLURM_GPUS_LIMIT
            ));
        }
        if self.max_time_limit_minutes == 0
            || self.max_time_limit_minutes > super::MAX_SLURM_TIME_LIMIT_MINUTES
        {
            return Err(format!(
                "slurm.max_time_limit_minutes must lie within 1..={}",
                super::MAX_SLURM_TIME_LIMIT_MINUTES
            ));
        }
        if self.max_in_flight == 0 || self.max_in_flight > super::MAX_SLURM_IN_FLIGHT_LIMIT {
            return Err(format!(
                "slurm.max_in_flight must lie within 1..={}",
                super::MAX_SLURM_IN_FLIGHT_LIMIT
            ));
        }
        Ok(())
    }
}
