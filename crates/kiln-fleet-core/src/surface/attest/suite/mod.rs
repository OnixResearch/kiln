use alloc::string::ToString;

mod alpha;
mod beta;
mod delta;
mod epsilon;
mod gamma;

pub(super) const VALID_HEX: &str =
    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

pub(super) fn peer_admin() -> crate::surface::attest::CallerAuthContext<'static> {
    crate::surface::attest::CallerAuthContext::peer_operator("britton@desktop", "desktop")
}

pub(super) fn token_caller<'a>(
    role: crate::tokens::TokenRole,
    allowed_repos: &'a [alloc::string::String],
) -> crate::surface::attest::CallerAuthContext<'a> {
    crate::surface::attest::CallerAuthContext {
        connected: true,
        role,
        is_peer_operator: false,
        principal: "token-user",
        machine: "worker-1",
        allowed_repos,
    }
}

pub(super) fn slurm_ready() -> crate::surface::attest::SlurmReadiness {
    crate::surface::attest::SlurmReadiness {
        configured: true,
        enabled: true,
        active_jobs: 2,
        max_in_flight: 8,
        default_partition: "cpu".to_string(),
        allowed_partitions: alloc::vec!["cpu".to_string(), "gpu-a100".to_string()],
        max_cpus: 32,
        max_gpus: 4,
        max_memory_mb: 65_536,
        max_time_limit_minutes: 1_440,
    }
}
