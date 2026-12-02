mod child;
mod read;

pub(crate) const MAX_CHUNK_BYTES: usize = 65_536;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stream {
    Stdout,
    Stderr,
}

impl Stream {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Stdout => "stdout",
            Self::Stderr => "stderr",
        }
    }
}

pub(crate) struct Chunk {
    pub(crate) stream: Stream,
    pub(crate) bytes: Vec<u8>,
    pub(crate) truncated: bool,
}

pub(crate) struct Endpoints {
    // Private directory owns both listeners until all readers have joined.
    _root: tempfile::TempDir,
    _metrics: tempfile::TempDir,
    pub(crate) stdout: std::os::unix::net::UnixListener,
    pub(crate) stderr: std::os::unix::net::UnixListener,
    pub(crate) stdout_path: std::path::PathBuf,
    pub(crate) stderr_path: std::path::PathBuf,
    pub(crate) usage_path: std::path::PathBuf,
}

impl Endpoints {
    pub(crate) fn new() -> Result<Self, String> {
        // Keep AF_UNIX paths short even when the admitted checkout path is long.
        // tempfile creates the directory mode 0700 atomically.
        let root = tempfile::Builder::new()
            .prefix("kiln-stream-")
            .tempdir_in("/tmp")
            .map_err(|_| "worker stream directory failed")?;
        let stdout_path = root.path().join("out");
        let stderr_path = root.path().join("err");
        let metrics = tempfile::Builder::new()
            .prefix("kiln-metrics-")
            .tempdir_in("/tmp")
            .map_err(|_| "worker metrics directory failed")?;
        let usage_path = metrics.path().join("usage");
        let stdout = std::os::unix::net::UnixListener::bind(&stdout_path)
            .map_err(|_| "worker stdout endpoint failed")?;
        let stderr = std::os::unix::net::UnixListener::bind(&stderr_path)
            .map_err(|_| "worker stderr endpoint failed")?;
        for listener in [&stdout, &stderr] {
            listener
                .set_nonblocking(true)
                .map_err(|_| "worker endpoint mode failed")?;
        }
        Ok(Self {
            _root: root,
            _metrics: metrics,
            stdout,
            stderr,
            stdout_path,
            stderr_path,
            usage_path,
        })
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ResourceRecord {
    pub(crate) exit_code: i32,
    pub(crate) cpu_time_us: u64,
    pub(crate) peak_memory_bytes: u64,
}

pub(crate) struct HelperSpec<'a> {
    pub(crate) stdout: &'a std::path::Path,
    pub(crate) stderr: &'a std::path::Path,
    pub(crate) program: &'a std::path::Path,
    pub(crate) argv: &'a [String],
    pub(crate) usage: &'a std::path::Path,
    pub(crate) limits: Option<&'a crate::execution::IsolationPolicy>,
}

pub(crate) struct ReadSpec<'a> {
    pub(crate) listener: &'a std::os::unix::net::UnixListener,
    pub(crate) stream: Stream,
    pub(crate) limit: usize,
    pub(crate) chunk_bytes: usize,
    pub(crate) teardown_ms: u64,
    pub(crate) done: &'a std::sync::atomic::AtomicBool,
    pub(crate) clock: crate::host::Clock,
}

pub(crate) fn child_main(arguments: impl Iterator<Item = std::ffi::OsString>) -> i32 {
    child::run_main(arguments)
}

pub(crate) fn entry_command() -> Result<(std::path::PathBuf, Vec<std::ffi::OsString>), String> {
    child::entry_command()
}

pub(crate) fn helper_command(
    spec: &HelperSpec<'_>,
) -> Result<(std::path::PathBuf, Vec<std::ffi::OsString>), String> {
    child::helper_command(spec)
}

pub(crate) fn read_stream(
    spec: &ReadSpec<'_>,
    sender: std::sync::mpsc::SyncSender<Chunk>,
) -> Result<bounded_exec_core::CapturedOutput, String> {
    read::drain(spec, sender)
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "exec adapter launched only by worker process tests"]
    fn child_entry() {
        let mut arguments = std::env::args_os();
        while arguments.next().is_some_and(|argument| argument != "--") {}
        std::process::exit(super::child_main(arguments));
    }
}
