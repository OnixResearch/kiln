mod publish;
mod timing;

pub(crate) struct ReportBatch<'a> {
    pub(crate) profile: &'a crate::jobrunner::exec::cfg::WorkerProfile,
    pub(crate) source: &'a kiln_ci_core::source::SourceResolution,
    pub(crate) binding: &'a crate::jobrunner::rpc::http::RunBinding,
    pub(crate) step: &'a crate::jobrunner::exec::cfg::Step,
    pub(crate) checkout: &'a std::path::Path,
}

pub(crate) struct StepClock {
    pub(super) started_at_ms: u64,
    pub(super) started_mono_ms: u64,
    pub(super) clock: crate::host::Clock,
}

pub(crate) struct StepSummary {
    pub(crate) step_index: u32,
    pub(crate) exit_code: i32,
    pub(crate) cpu_time_us: Option<u64>,
    pub(crate) peak_memory_bytes: Option<u64>,
    pub(crate) cache: Vec<crate::cache::CacheObservation>,
}

pub(crate) struct TelemetryTarget<'a> {
    pub(crate) source: &'a kiln_ci_core::source::SourceResolution,
    pub(crate) binding: &'a crate::jobrunner::rpc::http::RunBinding,
    pub(crate) node_id: &'a str,
    pub(crate) sequence: u64,
}
