use std::collections::BTreeMap;
use std::time::Instant;

use kiln_ci_core::discovery::{
    CacheAdvisory, DiscoveryReducer, ReadyDerivation, SealedDiscovery, StreamDiscoveryBounds,
    WireAttributeRecord, WireCompletionMarker, WireDiscoveryEvent, WireEvalErrorRecord,
    WireProgressRecord,
};
use kiln_provider_api::{PortFailure, PortResult};
use kiln_types::ContentId;
use serde::Deserialize;
use serde_json::Value;

use crate::profile::NixEvalLimits;

const CANONICAL_STORE_DIR: &str = "/nix/store";
const STREAM_CHUNK_BYTES: usize = 16_384;

/// Named byte and admission bounds for [`StreamingNixEvalDecoder`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StreamingDecoderConfig {
    pub max_line_bytes: usize,
    pub max_total_stdout_bytes: usize,
    pub bounds: StreamDiscoveryBounds,
}

/// Process exit observation passed when finalizing a streaming evaluation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StreamProcessExit {
    pub exit_status: Option<i32>,
    pub signal: Option<i32>,
}

/// Shell telemetry recorded alongside a streaming `nix-eval-jobs` replay.
///
/// Telemetry fields are strictly excluded from canonical BLAKE3 manifest identity.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StreamRunMetrics {
    pub admitted_records: usize,
    pub deduplicated_realizations: usize,
    pub ready_emitted_before_seal: usize,
    pub total_bytes: usize,
    pub time_to_first_ready_ms: Option<u64>,
    pub total_duration_ms: u64,
    pub peak_rss_kib: Option<u64>,
}

/// Complete result of a sealed streaming `nix-eval-jobs` discovery run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StreamingDiscoveryOutcome {
    pub sealed: SealedDiscovery,
    pub ready_emitted: Vec<ReadyDerivation>,
    pub metrics: StreamRunMetrics,
}

/// Bounded streaming decoder bridging `nix-eval-jobs` NDJSON output directly
/// into [`kiln_ci_core::discovery::DiscoveryReducer`].
///
/// Emits [`ReadyDerivation`] batches incrementally as soon as admitted input
/// edges clear, without waiting for evaluation EOF, and refuses to mint
/// [`SealedDiscovery`] unless the process exits cleanly with status 0 and no
/// truncated trailing bytes.
// r[impl kiln.ci.discovery.sealed]
// r[impl kiln.ci.discovery.canonical]
#[derive(Debug)]
pub struct StreamingNixEvalDecoder {
    max_line_bytes: usize,
    max_total_stdout_bytes: usize,
    reducer: DiscoveryReducer,
    pending: Vec<u8>,
    total_bytes: usize,
    admitted_records: usize,
}

impl StreamingNixEvalDecoder {
    pub fn new(
        source_identity: ContentId,
        max_line_bytes: usize,
        max_total_stdout_bytes: usize,
        bounds: StreamDiscoveryBounds,
    ) -> PortResult<Self> {
        if max_line_bytes == 0 || max_total_stdout_bytes < max_line_bytes {
            return Err(PortFailure::domain(
                "nix_eval_stream_limits",
                "nix_eval.stream.limits",
                "streaming line and stdout byte bounds must be positive and consistent",
            ));
        }
        let reducer =
            DiscoveryReducer::new(source_identity, bounds).map_err(PortFailure::Domain)?;
        Ok(Self {
            max_line_bytes,
            max_total_stdout_bytes,
            reducer,
            pending: Vec::new(),
            total_bytes: 0,
            admitted_records: 0,
        })
    }

