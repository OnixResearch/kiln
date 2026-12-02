#[test]
fn preflight_accepts_readonly_credentials_without_binding_creating_or_reconciling()
-> crate::support::TestResult {
    let (_root, profile, path) = super::helpers::runtime_fixture()?;
    // A provider socket need not be live, and preflight must not bind the HTTPS port.
    let _reserved =
        std::net::TcpListener::bind(profile.listen_address).map_err(crate::support::err)?;
    kiln_web_service::server::check(&path).map_err(crate::support::err)?;
    assert!(!profile.state_directory.exists());
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_kiln-web-service"))
        .args(["check", "--profile"])
        .arg(&path)
        .env("NOTIFY_SOCKET", "/missing/supervisor")
        .output()
        .map_err(crate::support::err)?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.is_empty());
    assert!(!profile.state_directory.exists());
    super::helpers::set_secret_permissions(&profile, 0o600)?;
    let project = profile
        .projects
        .first()
        .ok_or_else(|| "fixture project missing".to_owned())?;
    let proxy = std::os::unix::net::UnixListener::bind(&project.workflow.socket_path)
        .map_err(crate::support::err)?;
    proxy.set_nonblocking(true).map_err(crate::support::err)?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let engine = crate::support::env::open(profile.clone(), backend.clone())?;
    drop(engine);
    let before = super::helpers::snapshot(&profile.state_directory)?;
    kiln_web_service::server::check(&path).map_err(crate::support::err)?;
    assert_eq!(super::helpers::snapshot(&profile.state_directory)?, before);
    assert!(matches!(
        proxy.accept(),
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
    ));
    Ok(())
}

// r[verify kiln.web.deploy.runtime.scenario.denied]
#[test]
fn configured_notification_failure_prevents_running_service_claim() -> crate::support::TestResult {
    let (root, _profile, path) = super::helpers::runtime_fixture()?;
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_kiln-web-service"))
        .args(["serve", "--profile"])
        .arg(path)
        .env("NOTIFY_SOCKET", root.path().join("missing.sock"))
        .output()
        .map_err(crate::support::err)?;
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("supervisor notification failed"));
    Ok(())
}
