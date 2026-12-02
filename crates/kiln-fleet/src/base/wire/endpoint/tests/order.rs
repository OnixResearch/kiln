#[test]
fn parses_hosts_config_toml_and_rejects_invalid_toml() -> Result<(), String> {
    let raw = r#"
default_host = "local"

[hosts.local]
url = "http://127.0.0.1:8095"

[hosts.prod]
url = "http://aspen1:8095"
token = "prod-secret"
remotes = ["github.com/onixresearch/*", "github.com/brittonr/nix-redox"]
"#;
    let parsed: super::super::HostsConfig =
        toml::from_str(raw).map_err(|error| format!("valid toml failed: {error}"))?;
    assert_eq!(parsed.default_host.as_deref(), Some("local"));
    assert_eq!(parsed.hosts.len(), 2);
    assert_eq!(
        parsed.hosts.get("prod"),
        Some(&super::super::HostEntry {
            url: "http://aspen1:8095".to_owned(),
            token: Some("prod-secret".to_owned()),
            remotes: vec![
                "github.com/onixresearch/*".to_owned(),
                "github.com/brittonr/nix-redox".to_owned(),
            ],
        })
    );
    assert_eq!(
        parsed.hosts.get("local"),
        Some(&super::super::HostEntry {
            url: "http://127.0.0.1:8095".to_owned(),
            token: None,
            remotes: Vec::new(),
        })
    );
    assert!(toml::from_str::<super::super::HostsConfig>("hosts = [not valid").is_err());
    Ok(())
}

fn sample_hosts_config() -> Result<super::super::HostsConfig, String> {
    toml::from_str(
        r#"
default_host = "default"

[hosts.catchall]
url = "http://catchall:8095"
token = "catchall-tok"
remotes = ["*"]

[hosts.default]
url = "http://default:8095"
token = "default-tok"

[hosts.onix]
url = "http://onix:8095"
token = "onix-tok"
remotes = ["github.com/OnixResearch/*"]
"#,
    )
    .map_err(|error| error.to_string())
}

#[test]
fn server_resolution_follows_cli_env_and_git_precedence() -> Result<(), String> {
    let cfg = sample_hosts_config()?;
    let remotes = vec!["git@github.com:OnixResearch/kiln.git".to_owned()];

    assert_eq!(
        super::super::resolve_server_from_inputs(&super::super::ServerResolutionInputs {
            cli_server: Some("http://cli:8095"),
            env_server: Some("http://env:8095"),
            env_token: Some("env-tok"),
            git_config_url: Some("http://git:8095"),
            origin_remotes: &remotes,
            hosts_config: Some(&cfg),
        }),
        Some(super::super::ResolvedServer {
            url: "http://cli:8095".to_owned(),
            token: Some("env-tok".to_owned()),
            source: "--server".to_owned(),
        })
    );
    assert_eq!(
        super::super::resolve_server_from_inputs(&super::super::ServerResolutionInputs {
            cli_server: Some("   "),
            env_server: Some("http://env:8095"),
            env_token: None,
            git_config_url: Some("http://git:8095"),
            origin_remotes: &remotes,
            hosts_config: Some(&cfg),
        }),
        Some(super::super::ResolvedServer {
            url: "http://env:8095".to_owned(),
            token: None,
            source: "env:KILN_FLEET_SERVER".to_owned(),
        })
    );
    assert_eq!(
        super::super::resolve_server_from_inputs(&super::super::ServerResolutionInputs {
            cli_server: None,
            env_server: None,
            env_token: None,
            git_config_url: Some("http://onix:8095"),
            origin_remotes: &remotes,
            hosts_config: Some(&cfg),
        }),
        Some(super::super::ResolvedServer {
            url: "http://onix:8095".to_owned(),
            token: Some("onix-tok".to_owned()),
            source: "git:kiln.url".to_owned(),
        })
    );
    Ok(())
}

#[test]
fn server_resolution_matches_hosts_and_default_fallback() -> Result<(), String> {
    let cfg = sample_hosts_config()?;
    let remotes = vec!["git@github.com:OnixResearch/kiln.git".to_owned()];

    assert_eq!(
        super::super::resolve_server_from_inputs(&super::super::ServerResolutionInputs {
            cli_server: None,
            env_server: None,
            env_token: None,
            git_config_url: None,
            origin_remotes: &remotes,
            hosts_config: Some(&cfg),
        }),
        Some(super::super::ResolvedServer {
            url: "http://onix:8095".to_owned(),
            token: Some("onix-tok".to_owned()),
            source: "hosts.toml:onix".to_owned(),
        })
    );
    assert_eq!(
        super::super::resolve_server_from_inputs(&super::super::ServerResolutionInputs {
            cli_server: None,
            env_server: None,
            env_token: Some("override-tok"),
            git_config_url: None,
            origin_remotes: &remotes,
            hosts_config: Some(&cfg),
        })
        .as_ref()
        .and_then(|s| s.token.as_deref()),
        Some("override-tok")
    );
    verify_default_host_fallback(&remotes)
}

fn verify_default_host_fallback(remotes: &[String]) -> Result<(), String> {
    let cfg_no_catchall: super::super::HostsConfig = toml::from_str(
        r#"
default_host = "default"

[hosts.default]
url = "http://default:8095"
token = "default-tok"

[hosts.onix]
url = "http://onix:8095"
remotes = ["github.com/OnixResearch/*"]
"#,
    )
    .map_err(|error| error.to_string())?;
    assert_eq!(
        super::super::resolve_server_from_inputs(&super::super::ServerResolutionInputs {
            cli_server: None,
            env_server: None,
            env_token: None,
            git_config_url: None,
            origin_remotes: &["https://gitlab.com/other/repo.git".to_owned()],
            hosts_config: Some(&cfg_no_catchall),
        }),
        Some(super::super::ResolvedServer {
            url: "http://default:8095".to_owned(),
            token: Some("default-tok".to_owned()),
            source: "hosts.toml:default (default)".to_owned(),
        })
    );
    let empty_cfg = super::super::HostsConfig {
        default_host: None,
        hosts: std::collections::BTreeMap::new(),
    };
    assert_eq!(
        super::super::resolve_server_from_inputs(&super::super::ServerResolutionInputs {
            cli_server: None,
            env_server: None,
            env_token: None,
            git_config_url: None,
            origin_remotes: remotes,
            hosts_config: Some(&empty_cfg),
        }),
        None
    );
    Ok(())
}
