//! Opt-in Hetzner Cloud (`hcloud` `rustls-tls`) compute provisioner configuration and runtime bridge.

mod driver;

pub use self::driver::HetznerCloudProvisioner;

const MAX_HCLOUD_SERVER_TYPE_BYTES: usize = 64;
const MAX_HCLOUD_IMAGE_BYTES: usize = 128;
const MAX_HCLOUD_LOCATION_BYTES: usize = 64;
const MAX_HCLOUD_NAME_PREFIX_BYTES: usize = 32;
const MAX_HCLOUD_SSH_KEYS: usize = 16;
const MAX_HCLOUD_SSH_KEY_BYTES: usize = 128;
const DEFAULT_HCLOUD_NAME_PREFIX: &str = "kiln-worker";

/// Validated configuration for the opt-in [`HetznerCloudProvisioner`] (`hcloud` `rustls-tls`).
#[derive(Clone, PartialEq, Eq)]
pub struct HetznerCloudConfig {
    pub api_token: zeroize::Zeroizing<String>,
    pub server_type: String,
    pub image: String,
    pub location: Option<String>,
    pub name_prefix: String,
    pub ssh_keys: Vec<String>,
    pub base_url: Option<String>,
    pub max_workers: u32,
    pub unit_cost_cents_per_hour: u64,
    pub max_hourly_budget_cents: u64,
}

impl std::fmt::Debug for HetznerCloudConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HetznerCloudConfig")
            .field("api_token", &"<redacted>")
            .field("server_type", &self.server_type)
            .field("image", &self.image)
            .field("location", &self.location)
            .field("name_prefix", &self.name_prefix)
            .field("ssh_keys_len", &self.ssh_keys.len())
            .field("base_url", &self.base_url)
            .field("max_workers", &self.max_workers)
            .field("unit_cost_cents_per_hour", &self.unit_cost_cents_per_hour)
            .field("max_hourly_budget_cents", &self.max_hourly_budget_cents)
            .finish()
    }
}

impl Default for HetznerCloudConfig {
    fn default() -> Self {
        Self {
            api_token: zeroize::Zeroizing::new(String::new()),
            server_type: String::new(),
            image: String::new(),
            location: None,
            name_prefix: DEFAULT_HCLOUD_NAME_PREFIX.to_owned(),
            ssh_keys: Vec::new(),
            base_url: None,
            max_workers: kiln_fleet_core::autoscaler::MAX_POOL_WORKERS,
            unit_cost_cents_per_hour: 1,
            max_hourly_budget_cents: kiln_fleet_core::autoscaler::MAX_HOURLY_BUDGET_CENTS,
        }
    }
}

fn valid_dns_label_token(value: &str, max_bytes: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_bytes
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && value
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && value
            .bytes()
            .last()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

fn valid_image_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_HCLOUD_IMAGE_BYTES
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

pub(super) fn validate_hcloud_config(config: &HetznerCloudConfig) -> Result<(), String> {
    let token = config.api_token.trim();
    if token.is_empty() || token.chars().any(char::is_control) {
        return Err(
            "hcloud_config: api_token must be non-empty and free of control characters".into(),
        );
    }
    if !valid_dns_label_token(&config.server_type, MAX_HCLOUD_SERVER_TYPE_BYTES) {
        return Err(format!(
            "hcloud_config: invalid server_type '{}' (expected lowercase ASCII alphanumeric/hyphen RFC-1123 token)",
            config.server_type
        ));
    }
    if !valid_image_token(&config.image) {
        return Err(format!("hcloud_config: invalid image '{}'", config.image));
    }
    if let Some(location) = &config.location
        && !valid_dns_label_token(location, MAX_HCLOUD_LOCATION_BYTES)
    {
        return Err(format!("hcloud_config: invalid location '{location}'"));
    }
    if !valid_dns_label_token(&config.name_prefix, MAX_HCLOUD_NAME_PREFIX_BYTES) {
        return Err(format!(
            "hcloud_config: invalid name_prefix '{}'",
            config.name_prefix
        ));
    }
    validate_hcloud_keys_and_bounds(config)
}

fn validate_hcloud_keys_and_bounds(config: &HetznerCloudConfig) -> Result<(), String> {
    if config.ssh_keys.len() > MAX_HCLOUD_SSH_KEYS {
        return Err(format!(
            "hcloud_config: ssh_keys count exceeds limit {MAX_HCLOUD_SSH_KEYS}"
        ));
    }
    for key in &config.ssh_keys {
        if key.is_empty()
            || key.len() > MAX_HCLOUD_SSH_KEY_BYTES
            || key.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(format!("hcloud_config: invalid ssh_key entry '{key}'"));
        }
    }
    if let Some(url) = &config.base_url {
        let trimmed = url.trim();
        if (!trimmed.starts_with("https://") && !trimmed.starts_with("http://"))
            || trimmed.chars().any(char::is_control)
        {
            return Err(format!("hcloud_config: invalid base_url '{url}'"));
        }
    }
    let max_pool = kiln_fleet_core::autoscaler::MAX_POOL_WORKERS;
    if config.max_workers == 0 || config.max_workers > max_pool {
        return Err(format!(
            "hcloud_config: max_workers must lie within 1..={max_pool}"
        ));
    }
    if config.unit_cost_cents_per_hour == 0 {
        return Err("hcloud_config: unit_cost_cents_per_hour must be >= 1".into());
    }
    let max_budget = kiln_fleet_core::autoscaler::MAX_HOURLY_BUDGET_CENTS;
    if config.max_hourly_budget_cents == 0 || config.max_hourly_budget_cents > max_budget {
        return Err(format!(
            "hcloud_config: max_hourly_budget_cents must lie within 1..={max_budget}"
        ));
    }
    Ok(())
}

pub(super) fn block_on_hcloud<F, T>(fut: F) -> Result<T, String>
where
    F: std::future::Future<Output = T> + Send,
    T: Send,
{
    if tokio::runtime::Handle::try_current().is_ok() {
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let rt = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(|e| format!("hcloud_runtime: cannot build tokio runtime: {e}"))?;
                    Ok(rt.block_on(fut))
                })
                .join()
                .map_err(|_| "hcloud_runtime: worker thread aborted".to_owned())?
        })
    } else {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("hcloud_runtime: cannot build tokio runtime: {e}"))?;
        Ok(rt.block_on(fut))
    }
}
