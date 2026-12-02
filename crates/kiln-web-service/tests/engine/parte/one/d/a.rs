use std::io::Read;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;

pub struct FeedEnv {
    pub _root: tempfile::TempDir,
    pub _service: super::super::helpers::Service,
    pub profile: kiln_web_service::profile::ServiceProfile,
    pub client: reqwest::blocking::Client,
    pub operator: String,
    pub viewer_token: String,
    pub feed_token: String,
    pub feed_token_path: std::path::PathBuf,
    pub feed_url: String,
}

fn write_readonly_token(path: &std::path::Path, token: &str) -> crate::support::TestResult {
    std::fs::write(path, token).map_err(crate::support::err)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o400))
        .map_err(crate::support::err)
}

pub fn spawn_external_feed_server()
-> crate::support::TestResult<(u16, std::thread::JoinHandle<crate::support::TestResult>)> {
    let body = r#"<?xml version="1.0"?><rss version="2.0"><channel><title>External repository</title><item><title>External release</title><link>https://example.invalid/release</link><guid>release-1</guid></item></channel></rss>"#;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(crate::support::err)?;
    let feed_port = listener.local_addr().map_err(crate::support::err)?.port();
    let handle = std::thread::spawn(move || -> crate::support::TestResult {
        let (mut stream, _) = listener.accept().map_err(crate::support::err)?;
        let mut request = [0_u8; 4096];
        let bytes_read = stream.read(&mut request).map_err(crate::support::err)?;
        assert!(bytes_read > 0);
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream
            .write_all(response.as_bytes())
            .map_err(crate::support::err)?;
        Ok(())
    });
    Ok((feed_port, handle))
}

fn configure_feeds_and_access(
    root: &std::path::Path,
    profile: &mut kiln_web_service::profile::ServiceProfile,
    profile_path: &std::path::Path,
) -> crate::support::TestResult<(String, std::path::PathBuf, String, std::path::PathBuf)> {
    let feed_token = "c".repeat(64);
    let feed_token_path = root.join("feed.token");
    write_readonly_token(&feed_token_path, &feed_token)?;
    profile.feeds = Some(kiln_web_service::profile::FeedsProfile {
        token_file: feed_token_path.clone(),
        max_subscriptions: 4,
        max_entries_per_feed: 10,
        max_feed_bytes: kiln_web_service::feeds::ABSOLUTE_MAX_FEED_BYTES,
        max_redirects: 1,
        timeout_seconds: 5,
        refresh_interval_ms: 0,
        allow_private_destinations: true,
    });
    let encoded_profile = serde_json::to_vec(profile).map_err(crate::support::err)?;
    std::fs::write(profile_path, encoded_profile).map_err(crate::support::err)?;
    let viewer_token = "d".repeat(64);
    let viewer_token_path = root.join("viewer.token");
    write_readonly_token(&viewer_token_path, &viewer_token)?;
    let access_path = root.join("access.json");
    let access = serde_json::to_vec(&serde_json::json!({
        "schema": "kiln.web-access.v1",
        "viewers": [{
            "id": "reader",
            "label": "Read-only fixture",
            "token_file": viewer_token_path,
        }],
    }))
    .map_err(crate::support::err)?;
    std::fs::write(&access_path, access).map_err(crate::support::err)?;
    Ok((feed_token, feed_token_path, viewer_token, access_path))
}

pub fn setup_feed_env(feed_port: u16) -> crate::support::TestResult<FeedEnv> {
    let (root, mut profile, path) = super::super::helpers::runtime_fixture()?;
    let (feed_token, feed_token_path, viewer_token, access_path) =
        configure_feeds_and_access(root.path(), &mut profile, &path)?;
    let socket_path = root.path().join("notify.sock");
    let receiver =
        std::os::unix::net::UnixDatagram::bind(&socket_path).map_err(crate::support::err)?;
    receiver
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .map_err(crate::support::err)?;
    let service = super::super::helpers::Service(
        std::process::Command::new(env!("CARGO_BIN_EXE_kiln-web-service"))
            .args(["serve", "--profile"])
            .arg(&path)
            .arg("--access")
            .arg(&access_path)
            .env("NOTIFY_SOCKET", &socket_path)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(crate::support::err)?,
    );
    super::super::helpers::await_ready(&receiver)?;
    let client = super::super::helpers::https_client(10)?;
    Ok(FeedEnv {
        _root: root,
        _service: service,
        profile,
        client,
        operator: "a".repeat(64),
        viewer_token,
        feed_token,
        feed_token_path,
        feed_url: format!("http://127.0.0.1:{feed_port}/feed.xml"),
    })
}

pub fn fetch_repository_key(env: &FeedEnv) -> crate::support::TestResult<String> {
    let projects = env
        .client
        .get(format!("{}/api/projects", env.profile.origin))
        .bearer_auth(&env.operator)
        .send()
        .map_err(crate::support::err)?;
    assert_eq!(projects.status(), 200);
    let projects: serde_json::Value = projects.json().map_err(crate::support::err)?;
    projects
        .get("available")
        .and_then(|value| value.get(0))
        .and_then(|value| value.get("repository_key"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| "fixture repository key missing".to_owned())
}
