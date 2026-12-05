const PATH_TOOLS: [&str; 5] = ["git", "jj", "nickel", "mantle", "bwrap"];
const SIBLING_TOOLS: [&str; 2] = ["kiln-fleet", "kiln-web-service"];

/// Evaluate diagnostic checks into a summary report (`is_ok` iff no `Error` checks).
pub(crate) fn evaluate(checks: Vec<super::Check>) -> super::Report {
    let is_ok = !checks
        .iter()
        .any(|check| check.severity == super::CheckSeverity::Error);
    super::Report {
        schema: super::REPORT_SCHEMA_V1.to_owned(),
        is_ok,
        checks,
    }
}

/// Render a diagnostic report as human-readable text.
pub(crate) fn render_text(report: &super::Report) -> String {
    let mut lines = Vec::with_capacity(report.checks.len() + 2);
    for check in &report.checks {
        let tag = match check.severity {
            super::CheckSeverity::Ok => "ok",
            super::CheckSeverity::Warning => "warn",
            super::CheckSeverity::Error => "error",
        };
        lines.push(format!("[{tag}] {}: {}", check.name, check.detail));
    }
    if !lines.is_empty() {
        lines.push(String::new());
    }
    lines.push(format!(
        "status: {}",
        if report.is_ok { "ok" } else { "failed" }
    ));
    lines.join("\n")
}

/// Render a diagnostic report as stable pretty JSON.
pub(crate) fn render_json(report: &super::Report) -> Result<String, String> {
    serde_json::to_string_pretty(report)
        .map_err(|error| format!("failed to serialize doctor report: {error}"))
}

pub(crate) fn check_tool_availability(
    context: &crate::runtime::ProcessContext,
) -> Vec<super::Check> {
    let mut checks = Vec::with_capacity(PATH_TOOLS.len() + SIBLING_TOOLS.len());
    for tool in PATH_TOOLS {
        let check = match context.find_executable_on_path(tool) {
            Some(path) => super::Check {
                name: format!("tool.{tool}"),
                severity: super::CheckSeverity::Ok,
                detail: format!("found at {}", path.display()),
            },
            None => super::Check {
                name: format!("tool.{tool}"),
                severity: super::CheckSeverity::Warning,
                detail: "not found on PATH (optional)".to_owned(),
            },
        };
        checks.push(check);
    }

    for tool in SIBLING_TOOLS {
        let check = match find_sibling_or_path(context, tool) {
            Some(path) => super::Check {
                name: format!("tool.{tool}"),
                severity: super::CheckSeverity::Ok,
                detail: format!("found at {}", path.display()),
            },
            None => super::Check {
                name: format!("tool.{tool}"),
                severity: super::CheckSeverity::Warning,
                detail: "not found beside kiln or on PATH (optional)".to_owned(),
            },
        };
        checks.push(check);
    }
    checks
}

fn find_sibling_or_path(
    context: &crate::runtime::ProcessContext,
    binary_name: &str,
) -> Option<std::path::PathBuf> {
    for candidate in
        crate::dispatch::resolve_sibling_candidates(context.current_exe.as_deref(), binary_name)
    {
        if candidate.components().count() > 1 {
            if crate::runtime::is_executable_file(&candidate) {
                return Some(candidate);
            }
        } else if let Some(found) = context.find_executable_on_path(binary_name) {
            return Some(found);
        }
    }
    None
}
