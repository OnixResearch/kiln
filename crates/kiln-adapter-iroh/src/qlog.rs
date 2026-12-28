use std::path::PathBuf;

use iroh::endpoint::QlogFileFactory;
use kiln_adapter_iroh_observe::qlog as shared_qlog;

use crate::Error;

pub use shared_qlog::{BoundedQlogTrace, MAX_QLOG_FILES, MAX_QLOG_TRACE_BYTES};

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

    fn to_shared(&self) -> shared_qlog::QlogCaptureConfig {
        shared_qlog::QlogCaptureConfig {
            dir: self.dir.clone(),
            prefix: self.prefix.clone(),
            max_trace_bytes: self.max_trace_bytes,
            max_files: self.max_files,
        }
    }

    pub fn admit(&self) -> Result<(), Error> {
        self.to_shared().admit().map_err(|_| Error::InvalidProfile)
    }
}

// r[impl kiln.n0.iroh15.qlog]
#[derive(Clone, Debug)]
pub struct BoundedQlogCapture {
    config: QlogCaptureConfig,
    inner: shared_qlog::BoundedQlogCapture,
}

impl BoundedQlogCapture {
    pub fn new(config: QlogCaptureConfig) -> Result<Self, Error> {
        config.admit()?;
        let inner = shared_qlog::BoundedQlogCapture::new(config.to_shared())
            .map_err(|_| Error::LocalSocket)?;
        Ok(Self { config, inner })
    }

    #[must_use]
    pub fn config(&self) -> &QlogCaptureConfig {
        &self.config
    }

    #[must_use]
    pub fn factory(&self) -> QlogFileFactory {
        self.inner.factory()
    }

    pub fn collect_and_bound(&self) -> Result<Vec<BoundedQlogTrace>, Error> {
        self.inner
            .collect_and_bound()
            .map_err(|_| Error::LocalSocket)
    }
}
