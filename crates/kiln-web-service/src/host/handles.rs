const ENTROPY_DOMAIN: &[u8] = b"kiln-web-service/host-deterministic-entropy/v1";

/// Explicit wall and monotonic millisecond clock capability.
#[derive(Clone)]
pub struct Clock {
    source: ClockSource,
}

#[derive(Clone)]
enum ClockSource {
    System {
        wall_ms: fn() -> u64,
        mono_ms: fn() -> u64,
    },
    Fixed {
        wall_ms: u64,
        mono_ms: u64,
    },
    Stepped {
        wall_ms: std::sync::Arc<std::sync::atomic::AtomicU64>,
        mono_ms: std::sync::Arc<std::sync::atomic::AtomicU64>,
        step_ms: u64,
    },
}

impl std::fmt::Debug for Clock {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Clock")
    }
}

impl Clock {
    #[must_use]
    pub const fn from_fns(wall_ms: fn() -> u64, mono_ms: fn() -> u64) -> Self {
        Self {
            source: ClockSource::System { wall_ms, mono_ms },
        }
    }

    #[must_use]
    pub const fn fixed(wall_ms: u64, mono_ms: u64) -> Self {
        Self {
            source: ClockSource::Fixed { wall_ms, mono_ms },
        }
    }

    #[must_use]
    pub fn stepped(start_wall_ms: u64, start_mono_ms: u64, step_ms: u64) -> Self {
        Self {
            source: ClockSource::Stepped {
                wall_ms: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(start_wall_ms)),
                mono_ms: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(start_mono_ms)),
                step_ms,
            },
        }
    }

    fn sample_ms(&self, is_wall: bool) -> u64 {
        match &self.source {
            ClockSource::System { wall_ms, mono_ms } => {
                if is_wall {
                    wall_ms()
                } else {
                    mono_ms()
                }
            }
            ClockSource::Fixed { wall_ms, mono_ms } => {
                if is_wall {
                    *wall_ms
                } else {
                    *mono_ms
                }
            }
            ClockSource::Stepped {
                wall_ms,
                mono_ms,
                step_ms,
            } => {
                let counter = if is_wall { wall_ms } else { mono_ms };
                counter.fetch_add(*step_ms, std::sync::atomic::Ordering::Relaxed)
            }
        }
    }

    #[must_use]
    pub fn wall_ms(&self) -> u64 {
        self.sample_ms(true)
    }

    #[must_use]
    pub fn mono_ms(&self) -> u64 {
        self.sample_ms(false)
    }
}

/// Explicit process environment and working-directory capability.
#[derive(Clone)]
pub struct ProcessEnv {
    source: EnvSource,
}

#[derive(Clone)]
enum EnvSource {
    System {
        var_os: fn(&std::ffi::OsStr) -> Option<std::ffi::OsString>,
        current_dir: fn() -> std::io::Result<std::path::PathBuf>,
    },
    Static {
        vars: std::sync::Arc<std::collections::BTreeMap<String, String>>,
        cwd: std::sync::Arc<std::path::PathBuf>,
    },
}

impl std::fmt::Debug for ProcessEnv {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ProcessEnv")
    }
}

impl ProcessEnv {
    #[must_use]
    pub const fn from_fns(
        var_os: fn(&std::ffi::OsStr) -> Option<std::ffi::OsString>,
        current_dir: fn() -> std::io::Result<std::path::PathBuf>,
    ) -> Self {
        Self {
            source: EnvSource::System {
                var_os,
                current_dir,
            },
        }
    }

    #[must_use]
    pub fn from_map(
        vars: std::collections::BTreeMap<String, String>,
        cwd: std::path::PathBuf,
    ) -> Self {
        Self {
            source: EnvSource::Static {
                vars: std::sync::Arc::new(vars),
                cwd: std::sync::Arc::new(cwd),
            },
        }
    }

    #[must_use]
    pub fn var_os(&self, key: &std::ffi::OsStr) -> Option<std::ffi::OsString> {
        match &self.source {
            EnvSource::System { var_os, .. } => var_os(key),
            EnvSource::Static { vars, .. } => key
                .to_str()
                .and_then(|name| vars.get(name))
                .map(std::ffi::OsString::from),
        }
    }

    #[must_use]
    pub fn var(&self, key: &str) -> Option<String> {
        self.var_os(std::ffi::OsStr::new(key))
            .and_then(|value| value.into_string().ok())
    }

    pub fn current_dir(&self) -> std::io::Result<std::path::PathBuf> {
        match &self.source {
            EnvSource::System { current_dir, .. } => current_dir(),
            EnvSource::Static { cwd, .. } => Ok((**cwd).clone()),
        }
    }
}

/// Explicit cryptographic/deterministic byte-generation capability.
#[derive(Clone)]
pub struct Entropy {
    source: EntropySource,
}

#[derive(Clone)]
enum EntropySource {
    System {
        fill: fn(&mut [u8]) -> Result<(), String>,
    },
    Deterministic {
        counter: std::sync::Arc<std::sync::atomic::AtomicU64>,
    },
}

impl std::fmt::Debug for Entropy {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Entropy")
    }
}

impl Entropy {
    #[must_use]
    pub const fn from_fn(fill: fn(&mut [u8]) -> Result<(), String>) -> Self {
        Self {
            source: EntropySource::System { fill },
        }
    }

    #[must_use]
    pub fn deterministic(seed: u64) -> Self {
        Self {
            source: EntropySource::Deterministic {
                counter: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(seed)),
            },
        }
    }

    pub fn fill(&self, buf: &mut [u8]) -> Result<(), String> {
        match &self.source {
            EntropySource::System { fill } => fill(buf),
            EntropySource::Deterministic { counter } => {
                fill_blake3_stream(counter, buf);
                Ok(())
            }
        }
    }
}

/// Combined composition-root capabilities installed once by binary `main()`.
#[derive(Clone, Debug)]
pub struct Caps {
    pub clock: Clock,
    pub env: ProcessEnv,
    pub entropy: Entropy,
}

pub(super) fn fill_blake3_stream(counter: &std::sync::atomic::AtomicU64, buf: &mut [u8]) {
    for chunk in buf.chunks_mut(blake3::OUT_LEN) {
        let block = counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut hasher = blake3::Hasher::new();
        hasher.update(ENTROPY_DOMAIN);
        hasher.update(&block.to_le_bytes());
        let digest = hasher.finalize();
        if let Some(src) = digest.as_bytes().get(..chunk.len()) {
            chunk.copy_from_slice(src);
        }
    }
}
