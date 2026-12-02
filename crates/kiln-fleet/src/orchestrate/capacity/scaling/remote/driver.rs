//! Opt-in Hetzner Cloud [`super::super::types::ComputeProvisioner`] implementation.

use super::super::types::ComputeProvisioner;

/// Opt-in Hetzner Cloud [`super::super::types::ComputeProvisioner`] backed by `hcloud` (`rustls-tls`).
///
/// Invoked only after pure `plan_compute_scale` emits `ScaleUp` or `ScaleDown`,
/// failing closed on missing token/config, capacity overflow, or hourly budget
/// violations before issuing cloud API calls.
pub struct HetznerCloudProvisioner {
    config: super::HetznerCloudConfig,
    client_config: hcloud::apis::configuration::Configuration,
    lock: std::sync::Mutex<()>,
    next_seq: std::sync::atomic::AtomicU64,
}

impl std::fmt::Debug for HetznerCloudProvisioner {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HetznerCloudProvisioner")
            .field("config", &self.config)
            .field("client_config", &"<redacted>")
            .finish()
    }
}

impl HetznerCloudProvisioner {
    /// Construct a validated [`HetznerCloudProvisioner`] failing closed on
    /// missing API token, invalid server type/image/location, or invalid bounds.
    ///
    /// # Errors
    /// Returns a diagnostic string when `config` fails validation.
    pub fn new(config: super::HetznerCloudConfig) -> Result<Self, String> {
        super::validate_hcloud_config(&config)?;
        let mut client_config = hcloud::apis::configuration::Configuration {
            bearer_access_token: Some(config.api_token.trim().to_owned()),
            ..hcloud::apis::configuration::Configuration::default()
        };
        if let Some(base_url) = &config.base_url {
            let normalized = base_url.trim().trim_end_matches('/').to_owned();
            client_config
                .base_path_mapping
                .insert("https://api.hetzner.cloud/v1".to_owned(), normalized);
        }
        Ok(Self {
            config,
            client_config,
            lock: std::sync::Mutex::new(()),
            next_seq: std::sync::atomic::AtomicU64::new(1),
        })
    }

    /// Return the validated provisioner configuration (API token redacted in `Debug`).
    #[must_use]
    pub const fn config(&self) -> &super::HetznerCloudConfig {
        &self.config
    }

    /// Verify that adding `delta` workers on top of `current_workers` satisfies
    /// both `max_workers` and `max_hourly_budget_cents` before issuing API calls.
    ///
    /// # Errors
    /// Returns a diagnostic string when capacity or hourly budget would be exceeded.
    pub fn validate_scale_up_budget(
        &self,
        current_workers: u32,
        delta: u32,
    ) -> Result<u64, String> {
        if delta == 0 {
            return Err("autoscaler_scale_up: delta must be at least 1".into());
        }
        let next_workers = current_workers
            .checked_add(delta)
            .ok_or_else(|| "hcloud_capacity: worker count overflow".to_owned())?;
        let hard_cap = self
            .config
            .max_workers
            .min(kiln_fleet_core::autoscaler::MAX_POOL_WORKERS);
        if next_workers > hard_cap {
            return Err(format!(
                "hcloud_capacity: scaling by {delta} from {current_workers} exceeds max_workers ({hard_cap})"
            ));
        }
        let projected_hourly_cents = u64::from(next_workers)
            .checked_mul(self.config.unit_cost_cents_per_hour)
            .ok_or_else(|| "hcloud_budget: hourly cost calculation overflow".to_owned())?;
        if projected_hourly_cents > self.config.max_hourly_budget_cents {
            return Err(format!(
                "hcloud_budget_exceeded: projected hourly cost {projected_hourly_cents} cents exceeds max_hourly_budget_cents ({})",
                self.config.max_hourly_budget_cents
            ));
        }
        Ok(projected_hourly_cents)
    }

    fn build_server_name(&self, pool_id: &str, now_ms: u64) -> String {
        let seq = self
            .next_seq
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let sanitized_pool: String = pool_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .take(16)
            .collect();
        let trimmed_pool = sanitized_pool.trim_matches('-');
        let pool_part = if trimmed_pool.is_empty() {
            "pool"
        } else {
            trimmed_pool
        };
        format!("{}-{pool_part}-{now_ms}-{seq}", self.config.name_prefix)
    }

