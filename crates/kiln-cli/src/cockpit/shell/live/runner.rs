//! Interactive terminal event loop wiring OSC 7501/7577, polling, and input.

const POLL_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);
const EVENT_POLL_INTERVAL_MS: u64 = 5;

#[derive(Debug)]
pub(super) struct SessionConfig<'a> {
    pub(super) is_osc_enabled: bool,
    pub(super) osc7577_token: Option<&'a str>,
    pub(super) pid: u32,
    pub(super) program: String,
    pub(super) cwd: Option<String>,
    pub(super) clock: crate::runtime::Clock,
}

#[derive(Debug)]
pub(super) struct LoopState {
    pub(super) ui: crate::cockpit::core::store::UiState,
    pub(super) last_poll: std::time::Instant,
    pub(super) is_poll_in_flight: bool,
    pub(super) is_user_quit: bool,
    pub(super) is_dirty: bool,
    pub(super) size: (u16, u16),
}

pub(super) struct EventContext<'a> {
    pub(super) client: &'a ureq::Agent,
    pub(super) process: &'a crate::runtime::ProcessContext,
    pub(super) config: &'a SessionConfig<'a>,
    pub(super) poller: &'a super::workers::PollChannels,
    pub(super) capturer: &'a super::workers::CaptureChannels,
}

/// Run the interactive alternate-screen terminal cockpit until user quit or signal.
pub(crate) fn run_interactive(
    client: &ureq::Agent,
    options: &crate::cockpit::core::args::LaunchOptions,
    url: &str,
    context: &crate::runtime::ProcessContext,
) -> Result<(), String> {
    let config = build_session_config(options, context);
    let term_signal = register_term_signals();
    let mut stdout = std::io::stdout();
    let mut term_guard = super::term::TerminalGuard::enter(&mut stdout)?;
    let mut loop_state = initial_loop_state(options, url, context.clock);
    send_resume(&mut stdout, &loop_state.ui, &config);

    let poller =
        super::workers::spawn_poller(client.clone(), loop_state.ui.url.clone(), context.clock)?;
    let capturer = super::workers::spawn_capturer(client.clone(), loop_state.ui.url.clone())?;
    send_poll_request(
        &poller.tx,
        super::workers::PollRequest::RefreshFull,
        &mut loop_state.is_poll_in_flight,
    );

    let event_ctx = EventContext {
        client,
        process: context,
        config: &config,
        poller: &poller,
        capturer: &capturer,
    };
    run_event_loop(&mut stdout, &mut loop_state, &event_ctx, &term_signal);

    super::workers::send_shutdown(&poller.tx, super::workers::PollRequest::Shutdown);
    super::workers::send_shutdown(&capturer.tx, super::workers::CaptureRequest::Shutdown);

    // Clear OSC 7501 + OSC 7577 ONLY on explicit user quit, NEVER on SIGHUP/SIGTERM.
    if config.is_osc_enabled
        && loop_state.is_user_quit
        && let Err(err) = crate::cockpit::render::osc::emit_quit_clear(
            &mut stdout,
            config.osc7577_token,
            config.pid,
            config.clock.unix_now_secs(),
        )
    {
        eprintln!("kiln cockpit: emit OSC quit clear failed: {err}");
    }

    term_guard.restore();
    Ok(())
}

fn build_session_config<'a>(
    options: &crate::cockpit::core::args::LaunchOptions,
    context: &'a crate::runtime::ProcessContext,
) -> SessionConfig<'a> {
    let osc7577_token = if options.is_osc_enabled {
        context
            .osc7577_token
            .as_deref()
            .filter(|val| !val.is_empty())
    } else {
        None
    };
    let cwd = context
        .current_dir()
        .ok()
        .and_then(|path| path.to_str().map(str::to_owned))
        .filter(|path| path.starts_with('/'));
    SessionConfig {
        is_osc_enabled: options.is_osc_enabled,
        osc7577_token,
        pid: std::process::id(),
        program: crate::cockpit::core::args::resolve_resume_program(context),
        cwd,
        clock: context.clock,
    }
}

fn initial_loop_state(
    options: &crate::cockpit::core::args::LaunchOptions,
    url: &str,
    clock: crate::runtime::Clock,
) -> LoopState {
    let size = crossterm::terminal::size().unwrap_or((
        crate::cockpit::core::text::DEFAULT_TERMINAL_COLS,
        crate::cockpit::core::text::DEFAULT_TERMINAL_ROWS,
    ));
    LoopState {
        ui: crate::cockpit::core::store::UiState::new(
            url.to_owned(),
            options.view,
            options.filter.clone(),
        ),
        last_poll: clock.instant(),
        is_poll_in_flight: true,
        is_user_quit: false,
        is_dirty: true,
        size,
    }
}

