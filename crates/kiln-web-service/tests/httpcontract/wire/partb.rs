use std::os::unix::fs::PermissionsExt;

const READY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(8);
pub const RUN_COUNT: usize = 3;
const MAX_LISTING_IDS: usize = 64;

pub struct Service(std::process::Child);

impl Drop for Service {
    fn drop(&mut self) {
        if self.0.kill().is_ok()
            && let Ok(_status) = self.0.wait()
        {}
    }
}

pub fn served() -> crate::harness::TestResult<(
    tempfile::TempDir,
    kiln_web_service::profile::ServiceProfile,
    Service,
)> {
    let (root, mut profile, _) = crate::harness::fixture()?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    profile.listen_address = listener.local_addr()?;
    profile.origin = format!("https://localhost:{}", profile.listen_address.port());
    drop(listener);
    std::fs::write(&profile.tls.certificate_path, super::parta::CERT)?;
    std::fs::write(&profile.tls.private_key_path, super::parta::KEY)?;
    let viewer_path = root.path().join("viewer.token");
    for (path, token) in [
        (&profile.operator_token_file, b'a'),
        (&profile.worker_token_file, b'b'),
        (&viewer_path, b'c'),
    ] {
        std::fs::write(path, vec![token; super::parta::TOKEN_LENGTH])?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o400))?;
    }
    std::fs::set_permissions(
        &profile.tls.private_key_path,
        std::fs::Permissions::from_mode(0o400),
    )?;
    let profile_path = root.path().join("service.json");
    std::fs::write(&profile_path, serde_json::to_vec(&profile)?)?;
    let access_path = root.path().join("access.json");
    std::fs::write(
        &access_path,
        serde_json::to_vec(&serde_json::json!({
            "schema": "kiln.web-access.v1",
            "viewers": [{
                "id": "reader",
                "label": "Fixture reader",
                "token_file": viewer_path
            }]
        }))?,
    )?;
    let notify_path = root.path().join("notify.sock");
    let receiver = std::os::unix::net::UnixDatagram::bind(&notify_path)?;
    receiver.set_read_timeout(Some(READY_DEADLINE))?;
    let mut child = Service(
        std::process::Command::new(env!("CARGO_BIN_EXE_kiln-web-service"))
            .args(["serve", "--profile"])
            .arg(profile_path)
            .arg("--access")
            .arg(access_path)
            .env("NOTIFY_SOCKET", notify_path)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?,
    );
    let mut notification = [0_u8; 32];
    match receiver.recv(&mut notification) {
        Ok(n) => assert_eq!(notification.get(..n), Some(b"READY=1".as_slice())),
        Err(error) => {
            let exit = child.0.try_wait()?;
            return Err(format!("serve readiness failed: {error}; exit={exit:?}").into());
        }
    }
    Ok((root, profile, child))
}

pub struct ServedClient<'a> {
    pub addr: std::net::SocketAddr,
    pub api: &'a serde_json::Value,
    pub components: &'a serde_json::Value,
}

impl ServedClient<'_> {
    pub fn get(&self, path: &str, token: &str, schema_name: &str) -> super::parta::Observed {
        let schema = crate::rules::schema_for(self.api, schema_name);
        super::parta::request(
            &super::parta::RequestSpec {
                deadlines: super::parta::SERVED_DEADLINES,
                addr: self.addr,
                method: "GET",
                target: path,
                token,
                payload: None,
            },
            &super::parta::ContractSpec {
                schema: &schema,
                components: self.components,
            },
        )
    }

    pub fn post(
        &self,
        path: &str,
        token: &str,
        payload: &serde_json::Value,
    ) -> super::parta::Observed {
        let schema = crate::rules::schema_for(self.api, "RunView");
        super::parta::request(
            &super::parta::RequestSpec {
                deadlines: super::parta::SERVED_DEADLINES,
                addr: self.addr,
                method: "POST",
                target: path,
                token,
                payload: Some(payload),
            },
            &super::parta::ContractSpec {
                schema: &schema,
                components: self.components,
            },
        )
    }
}

// r[verify kiln.web.http_contract.served_matrix]
// r[verify kiln.web.http_contract.served_matrix.scenario.errors]
// r[verify kiln.web.http_contract.served_matrix.scenario.pagination]
#[test]
fn served_https_matrix_and_complete_or_incomplete_pagination() -> crate::harness::TestResult {
    let (_root, profile, _service) = served()?;
    let api = crate::rules::load_openapi()?;
    let components = api.get("components").ok_or("openapi components absent")?;
    let client = ServedClient {
        addr: profile.listen_address,
        api: &api,
        components,
    };
    let operator = "a".repeat(super::parta::TOKEN_LENGTH);
    let worker = "b".repeat(super::parta::TOKEN_LENGTH);
    let viewer = "c".repeat(super::parta::TOKEN_LENGTH);
    assert_eq!(
        client.get("/api/projects", &operator, "ProjectList").class,
        "ok"
    );
    let enrolled = client.post(
        "/api/projects",
        &operator,
        &serde_json::json!({"project_id": "fixture", "request_id": "enroll"}),
    );
    assert_eq!(enrolled.status, Some(200), "{enrolled:?}");
    let mut ids = Vec::with_capacity(RUN_COUNT);
    for index in 0..RUN_COUNT {
        if ids.len() >= MAX_LISTING_IDS {
            return Err("run id limit exceeded".into());
        }
        let created = client.post(
            "/api/runs",
            &operator,
            &serde_json::json!({"project_id": "fixture", "request_id": format!("run-{index}")}),
        );
        assert_eq!(created.class, "ok", "{created:?}");
        let id = created
            .json()?
            .get("id")
            .and_then(serde_json::Value::as_str)
            .ok_or("created run id absent")?
            .to_owned();
        ids.push(id);
    }
    let id = ids.first().ok_or("first run id absent")?;
    for (path, schema) in [
        (format!("/api/runs/{id}"), "RunView"),
        (
            format!("/api/runs/{id}/execution-binding"),
            "ExecutionBinding",
        ),
        (format!("/api/runs/{id}/artifacts"), "ArtifactList"),
    ] {
        let result = client.get(&path, &operator, schema);
        assert_eq!(result.class, "ok", "{path}: {result:?}");
    }
    super::parte::assert_error_matrix(&client, id, (&operator, &worker, &viewer))?;
    super::parte::assert_pagination_cases(&client, &operator, &ids)
}