    pub fn from_limits(source_identity: ContentId, limits: NixEvalLimits) -> PortResult<Self> {
        let bounds = StreamDiscoveryBounds {
            max_records: limits.max_records,
            max_realizations: limits.max_records,
            max_eval_errors: limits.max_job_errors,
            max_attr_path_depth: StreamDiscoveryBounds::DEFAULT.max_attr_path_depth,
            max_attr_segment_bytes: StreamDiscoveryBounds::DEFAULT.max_attr_segment_bytes,
            max_outputs_per_attr: limits.max_outputs_per_job,
            max_input_edges_per_drv: limits.max_dependencies_per_job,
            max_error_bytes: limits.max_diagnostic_bytes,
            max_payload_bytes: limits.max_line_bytes,
        };
        Self::new(
            source_identity,
            limits.max_line_bytes,
            limits.max_total_stdout_bytes,
            bounds,
        )
    }

    #[must_use]
    pub const fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    #[must_use]
    pub const fn admitted_records(&self) -> usize {
        self.admitted_records
    }

    #[must_use]
    pub fn deduplicated_realizations(&self) -> usize {
        self.reducer.deduplicated_realization_count()
    }

    /// Feed the next stdout byte chunk from `nix-eval-jobs` and return any
    /// deduplicated derivations that immediately became ready to build.
    pub fn push_chunk(&mut self, chunk: &[u8]) -> PortResult<Vec<ReadyDerivation>> {
        self.total_bytes = self.total_bytes.checked_add(chunk.len()).ok_or_else(|| {
            PortFailure::domain(
                "nix_eval_stream_overflow",
                "nix_eval.stream",
                "streaming stdout byte count overflowed",
            )
        })?;
        if self.total_bytes > self.max_total_stdout_bytes {
            return Err(PortFailure::domain(
                "nix_eval_stream_bound",
                "nix_eval.stream",
                "streaming stdout exceeds its named total byte bound",
            ));
        }

        let mut ready_batch = Vec::new();
        let mut cursor = chunk;

        // If we have buffered partial-line bytes, complete that line first.
        if !self.pending.is_empty() {
            if let Some(newline) = cursor.iter().position(|byte| *byte == b'\n') {
                let prefix = cursor.get(..newline).ok_or_else(|| {
                    PortFailure::domain(
                        "nix_eval_line_slice",
                        "nix_eval.stream.line",
                        "failed to bound incoming stream line",
                    )
                })?;
                if self.pending.len().saturating_add(prefix.len()) > self.max_line_bytes {
                    return Err(PortFailure::domain(
                        "nix_eval_line_bound",
                        "nix_eval.stream.line",
                        "streaming record line exceeds its named byte bound",
                    ));
                }
                self.pending.extend_from_slice(prefix);
                let line = std::mem::take(&mut self.pending);
                self.admit_line(&line, &mut ready_batch)?;
                cursor = cursor.get(newline.saturating_add(1)..).unwrap_or_default();
            } else {
                if self.pending.len().saturating_add(cursor.len()) > self.max_line_bytes {
                    return Err(PortFailure::domain(
                        "nix_eval_line_bound",
                        "nix_eval.stream.line",
                        "streaming record line exceeds its named byte bound",
                    ));
                }
                self.pending.extend_from_slice(cursor);
                return Ok(ready_batch);
            }
        }

        // Fast path: scan complete lines directly from `cursor` without extra copies.
        while let Some(newline) = cursor.iter().position(|byte| *byte == b'\n') {
            let line = cursor.get(..newline).ok_or_else(|| {
                PortFailure::domain(
                    "nix_eval_line_slice",
                    "nix_eval.stream.line",
                    "failed to bound incoming stream line",
                )
            })?;
            self.admit_line(line, &mut ready_batch)?;
            cursor = cursor.get(newline.saturating_add(1)..).unwrap_or_default();
        }

        if !cursor.is_empty() {
            if cursor.len() > self.max_line_bytes {
                return Err(PortFailure::domain(
                    "nix_eval_line_bound",
                    "nix_eval.stream.line",
                    "streaming record line exceeds its named byte bound",
                ));
            }
            self.pending.extend_from_slice(cursor);
        }

        Ok(ready_batch)
    }

