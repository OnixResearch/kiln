//! Disposable, loopback-only exploration of the real Kiln console.
//! No installed profile, credential, repository or execution provider is used.

use std::os::unix::fs::PermissionsExt;

#[path = "explore/app/mod.rs"]
mod app;
#[path = "explore/data/mod.rs"]
mod data;
#[path = "explore/pipeline/mod.rs"]
mod pipeline;
#[path = "explore/state/mod.rs"]
mod state;

enum Command {
    Help,
    Run { port: u16 },
}

fn parse_args(args: &[String]) -> app::Result<Command> {
    let mut port = app::DEFAULT_PORT;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--port" => {
                port = iter.next().ok_or("--port needs a number")?.parse()?;
            }
            "--help" | "-h" => return Ok(Command::Help),
            _ => return Err(format!("Unknown argument {arg}; use --help").into()),
        }
    }
    Ok(Command::Run { port })
}

fn run_server(port: u16) -> app::Result {
    let listener = std::net::TcpListener::bind(std::net::SocketAddrV4::new(
        std::net::Ipv4Addr::LOCALHOST,
        port,
    ))?;
    let bound_port = listener.local_addr()?.port();
    let authority = format!("127.0.0.1:{bound_port}");
    let root = tempfile::Builder::new()
        .prefix("kiln-website-examples-")
        .tempdir()?;
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))?;
    let mut workspace = app::runtime::Workspace::seed(root.path(), bound_port)?;
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    signal_hook::flag::register(signal_hook::consts::SIGINT, std::sync::Arc::clone(&stop))?;
    signal_hook::flag::register(signal_hook::consts::SIGTERM, std::sync::Arc::clone(&stop))?;
    println!(
        "Synthetic examples; no provider is contacted or source command executed.\nExplore: http://{authority}/examples\nConsole: http://{authority}/\nRestart to reset. Ctrl-C removes the disposable workspace."
    );
    app::net::sse::serve_listener(listener, &authority, &mut workspace, &stop)?;
    drop(workspace);
    root.close()?;
    Ok(())
}

// r[impl kiln.web.exploration.scenario.repeat]
#[allow(
    unknown_lints,
    ambient_env,
    reason = "the binary composition root captures argv once before pure argument admission"
)]
fn main() -> app::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse_args(&args)? {
        Command::Help => {
            println!(
                "cargo run --locked -p kiln-web-service --example explore -- [--port PORT]\nFresh synthetic workspace; IPv4 loopback only. Ctrl-C stops it. Restart resets all data."
            );
            Ok(())
        }
        Command::Run { port } => run_server(port),
    }
}
