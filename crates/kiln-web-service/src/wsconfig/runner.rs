/// Admitted CLI configuration ready for `server::check_with_options` or `server::run_with_options`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ServiceCliConfig {
    pub profile: std::path::PathBuf,
    pub options: crate::server::Options,
}

/// Pure parsing or configuration error produced by `parse_service_cli_args`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ServiceCliError {
    Help,
    Usage(String),
    Config(String),
}

#[derive(Debug, Default)]
struct ParsedCliFlags {
    config: Option<std::path::PathBuf>,
    profile: Option<std::path::PathBuf>,
    options: crate::server::Options,
}

fn next_flag_value(
    flag: &str,
    arguments: &mut impl Iterator<Item = String>,
) -> Result<std::path::PathBuf, ServiceCliError> {
    let Some(value) = arguments.next().filter(|value| !value.starts_with("--")) else {
        return Err(ServiceCliError::Usage(format!("missing value for {flag}")));
    };
    super::schema::validate_path_str(&value, flag).map_err(ServiceCliError::Usage)?;
    Ok(std::path::PathBuf::from(value))
}

fn parse_service_cli_flags(
    mut arguments: impl Iterator<Item = String>,
) -> Result<ParsedCliFlags, ServiceCliError> {
    let mut parsed = ParsedCliFlags::default();
    while let Some(flag) = arguments.next() {
        if flag == "--help" || flag == "-h" {
            return Err(ServiceCliError::Help);
        }
        if flag == "--repository-root" {
            let value = next_flag_value(&flag, &mut arguments)?;
            if parsed.options.repository_roots.len() >= super::MAX_REPOSITORY_ROOTS {
                return Err(ServiceCliError::Usage(format!(
                    "--repository-root exceeds {} entries",
                    super::MAX_REPOSITORY_ROOTS
                )));
            }
            parsed.options.repository_roots.push(value);
            continue;
        }
        let slot = match flag.as_str() {
            "--config" => &mut parsed.config,
            "--profile" => &mut parsed.profile,
            _ => super::schema::option_slot(&mut parsed.options, &flag)
                .ok_or_else(|| ServiceCliError::Usage(format!("unknown flag {flag}")))?,
        };
        if slot.is_some() {
            return Err(ServiceCliError::Usage(format!("duplicate {flag} flag")));
        }
        *slot = Some(next_flag_value(&flag, &mut arguments)?);
    }
    if parsed.config.is_none() && parsed.profile.is_none() {
        return Err(ServiceCliError::Usage(
            "expected --config <path> or --profile <path>".to_owned(),
        ));
    }
    Ok(parsed)
}

fn merge_cli_overrides(
    base_profile: Option<std::path::PathBuf>,
    mut base_options: crate::server::Options,
    mut cli: ParsedCliFlags,
) -> Result<ServiceCliConfig, ServiceCliError> {
    let profile = cli.profile.or(base_profile).ok_or_else(|| {
        ServiceCliError::Usage("expected --config <path> or --profile <path>".to_owned())
    })?;
    for flag in super::schema::OPTION_FLAGS {
        if let Some(value) =
            super::schema::option_slot(&mut cli.options, flag).and_then(Option::take)
            && let Some(slot) = super::schema::option_slot(&mut base_options, flag)
        {
            *slot = Some(value);
        }
    }
    if base_options.repository_roots.len() + cli.options.repository_roots.len()
        > super::MAX_REPOSITORY_ROOTS
    {
        return Err(ServiceCliError::Config(format!(
            "combined repository_roots exceeds {} entries",
            super::MAX_REPOSITORY_ROOTS
        )));
    }
    base_options
        .repository_roots
        .extend(cli.options.repository_roots);
    Ok(ServiceCliConfig {
        profile,
        options: base_options,
    })
}

/// Parse `serve`/`check` CLI arguments, loading `--config` if present and merging explicit overrides.
pub fn parse_service_cli_args(
    arguments: impl Iterator<Item = String>,
) -> Result<ServiceCliConfig, ServiceCliError> {
    let flags = parse_service_cli_flags(arguments)?;
    let (base_profile, base_options) = match flags.config.as_deref() {
        Some(path) => {
            let (profile, options) =
                super::decode::load_workspace_config(path).map_err(ServiceCliError::Config)?;
            (Some(profile), options)
        }
        None => (None, crate::server::Options::default()),
    };
    merge_cli_overrides(base_profile, base_options, flags)
}

/// Shared CLI entrypoint for `kiln-web-service` and `kiln-cli` (`check` / `serve`).
pub fn run_service_cli(command: &str, arguments: impl Iterator<Item = String>) -> i32 {
    if !matches!(command, "check" | "serve") {
        eprintln!("{}", super::SERVICE_USAGE);
        return 2;
    }
    let config = match parse_service_cli_args(arguments) {
        Ok(config) => config,
        Err(ServiceCliError::Help) => {
            println!("{}", super::SERVICE_USAGE);
            return 0;
        }
        Err(ServiceCliError::Usage(message)) => {
            eprintln!("kiln-web-service: {message}\n{}", super::SERVICE_USAGE);
            return 2;
        }
        Err(ServiceCliError::Config(message)) => {
            eprintln!("kiln-web-service: {message}");
            return 1;
        }
    };
    let result = if command == "check" {
        crate::server::check_with_options(&config.profile, &config.options)
    } else {
        crate::server::run_with_options(&config.profile, &config.options)
    };
    match result {
        Ok(()) => 0,
        Err(message) => {
            eprintln!("kiln-web-service: {message}");
            1
        }
    }
}
