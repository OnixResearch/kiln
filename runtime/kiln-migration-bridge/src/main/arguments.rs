use std::net::SocketAddr;
use std::path::PathBuf;

use kiln_migration_bridge::Side;

const MAXIMUM_ARGUMENT_PAIRS: usize = 9;
pub(super) const USAGE: &str = "usage: kiln-migration-bridge <source|target> --plan FILE \
--expectation FILE --key FILE --bind IP:PORT --handoff FILE --state DIR --evidence DIR \
--vmm-pid PID --vmm-binary PATH";

#[derive(Debug, Default)]
struct Fields {
    plan: Option<PathBuf>,
    expectation: Option<PathBuf>,
    key: Option<PathBuf>,
    bind: Option<SocketAddr>,
    handoff: Option<PathBuf>,
    state: Option<PathBuf>,
    evidence: Option<PathBuf>,
    vmm_pid: Option<u32>,
    vmm_binary: Option<PathBuf>,
}

/// Every argument is required and explicit; nothing has a default.
#[derive(Debug)]
pub(super) struct Arguments {
    pub(super) side: Side,
    pub(super) plan: PathBuf,
    pub(super) expectation: PathBuf,
    pub(super) key: PathBuf,
    pub(super) bind: SocketAddr,
    pub(super) handoff: PathBuf,
    pub(super) state: PathBuf,
    pub(super) evidence: PathBuf,
    pub(super) vmm_pid: u32,
    pub(super) vmm_binary: PathBuf,
}

pub(super) fn parse(mut arguments: impl Iterator<Item = String>) -> Result<Arguments, String> {
    let side = match arguments.next().as_deref() {
        Some("source") => Side::Source,
        Some("target") => Side::Target,
        _ => return Err(USAGE.to_owned()),
    };
    let mut fields = Fields::default();
    for _pair in 0..MAXIMUM_ARGUMENT_PAIRS {
        let Some(flag) = arguments.next() else {
            break;
        };
        let value = arguments
            .next()
            .ok_or_else(|| format!("{flag} requires a value\n{USAGE}"))?;
        match flag.as_str() {
            "--plan" => set(&mut fields.plan, PathBuf::from(value), &flag)?,
            "--expectation" => set(&mut fields.expectation, PathBuf::from(value), &flag)?,
            "--key" => set(&mut fields.key, PathBuf::from(value), &flag)?,
            "--bind" => set(&mut fields.bind, parsed(&value, &flag)?, &flag)?,
            "--handoff" => set(&mut fields.handoff, PathBuf::from(value), &flag)?,
            "--state" => set(&mut fields.state, PathBuf::from(value), &flag)?,
            "--evidence" => set(&mut fields.evidence, PathBuf::from(value), &flag)?,
            "--vmm-pid" => set(&mut fields.vmm_pid, parsed(&value, &flag)?, &flag)?,
            "--vmm-binary" => set(&mut fields.vmm_binary, PathBuf::from(value), &flag)?,
            _ => return Err(format!("unknown argument {flag}\n{USAGE}")),
        }
    }
    if arguments.next().is_some() {
        return Err(format!("too many arguments\n{USAGE}"));
    }
    Ok(Arguments {
        side,
        plan: required(fields.plan, "--plan")?,
        expectation: required(fields.expectation, "--expectation")?,
        key: required(fields.key, "--key")?,
        bind: required(fields.bind, "--bind")?,
        handoff: required(fields.handoff, "--handoff")?,
        state: required(fields.state, "--state")?,
        evidence: required(fields.evidence, "--evidence")?,
        vmm_pid: required(fields.vmm_pid, "--vmm-pid")?,
        vmm_binary: required(fields.vmm_binary, "--vmm-binary")?,
    })
}

fn set<T>(slot: &mut Option<T>, value: T, flag: &str) -> Result<(), String> {
    if slot.replace(value).is_some() {
        return Err(format!("{flag} given twice"));
    }
    Ok(())
}

fn parsed<T: std::str::FromStr>(value: &str, flag: &str) -> Result<T, String> {
    value
        .parse()
        .map_err(|_| format!("{flag} has an invalid value {value:?}"))
}

fn required<T>(value: Option<T>, flag: &str) -> Result<T, String> {
    value.ok_or_else(|| format!("{flag} is required\n{USAGE}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments(side: &str) -> Vec<String> {
        [
            side,
            "--plan",
            "/run/kiln/plan.json",
            "--expectation",
            "/run/kiln/expectation.json",
            "--key",
            "/run/kiln/key",
            "--bind",
            "192.168.1.132:47110",
            "--handoff",
            "/run/kiln/handoff.preserves",
            "--state",
            "/run/kiln/state",
            "--evidence",
            "/run/kiln/evidence",
            "--vmm-pid",
            "4242",
            "--vmm-binary",
            "/nix/store/x-cloud-hypervisor-54.0/bin/cloud-hypervisor",
        ]
        .map(str::to_owned)
        .to_vec()
    }

    #[test]
    fn parses_every_required_argument() -> Result<(), String> {
        let parsed = parse(arguments("target").into_iter())?;
        assert_eq!(parsed.side, Side::Target);
        assert_eq!(parsed.vmm_pid, 4242);
        assert_eq!(parsed.bind, SocketAddr::from(([192, 168, 1, 132], 47110)));
        assert_eq!(parse(arguments("source").into_iter())?.side, Side::Source);
        Ok(())
    }

    #[test]
    fn refuses_missing_duplicate_unknown_and_malformed_arguments() {
        let mut missing = arguments("source");
        missing.truncate(missing.len() - 2);
        assert!(parse(missing.into_iter()).is_err());
        let mut duplicate = arguments("source");
        duplicate.extend(["--plan".to_owned(), "/other".to_owned()]);
        assert!(parse(duplicate.into_iter()).is_err());
        let mut unknown = arguments("source");
        if let Some(flag) = unknown.get_mut(1) {
            *flag = "--relay".to_owned();
        }
        assert!(parse(unknown.into_iter()).is_err());
        let mut malformed = arguments("source");
        if let Some(value) = malformed.get_mut(8) {
            *value = "not-an-address".to_owned();
        }
        assert!(parse(malformed.into_iter()).is_err());
        assert!(parse(arguments("both").into_iter()).is_err());
    }
}
