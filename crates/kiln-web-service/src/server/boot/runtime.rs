pub(crate) const ACCEPT_INTERVAL: std::time::Duration = std::time::Duration::from_millis(25);
pub(crate) const FEED_REFRESH_TICK: std::time::Duration = std::time::Duration::from_secs(10);
pub(crate) const MAX_HEADER_FIELDS: usize = 64;
/// Dedicated bounded budget for long-lived SSE streams so open browser tabs
/// never starve short-lived HTTP API requests.
pub(crate) const MAX_SSE_CONNECTIONS: usize = 64;

// 'wasm-unsafe-eval' admits only WebAssembly compilation of same-origin bytes
// (the Herdr viewer); JavaScript eval stays refused.
pub(crate) const SECURITY_HEADERS_BASE: &str = "X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nX-Frame-Options: DENY\r\nStrict-Transport-Security: max-age=31536000\r\n";
pub(crate) const SECURITY_HEADERS: &str = "X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nX-Frame-Options: DENY\r\nContent-Security-Policy: default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; connect-src 'self'; img-src 'self' data:; base-uri 'none'; frame-ancestors 'none'; form-action 'none'\r\nStrict-Transport-Security: max-age=31536000\r\n";

pub(crate) struct Permit<'a>(pub(crate) &'a std::sync::atomic::AtomicUsize);
impl Drop for Permit<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}

pub(crate) struct Context<'a> {
    pub(crate) profile: &'a crate::profile::ServiceProfile,
    pub(crate) credentials: &'a crate::auth::Credentials,
    pub(crate) engine: &'a std::sync::Mutex<crate::engine::Engine>,
    pub(crate) cobs: &'a crate::cobs::Browser,
    pub(crate) sources: &'a crate::sources::Browser,
    pub(crate) reviews: &'a crate::reviews::Browser,
    pub(crate) work: &'a crate::work::Workspace,
    pub(crate) code_review: &'a crate::code_review::Workspace,
    pub(crate) inventory: Option<&'a std::path::Path>,
    pub(crate) implementation_work: Option<&'a std::path::Path>,
    pub(crate) campaign_controls: Option<&'a crate::campaign_controls::Controls>,
    pub(crate) dispatch_recovery: Option<&'a crate::dispatch_recovery::RecoveryConfig>,
    pub(crate) native_runtime_evidence: Option<&'a crate::runtime_evidence::RuntimeEvidenceProfile>,
    pub(crate) execution_artifacts:
        Option<&'a crate::execution_artifacts::ExecutionArtifactsProfile>,
    pub(crate) fleet: Option<&'a crate::fleet::Client>,
    pub(crate) lattice_sources: Option<&'a crate::lattice_authoring::SourceCatalog>,
    pub(crate) lattice_drafts: Option<&'a crate::lattice_drafts::DraftOwner>,
    pub(crate) cairn_authoring: Option<&'a crate::cairn_authoring::Authoring>,
    pub(crate) delivery_observations: Option<&'a std::path::Path>,
    pub(crate) mantle: &'a crate::mantle::MantleService,
    pub(crate) events: Option<&'a crate::server::bus::fanout::EventHub>,
    pub(crate) stop: &'a std::sync::atomic::AtomicBool,
}

pub(crate) fn tls_config(
    profile: &crate::profile::ServiceProfile,
) -> Result<std::sync::Arc<rustls::ServerConfig>, String> {
    static PROVIDER: std::sync::Once = std::sync::Once::new();
    PROVIDER.call_once(|| {
        if rustls::crypto::ring::default_provider()
            .install_default()
            .is_err()
        {
            // Default crypto provider already installed by caller.
        }
    });
    const MAX_TLS_BYTES: usize = 1_048_576;
    let certificate = crate::worker::files::regular(
        std::path::Path::new(&profile.tls.certificate_path),
        MAX_TLS_BYTES,
        false,
    )
    .map_err(|_| "TLS certificate unavailable or unsafe".to_owned())?;
    let certificates = rustls_pemfile::certs(&mut std::io::BufReader::new(certificate.as_slice()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "TLS certificate malformed".to_owned())?;
    if certificates.is_empty() {
        return Err("TLS certificate empty".to_owned());
    }
    let key_bytes = zeroize::Zeroizing::new(
        crate::worker::files::regular(
            std::path::Path::new(&profile.tls.private_key_path),
            MAX_TLS_BYTES,
            true,
        )
        .map_err(|_| "TLS key unavailable or unsafe".to_owned())?,
    );
    let key = rustls_pemfile::private_key(&mut std::io::BufReader::new(key_bytes.as_slice()))
        .map_err(|_| "TLS key malformed".to_owned())?
        .ok_or_else(|| "TLS key empty".to_owned())?;
    let config = rustls::ServerConfig::builder_with_protocol_versions(&[&rustls::version::TLS13])
        .with_no_client_auth()
        .with_single_cert(certificates, key)
        .map_err(|_| "TLS configuration invalid".to_owned())?;
    Ok(std::sync::Arc::new(config))
}

pub fn run(path: &std::path::Path) -> Result<(), String> {
    run_with_options(path, &super::flags::Options::default())
}

pub fn run_with_options(
    path: &std::path::Path,
    options: &super::flags::Options,
) -> Result<(), String> {
    let profile = crate::profile::ServiceProfile::load(path)?;
    let tls = tls_config(&profile)?;
    super::admission::runtime_inputs(&profile)?;
    let listener = std::net::TcpListener::bind(profile.listen_address)
        .map_err(|_| "listener could not bind".to_owned())?;
    let service = crate::server::wire::state::ServiceContext::from_profile(profile, options)?;
    let stop = service.stop_flag();
    for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        signal_hook::flag::register(signal, std::sync::Arc::clone(&stop))
            .map_err(|_| "shutdown handler could not register".to_owned())?;
    }
    listener
        .set_nonblocking(true)
        .map_err(|_| "listener mode failed".to_owned())?;
    let poll_failed = std::sync::atomic::AtomicBool::new(false);
    // r[impl kiln.web.deploy.runtime] Readiness follows TLS, listener and canonical state initialization.
    super::notify::ready()?;
    run_scoped_workers(&service, &listener, &tls, &poll_failed)?;
    if poll_failed.load(std::sync::atomic::Ordering::Acquire) {
        Err("canonical workflow reconciliation failed; service stopped".to_owned())
    } else {
        Ok(())
    }
}

