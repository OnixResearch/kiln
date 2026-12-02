const STOP_POLL_ATTEMPTS: usize = 500;

fn verify_health_and_navigation(
    client: &reqwest::blocking::Client,
    origin: &str,
) -> crate::support::TestResult {
    let health = format!("{origin}/healthz");
    let response = client.get(&health).send().map_err(crate::support::err)?;
    assert_eq!(response.status(), 200);
    assert_eq!(
        super::helpers::header_str(&response, "cache-control"),
        Some("no-store")
    );
    assert_eq!(
        response.text().map_err(crate::support::err)?,
        "{\"status\":\"ok\"}"
    );
    for navigation in [
        "/?page=runs&run=retained-run&view=logs&node=build",
        "/?page=settings&theme=dark&density=compact",
    ] {
        let response = client
            .get(format!("{origin}{navigation}"))
            .send()
            .map_err(crate::support::err)?;
        assert_eq!(response.status(), 200);
        assert_eq!(
            super::helpers::header_str(&response, "content-type"),
            Some("text/html; charset=utf-8")
        );
    }
    assert_eq!(
        client
            .get(format!("{origin}/missing?page=runs"))
            .send()
            .map_err(crate::support::err)?
            .status(),
        404
    );
    assert_eq!(
        client
            .get(format!("{origin}/api/runs?limit=1"))
            .send()
            .map_err(crate::support::err)?
            .status(),
        401
    );
    Ok(())
}

fn verify_guards_and_feeds_default(
    client: &reqwest::blocking::Client,
    origin: &str,
) -> crate::support::TestResult {
    let health = format!("{origin}/healthz");
    let feeds = client
        .get(format!("{origin}/api/feeds"))
        .bearer_auth("a".repeat(64))
        .send()
        .map_err(crate::support::err)?;
    assert_eq!(feeds.status(), 200);
    let feeds: serde_json::Value = feeds.json().map_err(crate::support::err)?;
    assert_eq!(
        feeds.get("configured"),
        Some(&serde_json::Value::Bool(false))
    );
    assert_eq!(
        client
            .get(&health)
            .header("Origin", "https://elsewhere.invalid")
            .send()
            .map_err(crate::support::err)?
            .status(),
        403
    );
    assert_eq!(
        client
            .get(&health)
            .header("Host", "elsewhere.invalid")
            .send()
            .map_err(crate::support::err)?
            .status(),
        403
    );
    assert_eq!(
        client
            .get(format!("{origin}/api/runs"))
            .send()
            .map_err(crate::support::err)?
            .status(),
        401
    );
    assert_eq!(
        client
            .post(&health)
            .body("")
            .send()
            .map_err(crate::support::err)?
            .status(),
        405
    );
    Ok(())
}

fn stop_with_sigterm(service: &mut super::helpers::Service) -> crate::support::TestResult {
    let pid = i32::try_from(service.0.id()).map_err(crate::support::err)?;
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(pid),
        nix::sys::signal::Signal::SIGTERM,
    )
    .map_err(crate::support::err)?;
    for _ in 0..STOP_POLL_ATTEMPTS {
        if let Some(status) = service.0.try_wait().map_err(crate::support::err)? {
            assert!(status.success());
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Err("SIGTERM exceeded stop deadline".to_owned())
}

// r[verify kiln.web.deploy.runtime.scenario.ready]
#[test]
fn initialized_https_health_is_minimal_same_origin_and_survives_sigterm_restart()
-> crate::support::TestResult {
    let (root, profile, path) = super::helpers::runtime_fixture()?;
    let socket_path = root.path().join("notify.sock");
    let receiver =
        std::os::unix::net::UnixDatagram::bind(&socket_path).map_err(crate::support::err)?;
    receiver
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .map_err(crate::support::err)?;
    let client = super::helpers::https_client(2)?;
    for _ in 0..2 {
        let mut service = super::helpers::Service(
            std::process::Command::new(env!("CARGO_BIN_EXE_kiln-web-service"))
                .args(["serve", "--profile"])
                .arg(&path)
                .env("NOTIFY_SOCKET", &socket_path)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map_err(crate::support::err)?,
        );
        super::helpers::await_ready(&receiver)?;
        assert!(profile.state_directory.join("service.sqlite").is_file());
        verify_health_and_navigation(&client, &profile.origin)?;
        verify_guards_and_feeds_default(&client, &profile.origin)?;
        stop_with_sigterm(&mut service)?;
    }
    Ok(())
}