fn register_term_signals() -> std::sync::Arc<std::sync::atomic::AtomicBool> {
    let term_signal = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    for sig in [signal_hook::consts::SIGHUP, signal_hook::consts::SIGTERM] {
        if let Err(err) = signal_hook::flag::register(sig, std::sync::Arc::clone(&term_signal)) {
            eprintln!("kiln cockpit: register signal {sig} failed: {err}");
        }
    }
    term_signal
}

fn run_event_loop(
    stdout: &mut std::io::Stdout,
    loop_state: &mut LoopState,
    ctx: &EventContext<'_>,
    term_signal: &std::sync::atomic::AtomicBool,
) {
    let poll_wait = std::time::Duration::from_millis(EVENT_POLL_INTERVAL_MS);
    loop {
        if term_signal.load(std::sync::atomic::Ordering::Acquire) {
            break;
        }
        super::pump::drain_poll_updates(stdout, ctx.poller, loop_state, ctx.config);
        super::pump::drain_capture_updates(&ctx.capturer.rx, loop_state);
        maybe_schedule_poll(ctx.poller, loop_state, ctx.config.clock);
        sync_terminal_size(loop_state);
        redraw_if_dirty(stdout, loop_state, ctx.config);
        if crossterm::event::poll(poll_wait).unwrap_or(false)
            && super::pump::drain_terminal_events(stdout, loop_state, ctx)
        {
            break;
        }
    }
}

fn maybe_schedule_poll(
    poller: &super::workers::PollChannels,
    loop_state: &mut LoopState,
    clock: crate::runtime::Clock,
) {
    let elapsed = clock
        .instant()
        .saturating_duration_since(loop_state.last_poll);
    if !loop_state.is_poll_in_flight && elapsed >= POLL_INTERVAL {
        let request = super::workers::PollRequest::PollTick {
            bookmark_rv: loop_state.ui.last_bookmark_rv,
            has_snapshot: loop_state.ui.snapshot.observed_at_ms > 0,
        };
        send_poll_request(&poller.tx, request, &mut loop_state.is_poll_in_flight);
    }
}

fn sync_terminal_size(loop_state: &mut LoopState) {
    if let Ok(current_size) = crossterm::terminal::size()
        && current_size != loop_state.size
    {
        loop_state.size = current_size;
        loop_state.is_dirty = true;
    }
}

fn redraw_if_dirty(
    stdout: &mut std::io::Stdout,
    loop_state: &mut LoopState,
    config: &SessionConfig<'_>,
) {
    if !loop_state.is_dirty {
        return;
    }
    if let Err(err) = crate::cockpit::render::frame::draw_screen(
        stdout,
        &loop_state.ui,
        config.osc7577_token.is_some(),
        loop_state.size,
        config.clock.unix_now_ms(),
    ) {
        eprintln!("kiln cockpit: draw frame failed: {err}");
    }
    loop_state.is_dirty = false;
}

pub(super) fn send_resume(
    stdout: &mut std::io::Stdout,
    ui: &crate::cockpit::core::store::UiState,
    config: &SessionConfig<'_>,
) {
    if !config.is_osc_enabled {
        return;
    }
    let target = crate::cockpit::render::osc::ResumeTarget {
        token: config.osc7577_token,
        pid: config.pid,
        program: &config.program,
        cwd: config.cwd.as_deref(),
        now_secs: config.clock.unix_now_secs(),
    };
    if let Err(err) = crate::cockpit::render::osc::emit_resume(stdout, ui, &target) {
        eprintln!("kiln cockpit: emit OSC 7577 resume failed: {err}");
    }
}

pub(super) fn send_poll_request(
    tx: &std::sync::mpsc::SyncSender<super::workers::PollRequest>,
    request: super::workers::PollRequest,
    is_poll_in_flight: &mut bool,
) {
    match tx.try_send(request) {
        Ok(()) | Err(std::sync::mpsc::TrySendError::Full(_)) => {
            *is_poll_in_flight = true;
        }
        Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
            *is_poll_in_flight = false;
            eprintln!("kiln cockpit: poller worker disconnected");
        }
    }
}