    fn list_pool_servers(&self, pool_id: &str) -> Result<Vec<hcloud::models::Server>, String> {
        let label_selector = format!("kiln_pool={pool_id},kiln_managed=true");
        let client = self.client_config.clone();
        let response = super::block_on_hcloud(async move {
            hcloud::apis::servers_api::list_servers(
                &client,
                hcloud::apis::servers_api::ListServersParams {
                    label_selector: Some(label_selector),
                    ..hcloud::apis::servers_api::ListServersParams::default()
                },
            )
            .await
        })?
        .map_err(|e| format!("hcloud_api_error: list_servers failed: {e}"))?;
        Ok(response.servers)
    }

    fn create_pool_server(&self, pool_id: &str, now_ms: u64) -> Result<String, String> {
        let server_name = self.build_server_name(pool_id, now_ms);
        let mut labels = std::collections::HashMap::new();
        labels.insert("kiln_pool".to_owned(), pool_id.to_owned());
        labels.insert("kiln_managed".to_owned(), "true".to_owned());

        let mut req = hcloud::models::CreateServerRequest::new(
            self.config.image.clone(),
            server_name,
            self.config.server_type.clone(),
        );
        req.location = self.config.location.clone();
        req.labels = Some(labels);
        if !self.config.ssh_keys.is_empty() {
            req.ssh_keys = Some(self.config.ssh_keys.clone());
        }

        let client = self.client_config.clone();
        let created = super::block_on_hcloud(async move {
            hcloud::apis::servers_api::create_server(
                &client,
                hcloud::apis::servers_api::CreateServerParams {
                    create_server_request: req,
                },
            )
            .await
        })?
        .map_err(|e| format!("hcloud_api_error: create_server failed: {e}"))?;
        Ok(created.server.name)
    }
}

impl ComputeProvisioner for HetznerCloudProvisioner {
    fn kind(&self) -> kiln_fleet_core::autoscaler::ComputeProviderKind {
        kiln_fleet_core::autoscaler::ComputeProviderKind::CloudApi
    }

    fn scale_up(
        &self,
        pool_id: &str,
        delta: u32,
        now_ms: u64,
    ) -> Result<super::super::types::ProvisionedWorkers, String> {
        super::super::types::validate_pool_id(pool_id)?;
        super::validate_hcloud_config(&self.config)?;
        let _ = self.validate_scale_up_budget(0, delta)?;
        let _guard = self
            .lock
            .lock()
            .map_err(|_| "hcloud_lock: provisioner lock poisoned".to_owned())?;

        let existing = self.list_pool_servers(pool_id)?;
        let existing_count = u32::try_from(existing.len())
            .map_err(|_| "hcloud_capacity: active server count exceeds u32".to_owned())?;
        let _ = self.validate_scale_up_budget(existing_count, delta)?;

        let capacity = usize::try_from(delta)
            .map_err(|_| "hcloud_capacity: scale_up delta exceeds usize".to_owned())?;
        let mut provisioned_ids = Vec::with_capacity(capacity);
        for _ in 0..delta {
            provisioned_ids.push(self.create_pool_server(pool_id, now_ms)?);
        }

        Ok(super::super::types::ProvisionedWorkers {
            pool_id: pool_id.to_owned(),
            provider: kiln_fleet_core::autoscaler::ComputeProviderKind::CloudApi,
            worker_ids: provisioned_ids,
            provisioned_ms: now_ms,
        })
    }

    fn scale_down(&self, pool_id: &str, delta: u32, _now_ms: u64) -> Result<Vec<String>, String> {
        super::super::types::validate_pool_id(pool_id)?;
        super::validate_hcloud_config(&self.config)?;
        if delta == 0 {
            return Err("autoscaler_scale_down: delta must be at least 1".into());
        }
        let _guard = self
            .lock
            .lock()
            .map_err(|_| "hcloud_lock: provisioner lock poisoned".to_owned())?;

        let mut servers = self.list_pool_servers(pool_id)?;
        let requested = usize::try_from(delta)
            .map_err(|_| "autoscaler_scale_down: delta exceeds usize".to_owned())?;
        if requested > servers.len() {
            return Err(format!(
                "autoscaler_scale_down: requested retirement of {delta} hcloud servers in pool '{pool_id}', but only {} exist",
                servers.len()
            ));
        }

        servers.sort_by_key(|server| std::cmp::Reverse(server.id));
        let mut retired = Vec::with_capacity(requested);
        for server in servers.into_iter().take(requested) {
            let server_id = server.id;
            let server_name = server.name;
            let client = self.client_config.clone();
            let _ = super::block_on_hcloud(async move {
                hcloud::apis::servers_api::delete_server(
                    &client,
                    hcloud::apis::servers_api::DeleteServerParams { id: server_id },
                )
                .await
            })?
            .map_err(|e| format!("hcloud_api_error: delete_server({server_id}) failed: {e}"))?;
            retired.push(server_name);
        }
        Ok(retired)
    }
}