    /// Notify the underlying reducer that `drv_path` has been realized so
    /// waiting downstream derivations become dispatchable immediately.
    pub fn mark_derivation_realized(&mut self, drv_path: &str) -> PortResult<Vec<ReadyDerivation>> {
        self.reducer
            .mark_derivation_realized(drv_path)
            .map_err(PortFailure::Domain)
    }

    /// Finalize discovery after the `nix-eval-jobs` process exits.
    ///
    /// Fails closed on any signal (including SIGKILL), non-zero exit status,
    /// truncated partial line, unresolved input edges, or prior admission error.
    pub fn finish_process(
        mut self,
        exit_status: Option<i32>,
        signal: Option<i32>,
    ) -> PortResult<SealedDiscovery> {
        if !self.pending.is_empty() {
            return Err(PortFailure::domain(
                "nix_eval_stream_truncated",
                "nix_eval.stream",
                "nix-eval-jobs stream ended mid-record without a newline",
            ));
        }
        if signal.is_some() {
            let _ = self
                .reducer
                .push_event(WireDiscoveryEvent::Complete(WireCompletionMarker {
                    exit_status: -1,
                    evaluator_eof_clean: false,
                    expected_record_count: None,
                }));
            return Err(PortFailure::domain(
                "nix_eval_process_signalled",
                "nix_eval.process",
                "nix-eval-jobs terminated by signal before clean completion",
            ));
        }
        let Some(status) = exit_status else {
            return Err(PortFailure::domain(
                "nix_eval_process_unknown",
                "nix_eval.process",
                "nix-eval-jobs exit status is unavailable; discovery cannot seal",
            ));
        };
        if status != 0 {
            let _ = self
                .reducer
                .push_event(WireDiscoveryEvent::Complete(WireCompletionMarker {
                    exit_status: status,
                    evaluator_eof_clean: false,
                    expected_record_count: None,
                }));
            return Err(PortFailure::domain(
                "nix_eval_nonzero_exit",
                "nix_eval.process",
                "nix-eval-jobs exited with non-zero status; discovery cannot seal",
            ));
        }
        let _ = self
            .reducer
            .push_event(WireDiscoveryEvent::Complete(WireCompletionMarker {
                exit_status: 0,
                evaluator_eof_clean: true,
                expected_record_count: Some(self.admitted_records),
            }))
            .map_err(PortFailure::Domain)?;
        self.reducer.seal().map_err(PortFailure::Domain)
    }

    fn admit_line(
        &mut self,
        line: &[u8],
        ready_batch: &mut Vec<ReadyDerivation>,
    ) -> PortResult<()> {
        if line.is_empty() || line.len() > self.max_line_bytes {
            return Err(PortFailure::domain(
                "nix_eval_line_bound",
                "nix_eval.stream.line",
                "stream record line is empty or exceeds its named byte bound",
            ));
        }
        let event = parse_nix_eval_line(line)?;
        let counts_as_record = matches!(
            event,
            WireDiscoveryEvent::Attribute(_) | WireDiscoveryEvent::EvalError(_)
        );
        let step = self
            .reducer
            .push_event(event)
            .map_err(PortFailure::Domain)?;
        if counts_as_record {
            self.admitted_records = self.admitted_records.saturating_add(1);
        }
        ready_batch.extend(step.newly_ready);
        Ok(())
    }
}

