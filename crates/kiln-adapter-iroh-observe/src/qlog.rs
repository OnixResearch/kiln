use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use iroh::endpoint::QlogFileFactory;

use crate::{ObserveError, ObserveResult};

pub const MAX_QLOG_TRACE_BYTES: usize = 1_048_576;
pub const MAX_QLOG_FILES: usize = 16;
const QLOG_RECORD_SEPARATOR: u8 = 0x1e;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QlogCaptureConfig {
    pub dir: PathBuf,
    pub prefix: String,
    pub max_trace_bytes: usize,
    pub max_files: usize,
}

impl QlogCaptureConfig {
    #[must_use]
    pub fn new(dir: impl Into<PathBuf>, prefix: impl Into<String>) -> Self {
        Self {
            dir: dir.into(),
            prefix: prefix.into(),
            max_trace_bytes: MAX_QLOG_TRACE_BYTES,
            max_files: MAX_QLOG_FILES,
        }
    }

    #[must_use]
    pub fn with_max_trace_bytes(mut self, max_trace_bytes: usize) -> Self {
        self.max_trace_bytes = max_trace_bytes;
        self
    }

    #[must_use]
    pub fn with_max_files(mut self, max_files: usize) -> Self {
        self.max_files = max_files;
        self
    }

    pub fn admit(&self) -> ObserveResult<()> {
        let encoded = self.dir.as_os_str().as_encoded_bytes();
        let unsafe_component = encoded
            .split(|byte| *byte == b'/')
            .any(|component| component == b"." || component == b"..");
        if !self.dir.is_absolute()
            || unsafe_component
            || encoded.contains(&0)
            || self.prefix.is_empty()
            || self.prefix.contains('/')
            || self.prefix.contains('\0')
            || self.max_trace_bytes == 0
            || self.max_trace_bytes > MAX_QLOG_TRACE_BYTES
            || self.max_files == 0
            || self.max_files > MAX_QLOG_FILES
        {
            return Err(ObserveError::new(
                "invalid_qlog_config",
                "Iroh observation qlog capture config is invalid",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundedQlogTrace {
    pub file_name: String,
    pub bytes: Vec<u8>,
    pub original_bytes: usize,
    pub truncated: bool,
}

// r[impl kiln.n0.iroh15.qlog]
#[derive(Clone, Debug)]
pub struct BoundedQlogCapture {
    config: QlogCaptureConfig,
}

impl BoundedQlogCapture {
    pub fn new(config: QlogCaptureConfig) -> ObserveResult<Self> {
        config.admit()?;
        fs::create_dir_all(&config.dir).map_err(|_| {
            ObserveError::new(
                "iroh_qlog_io",
                "Iroh observation qlog directory could not be created",
            )
        })?;
        Ok(Self { config })
    }

    #[must_use]
    pub fn config(&self) -> &QlogCaptureConfig {
        &self.config
    }

    #[must_use]
    pub fn factory(&self) -> QlogFileFactory {
        QlogFileFactory::new(self.config.dir.clone()).with_prefix(self.config.prefix.clone())
    }

    pub fn collect_and_bound(&self) -> ObserveResult<Vec<BoundedQlogTrace>> {
        let entries = fs::read_dir(&self.config.dir).map_err(|_| {
            ObserveError::new("iroh_qlog_io", "Iroh observation qlog directory unreadable")
        })?;
        let mut files: Vec<(String, PathBuf)> = Vec::new();
        let expected_prefix = format!("{}-", self.config.prefix);
        for entry in entries {
            let entry = entry.map_err(|_| {
                ObserveError::new("iroh_qlog_io", "Iroh observation qlog entry unreadable")
            })?;
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            if !name.starts_with(&expected_prefix) || !name.ends_with(".qlog") {
                continue;
            }
            let path = entry.path();
            if fs::symlink_metadata(&path)
                .map_err(|_| {
                    ObserveError::new("iroh_qlog_io", "Iroh observation qlog metadata unreadable")
                })?
                .is_file()
            {
                files.push((name.to_owned(), path));
            }
        }
        files.sort_by(|left, right| left.0.cmp(&right.0));
        if files.len() > self.config.max_files {
            let excess = files.len() - self.config.max_files;
            for (_, path) in files.drain(..excess) {
                let _ = fs::remove_file(path);
            }
        }
        let mut traces = Vec::with_capacity(files.len());
        for (file_name, path) in files {
            let bounded = bound_qlog_file(&path, self.config.max_trace_bytes)?;
            traces.push(BoundedQlogTrace {
                file_name,
                bytes: bounded.bytes,
                original_bytes: bounded.original_bytes,
                truncated: bounded.truncated,
            });
        }
        Ok(traces)
    }
}

struct BoundedBytes {
    bytes: Vec<u8>,
    original_bytes: usize,
    truncated: bool,
}

fn bound_qlog_file(path: &Path, max_trace_bytes: usize) -> ObserveResult<BoundedBytes> {
    let raw = fs::read(path)
        .map_err(|_| ObserveError::new("iroh_qlog_io", "Iroh observation qlog file unreadable"))?;
    let original_bytes = raw.len();
    if original_bytes <= max_trace_bytes {
        return Ok(BoundedBytes {
            bytes: raw,
            original_bytes,
            truncated: false,
        });
    }
    let slice = raw.get(..max_trace_bytes).unwrap_or(&[]);
    let cut = match slice
        .iter()
        .rposition(|byte| *byte == QLOG_RECORD_SEPARATOR)
    {
        Some(position) if position > 0 => position,
        _ => max_trace_bytes,
    };
    let bounded = slice.get(..cut).unwrap_or(slice).to_vec();
    let mut file = OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(path)
        .map_err(|_| {
            ObserveError::new("iroh_qlog_io", "Iroh observation qlog file not writable")
        })?;
    file.write_all(&bounded)
        .map_err(|_| ObserveError::new("iroh_qlog_io", "Iroh observation qlog write failed"))?;
    file.flush()
        .map_err(|_| ObserveError::new("iroh_qlog_io", "Iroh observation qlog flush failed"))?;
    Ok(BoundedBytes {
        bytes: bounded,
        original_bytes,
        truncated: true,
    })
}
