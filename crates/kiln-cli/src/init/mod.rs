//! Local workspace initialization (`kiln init`).
//!
//! Pure configuration planning and validation live in [`blueprint`] and
//! [`checks`]; filesystem inspection, token/TLS generation, and atomic
//! directory creation stay in [`apply`].

mod apply;
mod blueprint;
mod checks;
#[cfg(test)]
mod tests;
mod tls;

pub(crate) const USAGE: &str = "\
usage: kiln init --repo PATH --out DIR [--project ID]

options:
  --repo PATH     existing local Git repository directory to bind
  --out DIR       new directory to create for generated workspace files (refuses existing paths)
  --project ID    optional project identifier (alphanumeric, '-', '_', '.'; max 100 chars)
  --help, -h      print this text";

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Action {
    Help,
    Create {
        repo: std::path::PathBuf,
        out: std::path::PathBuf,
        project: Option<String>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Error {
    Usage(String),
    Failed(String),
}

/// Parse `kiln init` arguments without touching the filesystem.
pub(crate) fn parse_args(arguments: impl Iterator<Item = String>) -> Result<Action, Error> {
    let mut args: Vec<String> = arguments.collect();
    if args.len() == 1
        && args
            .first()
            .is_some_and(|arg| matches!(arg.as_str(), "--help" | "-h" | "help"))
    {
        return Ok(Action::Help);
    }
    let mut repo: Option<std::path::PathBuf> = None;
    let mut out: Option<std::path::PathBuf> = None;
    let mut project: Option<String> = None;
    let mut iter = args.drain(..);
    while let Some(flag) = iter.next() {
        if matches!(flag.as_str(), "--help" | "-h") {
            return Err(Error::Usage(USAGE.to_owned()));
        }
        match flag.as_str() {
            "--repo" => {
                if repo.is_some() {
                    return Err(Error::Usage(USAGE.to_owned()));
                }
                repo = Some(std::path::PathBuf::from(next_flag_value(&mut iter)?));
            }
            "--out" => {
                if out.is_some() {
                    return Err(Error::Usage(USAGE.to_owned()));
                }
                out = Some(std::path::PathBuf::from(next_flag_value(&mut iter)?));
            }
            "--project" => {
                if project.is_some() {
                    return Err(Error::Usage(USAGE.to_owned()));
                }
                project = Some(next_flag_value(&mut iter)?);
            }
            _ => return Err(Error::Usage(USAGE.to_owned())),
        }
    }
    let (Some(repo), Some(out)) = (repo, out) else {
        return Err(Error::Usage(USAGE.to_owned()));
    };
    Ok(Action::Create { repo, out, project })
}

pub(crate) fn next_non_flag_value(iter: &mut impl Iterator<Item = String>) -> Option<String> {
    iter.next()
        .filter(|value| !value.is_empty() && !value.starts_with("--"))
}

pub(crate) fn set_option_once<T, E>(
    slot: &mut Option<T>,
    value: T,
    on_duplicate: impl FnOnce() -> E,
) -> Result<(), E> {
    if slot.is_some() {
        return Err(on_duplicate());
    }
    *slot = Some(value);
    Ok(())
}

fn next_flag_value(iter: &mut impl Iterator<Item = String>) -> Result<String, Error> {
    next_non_flag_value(iter).ok_or_else(|| Error::Usage(USAGE.to_owned()))
}

/// Imperative shell entry point for `kiln init`.
pub(crate) fn run(
    arguments: impl Iterator<Item = String>,
    context: &crate::runtime::ProcessContext,
) -> Result<String, Error> {
    let action = parse_args(arguments)?;
    let Action::Create { repo, out, project } = action else {
        return Ok(USAGE.to_owned());
    };
    apply::create_workspace(&repo, &out, project.as_deref(), context).map_err(Error::Failed)
}
