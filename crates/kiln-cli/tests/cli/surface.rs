const COMMANDS: [&str; 11] = [
    "init",
    "doctor",
    "check",
    "serve",
    "fleet",
    "ci",
    "dashboard",
    "demo",
    "evidence",
    "host-qualify",
    "native-git",
];

// r[verify kiln.cli.help]
// r[verify kiln.cli.help.scenario.help]
#[test]
fn every_help_spelling_prints_the_same_usage_on_standard_output() -> Result<(), String> {
    let long = crate::harness::run_kiln(&["--help"])?;
    assert_eq!(long.status.code(), Some(crate::harness::EXIT_SUCCESS));
    assert!(long.stderr.is_empty());
    let usage = crate::harness::utf8_text(&long.stdout)?;
    assert!(usage.starts_with(crate::harness::USAGE_PREFIX), "{usage}");
    for command in COMMANDS {
        assert!(
            usage.contains(&format!("\n  {command}")),
            "usage does not list {command}: {usage}"
        );
    }
    for spelling in ["-h", "help"] {
        let output = crate::harness::run_kiln(&[spelling])?;
        assert_eq!(
            output.status.code(),
            Some(crate::harness::EXIT_SUCCESS),
            "{spelling}"
        );
        assert_eq!(output.stdout, long.stdout, "{spelling}");
        assert!(output.stderr.is_empty(), "{spelling}");
    }
    Ok(())
}

// r[verify kiln.cli.help.scenario.refused]
#[test]
fn unusable_input_is_refused_on_standard_error_only() -> Result<(), String> {
    crate::harness::assert_refused(&[
        (
            &[],
            crate::harness::EXIT_USAGE,
            crate::harness::USAGE_PREFIX,
        ),
        (
            &["--helpx"],
            crate::harness::EXIT_FAILURE,
            "unsupported command: --helpx",
        ),
        (
            &["-help"],
            crate::harness::EXIT_FAILURE,
            "unsupported command: -help",
        ),
        (
            &["--help", "demo"],
            crate::harness::EXIT_USAGE,
            crate::harness::USAGE_PREFIX,
        ),
        (
            &["help", "dashboard"],
            crate::harness::EXIT_USAGE,
            crate::harness::USAGE_PREFIX,
        ),
    ])
}

// r[verify kiln.cli.version]
// r[verify kiln.cli.version.scenario.version]
#[test]
fn both_version_spellings_print_the_name_and_package_version() -> Result<(), String> {
    let expected = format!("kiln {}\n", env!("CARGO_PKG_VERSION"));
    for spelling in ["--version", "-V"] {
        let output = crate::harness::run_kiln(&[spelling])?;
        assert_eq!(
            output.status.code(),
            Some(crate::harness::EXIT_SUCCESS),
            "{spelling}"
        );
        assert_eq!(
            crate::harness::utf8_text(&output.stdout)?,
            expected,
            "{spelling}"
        );
        assert!(output.stderr.is_empty(), "{spelling}");
    }
    let usage = crate::harness::run_kiln(&["--help"])?;
    assert!(
        crate::harness::utf8_text(&usage.stdout)?.contains("\n  --version, -V"),
        "usage does not name the version request"
    );
    Ok(())
}

// r[verify kiln.cli.version.scenario.refused]
#[test]
fn a_version_request_takes_no_argument_and_has_no_other_spelling() -> Result<(), String> {
    crate::harness::assert_refused(&[
        (
            &["--version", "demo"],
            crate::harness::EXIT_USAGE,
            crate::harness::USAGE_PREFIX,
        ),
        (
            &["-V", "--help"],
            crate::harness::EXIT_USAGE,
            crate::harness::USAGE_PREFIX,
        ),
        (
            &["-v"],
            crate::harness::EXIT_FAILURE,
            "unsupported command: -v",
        ),
        (
            &["version"],
            crate::harness::EXIT_FAILURE,
            "unsupported command: version",
        ),
        (
            &["--ver"],
            crate::harness::EXIT_FAILURE,
            "unsupported command: --ver",
        ),
    ])
}

#[test]
fn help_lists_related_binaries_for_newcomers() -> Result<(), String> {
    let usage = crate::harness::run_kiln(&["--help"])?;
    assert_eq!(usage.status.code(), Some(crate::harness::EXIT_SUCCESS));
    let stdout = crate::harness::utf8_text(&usage.stdout)?;
    for section in [
        "Factory & Web Console:",
        "Fleet & CI:",
        "Verification & Core:",
    ] {
        assert!(
            stdout.contains(section),
            "missing section {section}: {stdout}"
        );
    }
    assert!(stdout.contains("related binaries:"), "{stdout}");
    for binary in ["kiln-web-service", "kiln-fleet", "kiln-implementer"] {
        assert!(stdout.contains(binary), "missing {binary}: {stdout}");
    }
    Ok(())
}