/// Stream a complete byte buffer of `nix-eval-jobs` NDJSON output in fixed
/// chunks, invoking `on_ready` incrementally as derivations become ready.
pub fn stream_nix_eval_bytes(
    source_identity: ContentId,
    config: StreamingDecoderConfig,
    stdout: &[u8],
    exit: StreamProcessExit,
    mut on_ready: impl FnMut(&[ReadyDerivation]),
) -> PortResult<StreamingDiscoveryOutcome> {
    let started = Instant::now();
    let mut decoder = StreamingNixEvalDecoder::new(
        source_identity,
        config.max_line_bytes,
        config.max_total_stdout_bytes,
        config.bounds,
    )?;
    let mut ready_emitted = Vec::new();
    let mut time_to_first_ready_ms: Option<u64> = None;

    for chunk in stdout.chunks(STREAM_CHUNK_BYTES) {
        let ready = decoder.push_chunk(chunk)?;
        if !ready.is_empty() {
            if time_to_first_ready_ms.is_none() {
                time_to_first_ready_ms =
                    Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX));
            }
            on_ready(&ready);
            ready_emitted.extend(ready);
        }
    }

    let total_bytes = decoder.total_bytes();
    let admitted_records = decoder.admitted_records();
    let ready_emitted_before_seal = ready_emitted.len();
    let sealed = decoder.finish_process(exit.exit_status, exit.signal)?;
    let total_duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

    Ok(StreamingDiscoveryOutcome {
        metrics: StreamRunMetrics {
            admitted_records,
            deduplicated_realizations: sealed.deduplicated_realization_count(),
            ready_emitted_before_seal,
            total_bytes,
            time_to_first_ready_ms,
            total_duration_ms,
            peak_rss_kib: read_peak_rss_kib(),
        },
        sealed,
        ready_emitted,
    })
}

