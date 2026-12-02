pub mod parta;
pub mod partb;

pub fn fallback_registry() -> kiln_web_service::runbooks::RunbookRegistry {
    kiln_web_service::runbooks::RunbookRegistry {
        schema: kiln_web_service::runbooks::RUNBOOK_REGISTRY_SCHEMA.into(),
        runbooks: vec![
            parta::flake_update_def(),
            parta::security_audit_def(),
            partb::license_scaffold_def(),
            partb::release_cut_def(),
        ],
        grants: vec![kiln_web_service::runbooks::RunbookGrant {
            principal: "local:operator".into(),
            runbooks: vec![
                "flake-update".into(),
                "license-ci-scaffold".into(),
                "release-cut".into(),
            ],
            not_after_ms: Some(2_000_000_000_000),
        }],
        notifications: Vec::new(),
    }
}

pub fn load_registry_or_export() -> super::TestResult<kiln_web_service::runbooks::RunbookRegistry> {
    let seed_ncl = super::catalog_dir()?.join("registry.seed.ncl");
    if let Ok(output) = std::process::Command::new("nickel")
        .args(["export", "--format", "json"])
        .arg(&seed_ncl)
        .output()
        && output.status.success()
    {
        let reg: kiln_web_service::runbooks::RunbookRegistry =
            serde_json::from_slice(&output.stdout)?;
        reg.admit()
            .map_err(|err| format!("admit registry: {err:?}"))?;
        assert_eq!(fallback_registry(), reg);
        return Ok(reg);
    }
    Ok(fallback_registry())
}
