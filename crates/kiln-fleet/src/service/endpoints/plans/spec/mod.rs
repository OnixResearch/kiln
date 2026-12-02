//! Unit tests and shared fixtures for the fleet API service endpoints.

mod health;
mod queue;
mod toggles;

pub(super) fn test_content(ch: char) -> Result<kiln_types::ContentId, String> {
    kiln_types::ContentId::from_blake3_hex(ch.to_string().repeat(64)).map_err(|err| err.message)
}

pub(super) fn test_work(
    title: &str,
    priority: u8,
    is_interactive: bool,
    budget_attempts: u8,
    source_seed: char,
) -> Result<kiln_impl_core::ImplementationWork, String> {
    let mut effects = std::collections::BTreeSet::new();
    if is_interactive {
        effects.insert(kiln_impl_core::INTERACTIVE_AGENT_EFFECT.to_owned());
    }
    Ok(kiln_impl_core::ImplementationWork {
        schema: kiln_impl_core::IMPLEMENTATION_WORK_SCHEMA.to_owned(),
        revision: 1,
        actor: "operator".to_owned(),
        repository: "onix/kiln".to_owned(),
        project: "kiln".to_owned(),
        base: Some(
            kiln_types::ExternalRef::new("git", "commit", &"a".repeat(40))
                .map_err(|err| err.message)?,
        ),
        title: title.to_owned(),
        requested_outcome: format!("{title} done"),
        acceptance: vec![kiln_impl_core::AcceptanceObligation {
            id: "case".to_owned(),
            statement: format!("{title} passes"),
        }],
        dependencies: Vec::new(),
        permitted_paths: vec!["crates/kiln-fleet".to_owned()],
        permitted_effects: effects,
        verification_profile: test_content('b')?,
        budget: kiln_impl_core::WorkBudget {
            attempts: budget_attempts,
            minutes_per_attempt: 15,
        },
        terminal_policy: kiln_impl_core::TerminalPolicy::VerifiedPullRequest,
        priority,
        aliases: vec![kiln_impl_core::SourceRef {
            kind: kiln_impl_core::WorkSourceKind::CairnTask,
            source: kiln_types::ExternalRef::new("cairn", "task", title)
                .map_err(|err| err.message)?,
            native_id: title.to_owned(),
            version: test_content(source_seed)?,
        }],
    })
}

pub(super) fn test_service(
    root: &std::path::Path,
) -> Result<crate::gateway::core::Service, String> {
    let enrollment = kiln_impl_core::Enrollment {
        repositories: std::collections::BTreeSet::from(["onix/kiln".to_owned()]),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };
    let enrollment_path = root.join("enrollment.json");
    std::fs::write(
        &enrollment_path,
        serde_json::to_vec(&enrollment).map_err(|err| err.to_string())?,
    )
    .map_err(|err| err.to_string())?;
    let doc = serde_json::json!({
        "schema": "kiln.fleet.v1",
        "machine": "britton-desktop",
        "listen": ["127.0.0.1:8095"],
        "peers": {},
        "operators": ["britton-desktop"],
        "tailscale": root.join("tailscale"),
        "implementer": {
            "database": root.join("implementer.sqlite"),
            "enrollment": enrollment_path,
        },
        "inventory": root.join("inventory.json"),
        "swarm": null,
        "capture": null,
        "policy": {},
        "dispatch": { "enabled": false, "kinds": [] },
        "authority_operator": "britton-desktop",
    });
    let config = crate::config::FleetConfig::from_json(
        &serde_json::to_vec(&doc).map_err(|err| err.to_string())?,
    )?;
    crate::gateway::core::Service::new(config)
}

pub(super) fn empty_ledgers(
    service: &crate::gateway::core::Service,
) -> Result<(kiln_impl_core::WorkLedger, kiln_impl_core::AttemptLedger), String> {
    let mut pool = service
        .open("test")
        .map_err(|err| err.into_response().body.to_string())?;
    let implementer = crate::gateway::core::checked_out_mut(&mut pool)
        .map_err(|err| err.into_response().body.to_string())?;
    let work_ledger = implementer.work()?;
    let attempts = implementer.attempts()?;
    Ok((work_ledger, attempts))
}
