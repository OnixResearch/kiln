//! Unit tests for fleet cockpit snapshot models, parsers, and filters.

mod alpha;
mod beta;

use alloc::string::ToString;

#[test]
fn parses_valid_machines_and_clamps_permille_pressure() {
    let payload = r#"{
        "machines": [
            {
                "machine": "aspen3",
                "health": "available",
                "draining": false,
                "pressure": {
                    "cpu_permille": 825,
                    "memory_permille": 1450,
                    "gpu_permille": 1000,
                    "overloaded": true
                }
            },
            {
                "machine": "britton-desktop",
                "health": "degraded",
                "draining": true,
                "pressure": {
                    "cpu_permille": -50,
                    "memory_permille": "bad"
                }
            }
        ]
    }"#;
    let parsed = super::parse_machines_json(payload);
    assert_eq!(
        parsed,
        alloc::vec![
            super::MachineSnapshot {
                name: "aspen3".into(),
                health: "available".into(),
                draining: false,
                cpu_pct: Some(82),
                mem_pct: Some(100),
                gpu_pct: Some(100),
                overloaded: true,
                drift_state: None,
                pause_reason: None,
                taint_count: 0,
            },
            super::MachineSnapshot {
                name: "britton-desktop".into(),
                health: "degraded".into(),
                draining: true,
                cpu_pct: None,
                mem_pct: None,
                gpu_pct: None,
                overloaded: false,
                drift_state: None,
                pause_reason: None,
                taint_count: 0,
            },
        ]
    );
}

#[test]
fn parses_claims_and_dispatch_state() {
    let claims_json = r#"{
        "claims": [
            {
                "identity": "abc123",
                "scope": { "target": { "repository": "onixresearch/kiln" } },
                "holder": { "tool": "antigravity", "host": "aspen3" },
                "fence": 1279,
                "purpose": "Eliminate \"Vein\" seams"
            },
            {
                "scope": { "target": { "machine": "aspen1" } }
            }
        ]
    }"#;
    let claims = super::parse_claims_json(claims_json);
    assert_eq!(claims.len(), 2);
    assert_eq!(
        claims.first(),
        Some(&super::ClaimSnapshot {
            identity: "abc123".into(),
            scope: "onixresearch/kiln".into(),
            holder: "antigravity@aspen3".into(),
            fence: 1279,
            purpose: "Eliminate \"Vein\" seams".into(),
            expires_ms: None,
            state: None,
        })
    );
    assert_eq!(
        claims.get(1),
        Some(&super::ClaimSnapshot {
            identity: alloc::string::String::new(),
            scope: "aspen1".into(),
            holder: "agent@host".into(),
            fence: 0,
            purpose: alloc::string::String::new(),
            expires_ms: None,
            state: None,
        })
    );
    assert_eq!(
        super::parse_dispatch_state_json(r#"{"state":"running"}"#),
        Some("running".to_string())
    );
}

#[test]
fn parses_basic_work_and_windows_json() {
    let work_json = r#"{
        "ranked": [{ "repository": "kiln", "title": "Fix gate", "priority": 2, "interactive": true }],
        "blocked": [{ "title": "Waiting on lease" }]
    }"#;
    let work = super::parse_work_json(work_json);
    assert_eq!(
        work,
        alloc::vec![
            super::WorkSnapshot {
                repository: "kiln".into(),
                title: "Fix gate".into(),
                priority: 2,
                blocked: false,
                interactive: true,
                ..super::WorkSnapshot::default()
            },
            super::WorkSnapshot {
                repository: "repo".into(),
                title: "Waiting on lease".into(),
                priority: 0,
                blocked: true,
                interactive: false,
                ..super::WorkSnapshot::default()
            },
        ]
    );

    let windows_json = r#"{
        "windows": [
            { "pane_id": "%4", "title": "kiln-ui", "command": "cargo" },
            { "id": "%9", "name": "shell", "current_command": "zsh" }
        ]
    }"#;
    let panes = super::parse_windows_json("aspen3", windows_json);
    assert_eq!(
        panes,
        alloc::vec![
            super::PaneSnapshot {
                machine: "aspen3".into(),
                pane_id: "%4".into(),
                title: "kiln-ui".into(),
                command: "cargo".into(),
                ..super::PaneSnapshot::default()
            },
            super::PaneSnapshot {
                machine: "aspen3".into(),
                pane_id: "%9".into(),
                title: "shell".into(),
                command: "zsh".into(),
                ..super::PaneSnapshot::default()
            },
        ]
    );
}

