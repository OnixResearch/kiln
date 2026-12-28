//! Subcommand argument parsers for daemon options and JSON API requests.

pub(super) mod capacity;
pub(super) mod identity;
pub(super) mod local_plan;
pub(in crate::service::cmd) mod machine_drain;
pub(crate) mod mantle_plan;
pub(super) mod options;
pub(super) mod policy;
pub(super) mod review;
pub(crate) mod rollout_plan;

pub(super) fn parse_simple_get(
    arguments: &[String],
    path: &str,
) -> Result<super::args::ParsedRequest, super::args::Usage> {
    let parsed = super::args::flags(arguments, &[], &["--server"])?;
    Ok(super::args::ParsedRequest {
        server: parsed.get("--server").cloned(),
        method: "GET",
        path: path.to_owned(),
        body: None,
    })
}
