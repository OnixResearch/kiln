//! Authenticated operator bridge for Lattice source-edit drafts.

use std::io::Read as _;

#[cfg(test)]
mod tests;
mod wire;

pub const ROUTE: &str = "/api/lattice/drafts";
const PROFILE_SCHEMA: &str = "kiln.lattice-draft-owner.v1";
const MAX_PROFILE: usize = 16 * 1024;
const MAX_NATIVE_IO: usize = 1024 * 1024;
const NATIVE_TIMEOUT_MS: u64 = 10_000;

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DraftOwner {
    schema: String,
    executable: std::path::PathBuf,
    config: std::path::PathBuf,
    workflows: std::collections::BTreeSet<String>,
}

fn json_response(status: u16, value: serde_json::Value) -> crate::engine::ApiResponse {
    crate::engine::ApiResponse {
        status,
        content_type: "application/json",
        body: value.to_string().into_bytes(),
        download_name: None,
        headers: vec![("Cache-Control", "no-store".into())],
    }
}

fn error(status: u16, code: &str) -> crate::engine::ApiResponse {
    json_response(status, serde_json::json!({"code": code, "message": code}))
}

impl DraftOwner {
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        if !crate::cfgmodel::absolute(path) {
            return Err("Lattice draft profile must be absolute".into());
        }
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .and_then(|f| f.take(MAX_PROFILE as u64 + 1).read_to_end(&mut bytes))
            .map_err(|e| e.to_string())?;
        if bytes.len() > MAX_PROFILE {
            return Err("Lattice draft profile exceeds its bound".into());
        }
        let owner: Self = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        if owner.schema != PROFILE_SCHEMA
            || !crate::cfgmodel::absolute(&owner.executable)
            || !owner.executable.is_file()
            || !crate::cfgmodel::absolute(&owner.config)
            || !owner.config.is_file()
            || owner.workflows.is_empty()
            || owner.workflows.len() > 64
            || !owner.workflows.iter().all(|id| wire::identifier(id))
        {
            return Err("Invalid explicit Lattice draft owner enrollment".into());
        }
        Ok(owner)
    }

    fn call(&self, request: &wire::Request, input: Vec<u8>) -> crate::engine::ApiResponse {
        let output = bounded_exec::run(bounded_exec::RunRequest {
            command: bounded_exec::CommandSpec {
                program: self.executable.clone(),
                args: vec![
                    "--config".into(),
                    self.config.as_os_str().into(),
                    "authoring".into(),
                    "source-edit".into(),
                ],
                current_dir: std::path::PathBuf::from("/"),
                environment_mode: bounded_exec::EnvironmentMode::Clear,
                environment: Vec::new(),
                input: bounded_exec::Input::Bytes(input),
            },
            limits: bounded_exec::ExecutionLimits {
                timeout_ms: NATIVE_TIMEOUT_MS,
                stdin_max_bytes: MAX_NATIVE_IO,
                stdout_max_bytes: MAX_NATIVE_IO,
                stderr_max_bytes: 16 * 1024,
                poll_interval_ms: 10,
                teardown_timeout_ms: 1000,
            },
            termination_scope: bounded_exec::TerminationScope::ProcessGroup,
            outcome_policy: match bounded_exec::OutcomePolicy::new(vec![0, 1], true, true) {
                Ok(policy) => policy,
                Err(_) => return error(503, "lattice_draft_unavailable"),
            },
        });
        let Ok(output) = output else {
            return error(502, "lattice_draft_outcome_unknown");
        };
        let is_truncated = output.stdout.truncated || output.stderr.truncated;
        admit_native_output(
            request,
            output.completion,
            output.exit_code,
            is_truncated,
            &output.stdout.bytes,
        )
    }

    pub fn response(
        &self,
        method: &str,
        body: &[u8],
        role: crate::engine::Role,
    ) -> crate::engine::ApiResponse {
        if role != crate::engine::Role::Operator {
            return error(403, "lattice_draft_forbidden");
        }
        match method {
            "GET" if body.is_empty() => {
                json_response(200, serde_json::json!({"workflows": self.workflows}))
            }
            "POST" => {
                if body.len() > wire::MAX_BROWSER_REQUEST {
                    return error(413, "lattice_draft_too_large");
                }
                let Ok(request) = serde_json::from_slice::<wire::Request>(body) else {
                    return error(400, "lattice_draft_invalid");
                };
                if !self.workflows.contains(request.workflow()) {
                    return error(404, "lattice_draft_workflow_not_enrolled");
                }
                let Some(input) = request.encode() else {
                    return error(400, "lattice_draft_invalid");
                };
                self.call(&request, input)
            }
            _ => error(405, "lattice_draft_method_denied"),
        }
    }
}

fn admit_native_output(
    request: &wire::Request,
    completion: bounded_exec::Completion,
    exit_code: Option<i32>,
    is_truncated: bool,
    stdout_bytes: &[u8],
) -> crate::engine::ApiResponse {
    let unknown = || error(502, "lattice_draft_outcome_unknown");
    if completion != bounded_exec::Completion::Exited || is_truncated {
        return unknown();
    }
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(stdout_bytes) else {
        return unknown();
    };
    match exit_code {
        Some(0) => request
            .admit_response(value)
            .map_or_else(unknown, |reply| json_response(200, reply)),
        Some(1)
            if value.get("schema").and_then(serde_json::Value::as_str) == Some(wire::SCHEMA)
                && value.get("status").and_then(serde_json::Value::as_str) == Some("rejected") =>
        {
            match value
                .get("code")
                .and_then(serde_json::Value::as_str)
                .filter(|code| wire::identifier(code))
            {
                Some(code) => error(409, code),
                None => unknown(),
            }
        }
        _ => unknown(),
    }
}