#[derive(Debug, Deserialize)]
struct NixEvalStreamProgress {
    evaluated: u64,
    #[serde(rename = "totalHint", default)]
    total_hint: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct NixEvalStreamError {
    #[serde(default)]
    attr: Option<String>,
    #[serde(rename = "attrPath", default)]
    attr_path: Vec<String>,
    #[serde(default)]
    system: Option<String>,
    error: String,
    #[serde(default = "default_true")]
    fatal: bool,
    #[serde(default = "default_true")]
    required: bool,
    #[serde(rename = "progressSeq", default)]
    progress_seq: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct NixEvalStreamAttribute {
    #[serde(default)]
    attr: Option<String>,
    #[serde(rename = "attrPath", default)]
    attr_path: Vec<String>,
    #[serde(rename = "storeDir", default = "default_store_dir")]
    store_dir: String,
    system: String,
    #[serde(rename = "drvPath")]
    drv_path: String,
    outputs: BTreeMap<String, Option<String>>,
    #[serde(rename = "inputDrvs", default)]
    input_drvs: BTreeMap<String, Vec<String>>,
    #[serde(default = "default_true")]
    required: bool,
    #[serde(rename = "isCached", default)]
    is_cached: Option<bool>,
    #[serde(rename = "cacheStatus", default)]
    cache_status: Option<String>,
    #[serde(rename = "progressSeq", default)]
    progress_seq: Option<u64>,
}

fn parse_nix_eval_line(line: &[u8]) -> PortResult<WireDiscoveryEvent> {
    let value: Value = serde_json::from_slice(line).map_err(|_| {
        PortFailure::domain(
            "nix_eval_record_json",
            "nix_eval.stream.record",
            "streaming record line is not valid JSON",
        )
    })?;
    let object = value.as_object().ok_or_else(|| {
        PortFailure::domain(
            "nix_eval_record_shape",
            "nix_eval.stream.record",
            "streaming record line is not a JSON object",
        )
    })?;

    if object.contains_key("evaluated")
        && !object.contains_key("drvPath")
        && !object.contains_key("error")
    {
        let progress: NixEvalStreamProgress = serde_json::from_value(value).map_err(|_| {
            PortFailure::domain(
                "nix_eval_progress_schema",
                "nix_eval.stream.progress",
                "streaming progress record differs from admitted schema",
            )
        })?;
        return Ok(WireDiscoveryEvent::Progress(WireProgressRecord {
            evaluated: progress.evaluated,
            total_hint: progress.total_hint,
        }));
    }

    if object.contains_key("error") {
        let record: NixEvalStreamError = serde_json::from_value(value).map_err(|_| {
            PortFailure::domain(
                "nix_eval_error_schema",
                "nix_eval.stream.error",
                "streaming job error record differs from admitted schema",
            )
        })?;
        let attr_path = resolve_attr_path(record.attr_path, record.attr)?;
        return Ok(WireDiscoveryEvent::EvalError(WireEvalErrorRecord {
            attr_path,
            system: record.system,
            error: record.error,
            fatal: record.fatal,
            required: record.required,
            live_progress_seq: record.progress_seq,
        }));
    }

    if object.contains_key("drvPath") {
        let record: NixEvalStreamAttribute = serde_json::from_value(value).map_err(|_| {
            PortFailure::domain(
                "nix_eval_job_schema",
                "nix_eval.stream.job",
                "streaming job record differs from admitted schema",
            )
        })?;
        if record.store_dir != CANONICAL_STORE_DIR {
            return Err(PortFailure::domain(
                "nix_eval_store_dir",
                "nix_eval.stream.job.storeDir",
                "streaming job storeDir must be canonical /nix/store",
            ));
        }
        let attr_path = resolve_attr_path(record.attr_path, record.attr)?;
        let mut outputs = BTreeMap::new();
        for (name, maybe_path) in record.outputs {
            let path = maybe_path.ok_or_else(|| {
                PortFailure::domain(
                    "nix_eval_output_missing",
                    "nix_eval.stream.job.outputs",
                    "streaming job output path is null or missing",
                )
            })?;
            outputs.insert(name, path);
        }
        let input_drv_paths: Vec<String> = record.input_drvs.into_keys().collect();
        let cache_hint = parse_cache_hint(record.cache_status.as_deref(), record.is_cached)?;
        return Ok(WireDiscoveryEvent::Attribute(WireAttributeRecord {
            attr_path,
            system: record.system,
            drv_path: record.drv_path,
            outputs,
            input_drv_paths,
            required: record.required,
            cache_hint,
            live_progress_seq: record.progress_seq,
        }));
    }

    Err(PortFailure::domain(
        "nix_eval_record_kind",
        "nix_eval.stream.record",
        "streaming record is neither an attribute job, an eval error, nor progress",
    ))
}

fn resolve_attr_path(attr_path: Vec<String>, attr: Option<String>) -> PortResult<Vec<String>> {
    if !attr_path.is_empty() {
        return Ok(attr_path);
    }
    if let Some(attr) = attr
        && !attr.is_empty()
    {
        return Ok(attr.split('.').map(ToString::to_string).collect());
    }
    Err(PortFailure::domain(
        "nix_eval_attr_path_missing",
        "nix_eval.stream.attrPath",
        "streaming record lacks a non-empty attrPath",
    ))
}

fn parse_cache_hint(
    status: Option<&str>,
    is_cached: Option<bool>,
) -> PortResult<Option<CacheAdvisory>> {
    match (status, is_cached) {
        (None, None) => Ok(None),
        (Some("cached"), Some(true)) | (Some("cached"), None) | (None, Some(true)) => {
            Ok(Some(CacheAdvisory::Cached))
        }
        (Some("local"), Some(true)) | (Some("local"), None) => Ok(Some(CacheAdvisory::Local)),
        (Some("notBuilt"), Some(false)) | (Some("notBuilt"), None) | (None, Some(false)) => {
            Ok(Some(CacheAdvisory::NotBuilt))
        }
        _ => Err(PortFailure::domain(
            "nix_eval_cache_conflict",
            "nix_eval.stream.job.cache",
            "streaming cache status fields conflict or use an unknown class",
        )),
    }
}

fn read_peak_rss_kib() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmHWM:") {
                let kib = rest.split_whitespace().next()?;
                return kib.parse::<u64>().ok();
            }
        }
        None
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