#[test]
fn rejects_malformed_json_and_handles_missing_fields_safely() {
    assert!(super::parse_machines_json("{not valid json").is_empty());
    assert!(super::parse_machines_json(r#"{"machines":"wrong-type"}"#).is_empty());
    assert!(super::parse_machines_json(r#"{"machines":[123,null]} trailing"#).is_empty());
    assert!(super::parse_claims_json("[]").is_empty());
    assert!(super::parse_work_json("{}").is_empty());
    assert!(super::parse_windows_json("aspen3", r#"{"windows":[null]}"#).is_empty());
    assert_eq!(super::parse_dispatch_state_json(r#"{"state":42}"#), None);

    let defaulted = super::parse_machines_json(r#"{"machines":[{}]}"#);
    assert_eq!(
        defaulted,
        alloc::vec![super::MachineSnapshot {
            name: "unknown".into(),
            health: "unknown".into(),
            draining: false,
            cpu_pct: None,
            mem_pct: None,
            gpu_pct: None,
            overloaded: false,
            drift_state: None,
            pause_reason: None,
            taint_count: 0,
        }]
    );
}

#[test]
fn case_insensitive_filtering_and_sections_behave_deterministically() {
    assert!(super::matches_filter("Aspen3-Compute", ""));
    assert!(super::matches_filter("Aspen3-Compute", "aspen3"));
    assert!(super::matches_filter("aspen3-compute", "ASPEN3"));
    assert!(!super::matches_filter("aspen", "aspen3-compute"));
    assert!(!super::matches_filter("leviathan", "aspen"));

    let snap = super::CockpitSnapshot {
        machines: alloc::vec![super::MachineSnapshot {
            name: "Aspen3".into(),
            health: "Available".into(),
            ..super::MachineSnapshot::default()
        }],
        claims: alloc::vec![super::ClaimSnapshot {
            scope: "OnixResearch/kiln".into(),
            holder: "Antigravity@Aspen3".into(),
            purpose: "UI Unify".into(),
            ..super::ClaimSnapshot::default()
        }],
        work: alloc::vec![super::WorkSnapshot {
            repository: "OnixResearch/kiln".into(),
            title: "Hoist Identity".into(),
            ..super::WorkSnapshot::default()
        }],
        panes: alloc::vec![super::PaneSnapshot {
            machine: "Aspen3".into(),
            pane_id: "%1".into(),
            title: "Build".into(),
            command: "cargo".into(),
            ..super::PaneSnapshot::default()
        }],
        dispatch_state: "running".into(),
        error: None,
        observed_at_ms: 100,
        head_rv: 0,
        finalizers: alloc::vec::Vec::new(),
        ..super::CockpitSnapshot::default()
    };

    assert_eq!(snap.filtered_machines("ASPEN").len(), 1);
    assert_eq!(snap.filtered_claims("unify").len(), 1);
    assert_eq!(snap.filtered_work("hoist").len(), 1);
    assert_eq!(snap.filtered_panes("CARGO").len(), 1);
    assert!(snap.filtered_machines("missing").is_empty());

    assert_eq!(
        super::CockpitSection::parse("machines"),
        Ok(super::CockpitSection::Machines)
    );
    assert_eq!(
        super::CockpitSection::Machines.next(),
        super::CockpitSection::Claims
    );
    assert_eq!(
        super::CockpitSection::Egglog.next(),
        super::CockpitSection::Machines
    );
    assert!(super::CockpitSection::parse("invalid").is_err());
}
