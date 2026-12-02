use std::io::Read;

pub(crate) fn check_workspace(path: &std::path::Path) -> Vec<super::Check> {
    let raw = match read_bounded_text(path) {
        Ok(text) => text,
        Err(error) => {
            return vec![super::Check {
                name: "config.read".to_owned(),
                severity: super::CheckSeverity::Error,
                detail: format!("{}: {error}", path.display()),
            }];
        }
    };

    let base_dir = path.parent().unwrap_or_else(|| std::path::Path::new(""));
    let validated = match super::config::validate_workspace(&raw, base_dir) {
        Ok(validated) => validated,
        Err(error) => {
            return vec![super::Check {
                name: "config.schema".to_owned(),
                severity: super::CheckSeverity::Error,
                detail: error,
            }];
        }
    };

    let mut checks = Vec::with_capacity(validated.referenced_paths.len() + 2);
    checks.push(super::Check {
        name: "config.schema".to_owned(),
        severity: super::CheckSeverity::Ok,
        detail: format!(
            "{} ({})",
            path.display(),
            super::config::WORKSPACE_SCHEMA_V1
        ),
    });
    for item in &validated.referenced_paths {
        let check = match std::fs::metadata(&item.path) {
            Ok(_) => super::Check {
                name: format!("config.path.{}", item.field),
                severity: super::CheckSeverity::Ok,
                detail: item.path.display().to_string(),
            },
            Err(error) => super::Check {
                name: format!("config.path.{}", item.field),
                severity: super::CheckSeverity::Error,
                detail: format!("missing {} ({error})", item.path.display()),
            },
        };
        checks.push(check);
    }
    checks.push(load_profile_check(&validated.profile));
    checks
}

fn load_profile_check(profile_path: &std::path::Path) -> super::Check {
    match kiln_web_service::profile::ServiceProfile::load(profile_path) {
        Ok(profile) => super::Check {
            name: "config.profile.load".to_owned(),
            severity: super::CheckSeverity::Ok,
            detail: format!(
                "service '{}' ({} projects)",
                profile.service_id,
                profile.projects.len()
            ),
        },
        Err(error) => super::Check {
            name: "config.profile.load".to_owned(),
            severity: super::CheckSeverity::Error,
            detail: format!("{}: {error}", profile_path.display()),
        },
    }
}

fn read_bounded_text(path: &std::path::Path) -> Result<String, String> {
    let file = std::fs::File::open(path).map_err(|error| format!("cannot open config: {error}"))?;
    let limit = u64::try_from(super::config::MAX_BYTES)
        .map_err(|_| "config size bound does not fit host".to_owned())?
        + 1;
    let mut bytes = Vec::new();
    file.take(limit)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("cannot read config: {error}"))?;
    if bytes.len() > super::config::MAX_BYTES {
        return Err(format!(
            "config exceeds {} byte limit",
            super::config::MAX_BYTES
        ));
    }
    String::from_utf8(bytes).map_err(|_| "config must be valid UTF-8".to_owned())
}
