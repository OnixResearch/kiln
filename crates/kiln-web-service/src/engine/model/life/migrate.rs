//! `kiln-web-service automation-migrate`: the explicit, operator-confirmed path
//! for changing the retained automation authority.
//!
//! Boot never rewrites authority: a policy whose immutable fields (projects,
//! references, triggers, cadences, ceilings, record bounds) differ from the
//! retained ones is refused. Runtime-owned settings (`enabled`, `interval_ms`,
//! `next_due_ms`) are reconciled at boot and need no migration. This command is
//! how an intentional structural change is applied: it refuses to run without
//! `--confirm`, opens the exclusive durable store (so the service must be
//! stopped), re-pins the authority and writes one audit record per change.

const CONFIRM_FLAG: &str = "--confirm";

pub const AUTOMATION_MIGRATE_USAGE: &str = "usage: kiln-web-service automation-migrate (--config <path> | --profile <path>) --automation <path> --confirm\n  Re-pins the retained automation authority to the given policy file, adds and removes\n  registrations, and re-applies the declared runtime settings. Stop the service first.\n  Refuses without --confirm. A registration with retained source or delivery history\n  cannot be removed.";

const CONFIRMATION_REQUIRED: &str = "automation-migrate rewrites retained automation authority and refuses to run without --confirm (stop the service, review the policy file, then re-run with --confirm)";

fn is_help(arguments: &[String]) -> bool {
    arguments.iter().any(|arg| arg == "--help" || arg == "-h")
}

/// Run the migration for `automation-migrate` arguments and return the report.
///
/// # Errors
/// Refuses without `--confirm` before reading any file or opening any store;
/// otherwise fails closed on an invalid profile, a held store lock or a policy
/// that cannot be reconciled with the retained ledgers.
pub fn automation_migrate_cli_args(arguments: &[String]) -> Result<String, String> {
    if is_help(arguments) {
        return Ok(AUTOMATION_MIGRATE_USAGE.to_owned());
    }
    if !arguments.iter().any(|arg| arg == CONFIRM_FLAG) {
        return Err(CONFIRMATION_REQUIRED.into());
    }
    let forwarded = arguments.iter().filter(|arg| *arg != CONFIRM_FLAG).cloned();
    let config = crate::wsconfig::parse_service_cli_args(forwarded).map_err(|error| match error {
        crate::wsconfig::ServiceCliError::Help => AUTOMATION_MIGRATE_USAGE.to_owned(),
        crate::wsconfig::ServiceCliError::Usage(message)
        | crate::wsconfig::ServiceCliError::Config(message) => {
            format!("{message}\n{AUTOMATION_MIGRATE_USAGE}")
        }
    })?;
    let automation = config
        .options
        .automation_profile()?
        .ok_or("automation-migrate requires --automation <path>")?;
    let profile = crate::profile::ServiceProfile::load(&config.profile)?;
    let mut engine = crate::engine::Engine::open(profile)?;
    let applied = engine.migrate_automation(automation)?;
    let mut report = format!(
        "automation authority migrated: {} registration change(s) audited",
        applied.len()
    );
    for line in applied {
        report.push_str("\n  ");
        report.push_str(&line);
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn refuses_without_confirm_before_touching_any_file() {
        let result = automation_migrate_cli_args(&args(&[
            "--profile",
            "/nonexistent/service.json",
            "--automation",
            "/nonexistent/automation.json",
        ]));
        assert_eq!(result, Err(CONFIRMATION_REQUIRED.to_owned()));
    }

    #[test]
    fn confirmed_run_still_requires_an_automation_policy() {
        let result = automation_migrate_cli_args(&args(&[
            "--profile",
            "/nonexistent/service.json",
            "--confirm",
        ]));
        assert_eq!(
            result,
            Err("automation-migrate requires --automation <path>".to_owned())
        );
    }

    #[test]
    fn help_is_available_without_confirm() {
        assert_eq!(
            automation_migrate_cli_args(&args(&["--help"])),
            Ok(AUTOMATION_MIGRATE_USAGE.to_owned())
        );
    }
}