struct AcceptState<'scope, 'env> {
    listener: &'env std::net::TcpListener,
    tls: &'env std::sync::Arc<rustls::ServerConfig>,
    context: &'env Context<'env>,
    repository_catalog: &'env crate::repository_catalog::CatalogService,
    active: &'env std::sync::atomic::AtomicUsize,
    sse_active: &'env std::sync::atomic::AtomicUsize,
    _scope: std::marker::PhantomData<&'scope ()>,
}

fn run_scoped_workers(
    service: &crate::server::wire::state::ServiceContext,
    listener: &std::net::TcpListener,
    tls: &std::sync::Arc<rustls::ServerConfig>,
    poll_failed: &std::sync::atomic::AtomicBool,
) -> Result<(), String> {
    let active = std::sync::atomic::AtomicUsize::new(0);
    let sse_active = std::sync::atomic::AtomicUsize::new(0);
    let context = service.as_context();
    let ctx = &context;
    let repository_catalog = service.repository_catalog();
    std::thread::scope(|scope| -> Result<(), String> {
        let polling = scope.spawn(move || super::loops::run_engine_poll_loop(ctx, poll_failed));
        let watcher_tick =
            std::time::Duration::from_millis(ctx.profile.bounds.poll_interval_ms.clamp(100, 1_000));
        let _watcher = scope.spawn(move || {
            if let Some(hub) = ctx.events {
                crate::server::bus::poll::run_coordinator_watcher(
                    crate::server::bus::poll::WatcherParams {
                        hub,
                        engine: ctx.engine,
                        fleet: ctx.fleet,
                        implementation_work: ctx.implementation_work,
                        stop: ctx.stop,
                        tick: watcher_tick,
                    },
                );
            }
        });
        let feeds_policy = ctx
            .profile
            .feeds
            .as_ref()
            .filter(|feeds| feeds.refresh_interval_ms != 0);
        let _feed_refresh_guard = feeds_policy.map(|feeds| {
            scope.spawn(move || super::loops::run_feed_refresh_loop(ctx, feeds, poll_failed))
        });
        println!("kiln-web-service: listening {}", ctx.profile.origin);
        let state = AcceptState {
            listener,
            tls,
            context: ctx,
            repository_catalog,
            active: &active,
            sse_active: &sse_active,
            _scope: std::marker::PhantomData,
        };
        let accept_result = run_accept_loop(scope, &state);
        polling.thread().unpark();
        if let Some(hub) = ctx.events {
            hub.wake_watcher();
        }
        accept_result
    })
}

fn run_accept_loop<'scope, 'env>(
    scope: &'scope std::thread::Scope<'scope, 'env>,
    state: &AcceptState<'scope, 'env>,
) -> Result<(), String> {
    while !state
        .context
        .stop
        .load(std::sync::atomic::Ordering::Acquire)
    {
        match state.listener.accept() {
            Ok((stream, _)) => {
                if state
                    .active
                    .fetch_update(
                        std::sync::atomic::Ordering::Relaxed,
                        std::sync::atomic::Ordering::Relaxed,
                        |count| {
                            (count < state.context.profile.bounds.max_connections)
                                .then_some(count + 1)
                        },
                    )
                    .is_err()
                {
                    continue;
                }
                let permit = Permit(state.active);
                let sse_counter = state.sse_active;
                let tls = std::sync::Arc::clone(state.tls);
                let context = state.context;
                let repo_catalog = state.repository_catalog;
                if std::thread::Builder::new()
                    .spawn_scoped(scope, move || {
                        if crate::server::wire::syncio::connection(
                            crate::server::wire::syncio::ConnectionInput {
                                stream,
                                tls,
                                context,
                                repository_catalog: repo_catalog,
                                http_permit: permit,
                                sse_active: sse_counter,
                            },
                        )
                        .is_err()
                        {
                            // Malformed/closed/expired client connections have no application effect.
                        }
                    })
                    .is_err()
                {
                    state
                        .context
                        .stop
                        .store(true, std::sync::atomic::Ordering::Release);
                    return Err("connection worker could not start".to_owned());
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(ACCEPT_INTERVAL);
            }
            Err(_) => {
                state
                    .context
                    .stop
                    .store(true, std::sync::atomic::Ordering::Release);
                return Err("listener failed".to_owned());
            }
        }
    }
    Ok(())
}
