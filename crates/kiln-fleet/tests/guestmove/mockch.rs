const MOCK_ACCEPT_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(5);
const MOCK_CONN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RestoreMode {
    Succeed,
    FailWith500,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecordedRequest {
    pub method: String,
    pub path: String,
    pub body: Vec<u8>,
}

pub struct MockChServer {
    pub socket_path: std::path::PathBuf,
    recorded: std::sync::Arc<std::sync::Mutex<Vec<RecordedRequest>>>,
    shutdown: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl MockChServer {
    pub fn start(
        dir: &std::path::Path,
        name: &str,
        restore_mode: RestoreMode,
    ) -> Result<Self, String> {
        let socket_path = dir.join(format!("{name}.sock"));
        let listener = std::os::unix::net::UnixListener::bind(&socket_path).map_err(|error| {
            format!(
                "cannot bind mock CH unix socket {}: {error}",
                socket_path.display()
            )
        })?;
        listener
            .set_nonblocking(true)
            .map_err(|error| format!("cannot set mock CH listener nonblocking: {error}"))?;

        let recorded = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let shutdown = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let recorded_bg = std::sync::Arc::clone(&recorded);
        let shutdown_bg = std::sync::Arc::clone(&shutdown);

        let handle = std::thread::spawn(move || {
            while !shutdown_bg.load(std::sync::atomic::Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        if handle_mock_connection(stream, &recorded_bg, restore_mode).is_err() {
                            continue;
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(MOCK_ACCEPT_POLL_INTERVAL);
                    }
                    Err(_) => break,
                }
            }
        });

        Ok(Self {
            socket_path,
            recorded,
            shutdown,
            handle: Some(handle),
        })
    }

    pub fn requests(&self) -> Result<Vec<RecordedRequest>, String> {
        let guard = self
            .recorded
            .lock()
            .map_err(|_| "mock CH server log lock poisoned".to_owned())?;
        Ok(guard.clone())
    }

    pub fn paths(&self) -> Result<Vec<(String, String)>, String> {
        Ok(self
            .requests()?
            .into_iter()
            .map(|req| (req.method, req.path))
            .collect())
    }
}

impl Drop for MockChServer {
    fn drop(&mut self) {
        self.shutdown
            .store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(handle) = self.handle.take()
            && handle.join().is_err()
        {
            // Ignore join error during test teardown.
        }
        if std::fs::remove_file(&self.socket_path).is_err() {
            // Socket may already have been cleaned up.
        }
    }
}

fn handle_mock_connection(
    mut stream: std::os::unix::net::UnixStream,
    recorded: &std::sync::Arc<std::sync::Mutex<Vec<RecordedRequest>>>,
    restore_mode: RestoreMode,
) -> Result<(), String> {
    use std::io::Write as _;

    stream
        .set_nonblocking(false)
        .map_err(|error| format!("set blocking failed: {error}"))?;
    stream
        .set_read_timeout(Some(MOCK_CONN_TIMEOUT))
        .map_err(|error| format!("set read timeout failed: {error}"))?;
    stream
        .set_write_timeout(Some(MOCK_CONN_TIMEOUT))
        .map_err(|error| format!("set write timeout failed: {error}"))?;

    let Some(request) = crate::proto::read_mock_request(&mut stream)? else {
        return Ok(());
    };
    if let Ok(mut guard) = recorded.lock() {
        guard.push(request.clone());
    }
    let response = crate::proto::dispatch_mock_request(&request, restore_mode)?;
    stream
        .write_all(&response)
        .map_err(|error| format!("mock CH write reply failed: {error}"))?;
    stream
        .flush()
        .map_err(|error| format!("mock CH flush reply failed: {error}"))?;
    Ok(())
}
