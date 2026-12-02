//! End-to-end integration test linking `kiln-adapter-github` label and
//! `/runbook <id>` comment routing to a real `kiln-web-service` TLS server
//! (`#97` dispatch + `#98` fan-out).

mod routing;

#[test]
fn github_label_and_comment_routing_dispatches_to_live_kiln_web_service() -> routing::TestResult {
    routing::cases::run_end_to_end()
}
