//! Unit tests for fleet claim scopes.

use alloc::string::ToString;

fn parsed_scope(text: &str) -> super::FleetScope {
    super::parse_scope_text(text).unwrap_or_else(|_| unreachable!())
}

#[test]
// r[verify kiln.fleet.scope] r[verify kiln.fleet.scope.scenario.containment]
fn containment_and_case_overlap() {
    let claimed = parsed_scope("OnixResearch/kiln crates/kiln-core");
    for other in [
        "onixresearch/kiln crates",
        "OnixResearch/kiln .",
        "OnixResearch/kiln crates/kiln-core/src/fleet",
        "OnixResearch/kiln crates/kiln-core",
        "OnixResearch/kiln ./crates/kiln-core/",
    ] {
        assert!(super::overlaps(&claimed, &parsed_scope(other)), "{other}");
        assert!(super::overlaps(&parsed_scope(other), &claimed), "{other}");
    }
    for other in [
        "OnixResearch/kiln crates/kiln-corex",
        "OnixResearch/other crates/kiln-core",
        "aspen3 system",
        "OnixResearch/kiln docs",
    ] {
        assert!(!super::overlaps(&claimed, &parsed_scope(other)), "{other}");
        assert!(!super::overlaps(&parsed_scope(other), &claimed), "{other}");
    }
    // Directional containment: inner paths are contained, parent/whole scopes are not.
    assert!(super::contains_scope(
        &claimed,
        &parsed_scope("OnixResearch/kiln crates/kiln-core")
    ));
    assert!(super::contains_scope(
        &claimed,
        &parsed_scope("OnixResearch/kiln crates/kiln-core/src/fleet")
    ));
    assert!(super::contains_scope(
        &parsed_scope("OnixResearch/kiln ."),
        &claimed
    ));
    assert!(!super::contains_scope(
        &claimed,
        &parsed_scope("OnixResearch/kiln .")
    ));
    assert!(!super::contains_scope(
        &claimed,
        &parsed_scope("OnixResearch/kiln crates")
    ));
    assert!(!super::contains_scope(
        &claimed,
        &parsed_scope("OnixResearch/kiln crates/kiln-corex")
    ));
}

#[test]
// r[verify kiln.fleet.scope]
fn machine_scopes_contain_paths_but_not_units() {
    let whole = parsed_scope("aspen3 system");
    assert_eq!(whole.path, super::ScopePath::Whole);
    assert!(super::overlaps(
        &whole,
        &parsed_scope("aspen3 kiln.service")
    ));
    assert!(super::overlaps(&whole, &parsed_scope("aspen3 /var/lib")));
    assert!(super::overlaps(
        &parsed_scope("aspen3 /var"),
        &parsed_scope("aspen3 /var/lib/kiln")
    ));
    assert_eq!(parsed_scope("aspen3 /"), whole);
    assert!(super::overlaps(
        &parsed_scope("aspen3 /"),
        &parsed_scope("aspen3 /etc")
    ));
    assert!(super::overlaps(
        &parsed_scope("aspen3 /"),
        &parsed_scope("aspen3 kiln.service")
    ));
    assert!(!super::overlaps(
        &parsed_scope("aspen3 /var"),
        &parsed_scope("aspen3 /variable")
    ));
    assert!(!super::overlaps(
        &parsed_scope("aspen3 kiln"),
        &parsed_scope("aspen3 kiln.service")
    ));
    assert!(!super::overlaps(
        &parsed_scope("aspen3 /etc"),
        &parsed_scope("aspen3 kiln.service")
    ));
    assert!(!super::overlaps(
        &parsed_scope("aspen3 system"),
        &parsed_scope("aspen1 system")
    ));
    assert_eq!(parsed_scope("aspen3 /var/lib/").path_text(), "/var/lib");
}

#[test]
// r[verify kiln.fleet.scope]
fn canonical_text_and_subjects() {
    let parsed = parsed_scope("OnixResearch/Kiln ./crates/");
    assert_eq!(
        parsed.target,
        super::FleetTarget::Repository("onixresearch/kiln".to_string())
    );
    assert_eq!(parsed.text(), "onixresearch/kiln crates");
    assert_eq!(
        super::scope_subject(super::ClaimVerb::Claim, &parsed),
        "CLAIM onixresearch/kiln crates"
    );
    assert_eq!(
        super::scope_subject(
            super::ClaimVerb::Release,
            &parsed_scope("OnixResearch/kiln .")
        ),
        "RELEASE onixresearch/kiln ."
    );
    assert_eq!(
        parsed_scope("OnixResearch/kiln ./").path,
        super::ScopePath::Whole
    );
    assert_eq!(
        parsed_scope("OnixResearch/kiln system").path,
        super::ScopePath::Path("system".to_string())
    );
    assert!(parsed.validate().is_ok());
    let uncanonical = super::FleetScope {
        target: super::FleetTarget::Repository("OnixResearch/kiln".to_string()),
        path: super::ScopePath::Path("crates/".to_string()),
    };
    assert!(uncanonical.validate().is_err());
}

#[test]
// r[verify kiln.fleet.scope.scenario.malformed]
fn malformed_scopes_are_refused() {
    let long = "a".repeat(crate::swarm::MAX_SCOPE_BYTES + 1);
    let long_repository = alloc::format!("o/{}", "r".repeat(crate::swarm::MAX_REPOSITORY_BYTES));
    let cases: [(&str, &str); 17] = [
        ("OnixResearch/kiln", "crates/../secrets"),
        ("OnixResearch/kiln", ".."),
        ("OnixResearch/kiln", "/etc"),
        ("OnixResearch/kiln", "crates\u{7}"),
        ("OnixResearch/kiln", ""),
        ("OnixResearch/kiln", &long),
        (&long_repository, "crates"),
        ("OnixResearch/kiln", "crates//core"),
        ("OnixResearch/kiln", "crates/./core"),
        ("OnixResearch/kiln", "crates core"),
        ("OnixResearch/kiln/extra", "crates"),
        ("/kiln", "crates"),
        ("Aspen3", "system"),
        ("-aspen", "system"),
        ("aspen3", "var/lib"),
        ("aspen3", "/var/../etc"),
        ("aspen3", ".."),
    ];
    for (target, path) in cases {
        let refused = super::parse_scope(target, path);
        assert!(refused.is_err(), "{target} {path}");
        assert!(
            refused
                .err()
                .is_some_and(|diagnostic| diagnostic.code.starts_with("fleet_scope")),
            "{target} {path}"
        );
    }
    assert!(super::parse_scope_text("OnixResearch/kiln").is_err());
    assert!(super::parse_scope("", "crates").is_err());
    assert!(super::parse_scope("onix/kiln", "crates/kiln\u{e9}").is_err());
}
