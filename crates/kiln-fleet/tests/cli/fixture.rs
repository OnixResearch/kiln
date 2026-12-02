pub const COORDINATOR: &str = "britton-desktop";
pub const PEER: &str = "aspen3";
pub const PEER_NODE: &str = "aspen3-1.bison-tailor.ts.net.";
pub const REPOSITORY: &str = "onix/kiln";
pub const ACTOR: &str = "operator";

pub const POLL_5S_ATTEMPTS: u32 = 350;
pub const POLL_6S_ATTEMPTS: u32 = 420;
pub const POLL_2S_ATTEMPTS: u32 = 110;
pub const POLL_1500MS_ATTEMPTS: u32 = 100;

pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub fn config(root: &std::path::Path, tailscale: &std::path::Path) -> serde_json::Value {
    serde_json::json!({
        "schema": "kiln.fleet.v1",
        "machine": COORDINATOR,
        "listen": ["127.0.0.1:8095"],
        "peers": { PEER_NODE: PEER, "aspen1-1.bison-tailor.ts.net.": "aspen1" },
        "operators": [COORDINATOR],
        "tailscale": tailscale,
        "implementer": {
            "database": root.join("implementer.sqlite"),
            "enrollment": root.join("enrollment.json"),
        },
        "inventory": root.join("inventory.json"),
        "swarm": null,
        "capture": null,
        "policy": {},
        "dispatch": { "enabled": false, "kinds": [] },
        "authority_operator": COORDINATOR,
    })
}

pub fn write_enrollment(root: &std::path::Path) -> TestResult {
    let enrollment = kiln_impl_core::Enrollment {
        repositories: std::collections::BTreeSet::from([REPOSITORY.to_owned()]),
        actors: std::collections::BTreeSet::from([ACTOR.to_owned()]),
    };
    std::fs::write(
        root.join("enrollment.json"),
        serde_json::to_vec(&enrollment)?,
    )?;
    Ok(())
}

pub fn kiln_fleet(arguments: &[&str]) -> TestResult<std::process::Output> {
    Ok(std::process::Command::new(env!("CARGO_BIN_EXE_kiln-fleet"))
        .args(arguments)
        .env_remove("KILN_FLEET_SERVER")
        .output()?)
}

pub fn json(bytes: &[u8]) -> TestResult<serde_json::Value> {
    Ok(serde_json::from_slice(bytes)?)
}

pub fn spawn_loopback_service(
    root: &std::path::Path,
) -> TestResult<(
    std::sync::Arc<kiln_fleet::api::Service>,
    String,
    Vec<std::thread::JoinHandle<()>>,
)> {
    write_enrollment(root)?;
    let document = config(root, std::path::Path::new("/nonexistent/tailscale"));
    let service = std::sync::Arc::new(kiln_fleet::api::Service::new(
        kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&document)?)?,
    )?);
    let listeners = kiln_fleet::server::bind(&["127.0.0.1:0".parse()?])?;
    let address = listeners.first().ok_or("no listener")?.local_addr()?;
    let handles = kiln_fleet::server::spawn(listeners, &service)?;
    Ok((service, format!("http://{address}"), handles))
}

pub fn wait_for_file(path: &std::path::Path, max_polls: u32) -> TestResult {
    for _ in 0..max_polls {
        if path.exists() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    Err(format!("timed out waiting for {}", path.display()).into())
}

pub fn wait_for_nonempty_file(path: &std::path::Path, max_polls: u32) -> TestResult<String> {
    for _ in 0..max_polls {
        if let Ok(text) = std::fs::read_to_string(path)
            && !text.trim().is_empty()
        {
            return Ok(text);
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    Err(format!("timed out waiting for content in {}", path.display()).into())
}

pub fn wait_for_child(
    child: &mut std::process::Child,
    max_polls: u32,
) -> TestResult<std::process::ExitStatus> {
    for _ in 0..max_polls {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    let kill_err = child.kill().err();
    let wait_err = child.wait().err();
    Err(
        format!("timed out waiting for child process exit (kill={kill_err:?}, wait={wait_err:?})")
            .into(),
    )
}

pub fn wait_for_pid_exit(pid: nix::unistd::Pid, max_polls: u32) -> bool {
    for _ in 0..max_polls {
        if matches!(
            nix::sys::signal::kill(pid, None),
            Err(nix::errno::Errno::ESRCH)
        ) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    matches!(
        nix::sys::signal::kill(pid, None),
        Err(nix::errno::Errno::ESRCH)
    )
}