const fn default_true() -> bool {
    true
}

fn default_store_dir() -> String {
    CANONICAL_STORE_DIR.to_string()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use kiln_ci_core::discovery::{
        AttributeRowOutcome, DiscoveryGateStatus, RealizationKey, RealizationProvenance,
        StreamDiscoveryBounds, reduce_discovery_gate, reduce_sealed_gate,
    };
    use kiln_types::{BLAKE3_HEX_BYTES, ContentId};

    use super::{
        StreamProcessExit, StreamingDecoderConfig, StreamingNixEvalDecoder, stream_nix_eval_bytes,
    };

    fn source_id(byte: &str) -> ContentId {
        ContentId::from_blake3_hex(byte.repeat(BLAKE3_HEX_BYTES)).unwrap_or_else(|_| unreachable!())
    }

    fn shuffle<T>(items: &mut [T], mut seed: u64) {
        let len = items.len();
        for i in (1..len).rev() {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let j = usize::try_from(seed >> 33).unwrap_or(0) % (i + 1);
            items.swap(i, j);
        }
    }

    // r[verify kiln.ci.discovery.canonical]
    // r[verify kiln.ci.discovery.canonical.scenario]
    #[test]
    fn replaying_50k_plus_shuffled_nix_eval_jobs_streams_yields_identical_manifest_and_metrics() {
        const UNIQUE_ATTRS: usize = 40_000;
        const ALIAS_ATTRS: usize = 10_000;
        const EVAL_ERRORS: usize = 2_000;
        let systems = ["x86_64-linux", "aarch64-linux", "aarch64-darwin"];

        let mut lines = Vec::with_capacity(UNIQUE_ATTRS + ALIAS_ATTRS + EVAL_ERRORS);
        for i in 0..UNIQUE_ATTRS {
            let sys = *systems.get(i % systems.len()).unwrap_or(&"x86_64-linux");
            let dep_json = if i >= 500 && i % 25 == 0 {
                let dep = i - 500;
                format!(
                    r#"{{"/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-pkg-{dep:06}.drv":["out"]}}"#
                )
            } else {
                "{}".to_string()
            };
            lines.push(format!(
                r#"{{"attrPath":["packages","{sys}","pkg-{i:06}"],"system":"{sys}","drvPath":"/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-pkg-{i:06}.drv","outputs":{{"out":"/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-pkg-{i:06}"}},"inputDrvs":{dep_json},"required":true}}"#
            ));
        }
        for i in 0..ALIAS_ATTRS {
            let target = i * 4;
            let sys = *systems
                .get(target % systems.len())
                .unwrap_or(&"x86_64-linux");
            let dep_json = if target >= 500 && target % 25 == 0 {
                let dep = target - 500;
                format!(
                    r#"{{"/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-pkg-{dep:06}.drv":["out"]}}"#
                )
            } else {
                "{}".to_string()
            };
            lines.push(format!(
                r#"{{"attrPath":["aliases","{sys}","alias-{i:06}"],"system":"{sys}","drvPath":"/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-pkg-{target:06}.drv","outputs":{{"out":"/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-pkg-{target:06}"}},"inputDrvs":{dep_json},"required":false}}"#
            ));
        }
        for i in 0..EVAL_ERRORS {
            let sys = *systems.get(i % systems.len()).unwrap_or(&"x86_64-linux");
            lines.push(format!(
                r#"{{"attrPath":["broken","{sys}","err-{i:06}"],"system":"{sys}","error":"eval failed for {i}","fatal":false,"required":false}}"#
            ));
        }
        assert!(lines.len() >= 52_000);

        let mut lines_a = lines.clone();
        let mut lines_b = lines;
        shuffle(&mut lines_a, 0x1111_2222_3333_4444);
        shuffle(&mut lines_b, 0x9999_8888_7777_6666);

        // Interleave live progress lines in order A only; manifest digest MUST still match order B.
        let mut bytes_a = Vec::with_capacity(lines_a.len() * 240);
        for (idx, line) in lines_a.iter().enumerate() {
            if idx % 5_000 == 0 {
                bytes_a.extend_from_slice(
                    format!(r#"{{"evaluated":{idx},"totalHint":52000}}"#).as_bytes(),
                );
                bytes_a.push(b'\n');
            }
            bytes_a.extend_from_slice(line.as_bytes());
            bytes_a.push(b'\n');
        }
        let mut bytes_b = Vec::with_capacity(lines_b.len() * 240);
        for line in &lines_b {
            bytes_b.extend_from_slice(line.as_bytes());
            bytes_b.push(b'\n');
        }

        let max_stdout = bytes_a.len().max(bytes_b.len()) + 65_536;
        let config = StreamingDecoderConfig {
            max_line_bytes: 65_536,
            max_total_stdout_bytes: max_stdout,
            bounds: StreamDiscoveryBounds::DEFAULT,
        };
        let clean_exit = StreamProcessExit {
            exit_status: Some(0),
            signal: None,
        };
        let mut callback_ready_a = 0_usize;
        let outcome_a =
            stream_nix_eval_bytes(source_id("e"), config, &bytes_a, clean_exit, |batch| {
                callback_ready_a = callback_ready_a.saturating_add(batch.len());
            })
            .unwrap_or_else(|error| unreachable!("{error:?}"));

        let outcome_b = stream_nix_eval_bytes(source_id("e"), config, &bytes_b, clean_exit, |_| {})
            .unwrap_or_else(|error| unreachable!("{error:?}"));

        assert_eq!(
            outcome_a.sealed.manifest_digest(),
            outcome_b.sealed.manifest_digest()
        );
        assert_eq!(outcome_a.metrics.deduplicated_realizations, UNIQUE_ATTRS);
        assert_eq!(outcome_b.metrics.deduplicated_realizations, UNIQUE_ATTRS);
        assert_eq!(outcome_a.metrics.admitted_records, 52_000);
        assert_eq!(outcome_b.metrics.admitted_records, 52_000);
        assert!(callback_ready_a > 0);
        assert!(outcome_a.metrics.time_to_first_ready_ms.is_some());
        assert_eq!(
            outcome_a.metrics.ready_emitted_before_seal,
            callback_ready_a
        );
    }

    // r[verify kiln.ci.discovery.sealed]
    // r[verify kiln.ci.discovery.sealed.scenario]
    #[test]
    fn sigkill_and_truncated_eof_fail_closed_and_block_green_gate() {
        let valid_line = br#"{"attrPath":["packages","x86_64-linux","app"],"system":"x86_64-linux","drvPath":"/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-app.drv","outputs":{"out":"/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-app"}}"#;
        let mut sigkill_stream = valid_line.to_vec();
        sigkill_stream.push(b'\n');

        let config = StreamingDecoderConfig {
            max_line_bytes: 65_536,
            max_total_stdout_bytes: 1_048_576,
            bounds: StreamDiscoveryBounds::DEFAULT,
        };
        let sigkill_res = stream_nix_eval_bytes(
            source_id("f"),
            config,
            &sigkill_stream,
            StreamProcessExit {
                exit_status: None,
                signal: Some(9), // SIGKILL
            },
            |_| {},
        );
        assert!(sigkill_res.is_err());

        // Truncated EOF (mid-JSON line without newline).
        let truncated_stream = br#"{"attrPath":["packages","x86_64-linux","app"],"system":"x86_64-linux","drvPath":"/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-app.drv","outputs":{"out":"/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-app"}}
{"attrPath":["packages","x86_64-linux","cut"#;
        let truncated_res = stream_nix_eval_bytes(
            source_id("f"),
            config,
            truncated_stream,
            StreamProcessExit {
                exit_status: Some(0),
                signal: None,
            },
            |_| {},
        );
        assert!(truncated_res.is_err());

        let gate = reduce_discovery_gate(None, &BTreeMap::new());
        assert!(!gate.is_green());
        assert!(matches!(gate, DiscoveryGateStatus::Incomplete { .. }));
    }

    #[test]
    fn rejects_conflicting_duplicates_missing_deps_and_oversized_lines() {
        // Conflicting duplicate record in NDJSON stream.
        let conflict_stream = br#"{"attrPath":["packages","x86_64-linux","dup"],"system":"x86_64-linux","drvPath":"/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-v1.drv","outputs":{"out":"/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-v1"}}
{"attrPath":["packages","x86_64-linux","dup"],"system":"x86_64-linux","drvPath":"/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-v2.drv","outputs":{"out":"/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-v2"}}
"#;
        let config = StreamingDecoderConfig {
            max_line_bytes: 65_536,
            max_total_stdout_bytes: 1_048_576,
            bounds: StreamDiscoveryBounds::DEFAULT,
        };
        let clean_exit = StreamProcessExit {
            exit_status: Some(0),
            signal: None,
        };
        assert!(
            stream_nix_eval_bytes(source_id("a"), config, conflict_stream, clean_exit, |_| {})
                .is_err()
        );

        // Missing dependency edge fails at seal.
        let missing_dep_stream = br#"{"attrPath":["packages","x86_64-linux","app"],"system":"x86_64-linux","drvPath":"/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-app.drv","outputs":{"out":"/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-app"},"inputDrvs":{"/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-missing.drv":["out"]}}
"#;
        assert!(
            stream_nix_eval_bytes(
                source_id("b"),
                config,
                missing_dep_stream,
                clean_exit,
                |_| {},
            )
            .is_err()
        );

        // Oversized line rejected immediately before JSON parsing.
        let mut decoder =
            StreamingNixEvalDecoder::new(source_id("c"), 64, 1_024, StreamDiscoveryBounds::DEFAULT)
                .unwrap_or_else(|_| unreachable!());
        assert!(decoder.push_chunk(&[b'a'; 128]).is_err());

        // Incremental unblocking via mark_derivation_realized + green sealed gate.
        let mut decoder = StreamingNixEvalDecoder::new(
            source_id("d"),
            65_536,
            1_048_576,
            StreamDiscoveryBounds::DEFAULT,
        )
        .unwrap_or_else(|_| unreachable!());
        let first = decoder
            .push_chunk(
                br#"{"attrPath":["packages","x86_64-linux","app"],"system":"x86_64-linux","drvPath":"/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-app.drv","outputs":{"out":"/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-app"},"inputDrvs":{"/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-lib.drv":["out"]}}
{"attrPath":["packages","x86_64-linux","lib"],"system":"x86_64-linux","drvPath":"/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-lib.drv","outputs":{"out":"/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-lib"}}
"#,
            )
            .unwrap_or_else(|error| unreachable!("{error:?}"));
        assert_eq!(first.len(), 1);
        let unblocked = decoder
            .mark_derivation_realized("/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-lib.drv")
            .unwrap_or_else(|error| unreachable!("{error:?}"));
        assert_eq!(unblocked.len(), 1);
        let sealed = decoder
            .finish_process(Some(0), None)
            .unwrap_or_else(|error| unreachable!("{error:?}"));
        let mut evidence = BTreeMap::new();
        for key in [
            RealizationKey::new("/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-lib.drv", "out"),
            RealizationKey::new("/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-app.drv", "out"),
        ] {
            evidence.insert(
                key,
                AttributeRowOutcome::Realized {
                    provenance: RealizationProvenance::BuiltLocal {
                        store_uri: "daemon".to_string(),
                    },
                    nar_sha256: "e".repeat(64),
                    nar_size: 512,
                },
            );
        }
        assert!(reduce_sealed_gate(&sealed, &evidence).is_green());
    }
}
