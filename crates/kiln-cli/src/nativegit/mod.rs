//! Explicit operator-driven native-Git qualification runner.
//! The request file contains only non-secret identifiers/configuration; publisher
//! credentials are acquired from the operator's existing Git credential helper
//! or SSH agent and never serialized or passed to implementation workers.

mod cairn;
mod delivery;
mod runner;
mod steps;
pub(crate) mod support;

const USAGE: &str = "usage: kiln native-git <qualify --request PATH --enrollment PATH --service-profile PATH --review-profile PATH --execute | lifecycle-receipt --request PATH --enrollment PATH --service-profile PATH --review-profile PATH --repository PATH --report PATH>";

pub(crate) fn supervise(
    arguments: impl Iterator<Item = String>,
    context: &crate::runtime::ProcessContext,
) -> Result<String, String> {
    runner::supervise(arguments, context)
}

pub(crate) fn worker_command(
    mut arguments: impl Iterator<Item = String>,
) -> Result<String, String> {
    let action = arguments.next().ok_or(USAGE)?;
    if matches!(action.as_str(), "help" | "--help" | "-h") {
        return if arguments.next().is_none() {
            Ok(USAGE.to_owned())
        } else {
            Err(USAGE.to_owned())
        };
    }
    if !matches!(action.as_str(), "qualify" | "lifecycle-receipt") {
        return Err(USAGE.to_owned());
    }
    let parsed = parse_worker_flags(&action, arguments)?;
    match action.as_str() {
        "qualify" => delivery::run(&delivery::QualifyOptions {
            request: std::path::Path::new(&parsed.request),
            enrollment: std::path::Path::new(&parsed.enrollment),
            service_profile: std::path::Path::new(&parsed.service_profile),
            review_profile: std::path::Path::new(&parsed.review_profile),
            should_execute: parsed.should_execute,
        }),
        "lifecycle-receipt" => cairn::record_lifecycle(&cairn::LifecyclePaths {
            request: std::path::Path::new(&parsed.request),
            enrollment: std::path::Path::new(&parsed.enrollment),
            service_profile: std::path::Path::new(&parsed.service_profile),
            review_profile: std::path::Path::new(&parsed.review_profile),
            repository: std::path::Path::new(&parsed.repository.ok_or(USAGE)?),
            report: std::path::Path::new(&parsed.report.ok_or(USAGE)?),
        }),
        _ => Err(USAGE.to_owned()),
    }
}

struct WorkerFlags {
    request: String,
    enrollment: String,
    service_profile: String,
    review_profile: String,
    repository: Option<String>,
    report: Option<String>,
    should_execute: bool,
}

fn parse_worker_flags(
    action: &str,
    mut arguments: impl Iterator<Item = String>,
) -> Result<WorkerFlags, String> {
    let mut request = None;
    let mut enrollment = None;
    let mut service_profile = None;
    let mut review_profile = None;
    let mut repository = None;
    let mut report = None;
    let mut should_execute = false;
    while let Some(flag) = arguments.next() {
        if flag == "--execute" && !should_execute && action == "qualify" {
            should_execute = true;
            continue;
        }
        let slot = match flag.as_str() {
            "--request" => &mut request,
            "--enrollment" => &mut enrollment,
            "--service-profile" => &mut service_profile,
            "--review-profile" => &mut review_profile,
            "--repository" if action == "lifecycle-receipt" => &mut repository,
            "--report" if action == "lifecycle-receipt" => &mut report,
            _ => return Err(USAGE.to_owned()),
        };
        let value = arguments
            .next()
            .filter(|value| !value.is_empty() && !value.starts_with("--"))
            .ok_or(USAGE)?;
        if slot.replace(value).is_some() {
            return Err(USAGE.to_owned());
        }
    }
    Ok(WorkerFlags {
        request: request.ok_or(USAGE)?,
        enrollment: enrollment.ok_or(USAGE)?,
        service_profile: service_profile.ok_or(USAGE)?,
        review_profile: review_profile.ok_or(USAGE)?,
        repository,
        report,
        should_execute,
    })
}
