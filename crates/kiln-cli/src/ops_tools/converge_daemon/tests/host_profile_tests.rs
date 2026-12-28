use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use kiln_adapter_iroh::ed25519_public_key_hex_from_seed;

use super::super::host_port::{
    PINNED_SYSTEM_BIN_DIRS, PINNED_SYSTEM_PATH_ENV, pinned_tool_environment,
    resolve_executable_path,
};
use super::super::profile::create_symlink_atomic;
use super::super::*;
use super::support::{CURRENT_GEN_PATH, TARGET_GEN_PATH, hash_of};
use crate::ops_tools::common::test_helpers::ScopedTempDir;

#[derive(Clone, Copy)]
enum MantleStubBehavior {
    MaterializeAndVerify,
    SkipMaterialize,
    WrongBlake3,
    NonZeroExit,
}

fn compile_mantle_fetch_stub(
    dir: &Path,
    name: &str,
    store_root: &Path,
    expected_peer: &str,
    behavior: MantleStubBehavior,
) -> Result<PathBuf, ConvergeDaemonError> {
    let store_root_esc = store_root
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    let expected_peer_esc = expected_peer.replace('\\', "\\\\").replace('"', "\\\"");
    let materialize_flag = matches!(
        behavior,
        MantleStubBehavior::MaterializeAndVerify | MantleStubBehavior::WrongBlake3
    );
    let corrupt_b3 = matches!(behavior, MantleStubBehavior::WrongBlake3);
    let exit_code = match behavior {
        MantleStubBehavior::NonZeroExit => 17,
        _ => 0,
    };

    let rs_path = dir.join(format!("{name}.rs"));
    let bin_path = dir.join(name);
    let source = format!(
        r#"
use std::env;
use std::fs;
use std::path::Path;
use std::process;

fn main() {{
let args: Vec<String> = env::args().collect();
if args.get(1).map(String::as_str) != Some("fetch") {{
    eprintln!("expected fetch subcommand");
    process::exit(2);
}}
let mut store_path = String::new();
let mut expected_b3 = String::new();
let mut peer = String::new();
let mut saw_fleet = false;
let mut saw_json = false;
let mut i = 2usize;
while i < args.len() {{
    match args[i].as_str() {{
        "--fleet-config" => {{
            i += 1;
            if args.get(i).is_some() {{ saw_fleet = true; }}
        }}
        "--store-path" => {{
            i += 1;
            if let Some(v) = args.get(i) {{ store_path = v.clone(); }}
        }}
        "--expected-blake3" => {{
            i += 1;
            if let Some(v) = args.get(i) {{ expected_b3 = v.clone(); }}
        }}
        "--peer" => {{
            i += 1;
            if let Some(v) = args.get(i) {{ peer = v.clone(); }}
        }}
        "--json" => saw_json = true,
        other => {{
            eprintln!("unexpected flag: {{other}}");
            process::exit(3);
        }}
    }}
    i += 1;
}}
if !saw_fleet || !saw_json || store_path.is_empty() || expected_b3.is_empty() {{
    eprintln!("missing required flags");
    process::exit(4);
}}
if !"{expected_peer_esc}".is_empty() && peer != "{expected_peer_esc}" {{
    eprintln!("peer mismatch: got '{{peer}}'");
    process::exit(5);
}}
if {materialize_flag} {{
    if let Some(leaf) = store_path
        .strip_prefix("/mantle/store/")
        .or_else(|| store_path.strip_prefix("/nix/store/"))
    {{
        let dest = Path::new("{store_root_esc}").join(leaf);
        if fs::create_dir_all(&dest).is_err() {{
            process::exit(6);
        }}
    }}
}}
let reported_b3 = if {corrupt_b3} {{
    "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff"
}} else {{
    expected_b3.as_str()
}};
println!(
    "{{{{ \"store_path\": \"{{}}\", \"generation_blake3\": \"{{}}\", \"verified\": true }}}}",
    store_path, reported_b3
);
process::exit({exit_code});
}}
"#
    );
    fs::write(&rs_path, source).map_err(|err| ConvergeDaemonError::Io {
        path: rs_path.display().to_string(),
        detail: err.to_string(),
    })?;
    let out = std::process::Command::new("rustc")
        .arg(&rs_path)
        .arg("-o")
        .arg(&bin_path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .output()
        .map_err(|err| ConvergeDaemonError::Io {
            path: bin_path.display().to_string(),
            detail: format!("rustc failed: {err}"),
        })?;
    if !out.status.success() {
        return Err(ConvergeDaemonError::InvalidConfig {
            reason: format!(
                "failed to compile mantle stub: {}",
                String::from_utf8_lossy(&out.stderr)
            ),
        });
    }
    Ok(bin_path)
}

#[test]
fn native_atomic_profile_swap_advances_flips_rolls_back_and_rejects_corrupt_inputs_without_nix_env()
-> Result<(), ConvergeDaemonError> {
    let dir = ScopedTempDir::new("kiln-converged-profile", "atomic").map_err(|detail| {
        ConvergeDaemonError::Io {
            path: "tempdir".to_owned(),
            detail,
        }
    })?;
    let profile_dir = dir.path.join("profiles");
    let store_root = dir.path.join("nix-store");
    fs::create_dir_all(&profile_dir).map_err(|err| ConvergeDaemonError::Io {
        path: profile_dir.display().to_string(),
        detail: err.to_string(),
    })?;
    let gen702_disk = resolve_store_path_on_disk(&store_root, CURRENT_GEN_PATH)?;
    let gen703_disk = resolve_store_path_on_disk(&store_root, TARGET_GEN_PATH)?;
    fs::create_dir_all(&gen702_disk).map_err(|err| ConvergeDaemonError::Io {
        path: gen702_disk.display().to_string(),
        detail: err.to_string(),
    })?;
    fs::create_dir_all(&gen703_disk).map_err(|err| ConvergeDaemonError::Io {
        path: gen703_disk.display().to_string(),
        detail: err.to_string(),
    })?;

    // Seed existing system-702-link -> CURRENT_GEN_PATH and system -> system-702-link.
    let link_702 = profile_dir.join("system-702-link");
    let link_system = profile_dir.join("system");
    create_symlink_atomic(
        &profile_dir,
        CURRENT_GEN_PATH,
        &link_702,
        "test_seed",
        5_000,
    )?;
    create_symlink_atomic(
        &profile_dir,
        "system-702-link",
        &link_system,
        "test_seed",
        5_000,
    )?;

    // 1. Advance system-702-link -> system-703-link and atomically flip `system` (ZERO nix-env!).
    let swap = switch_profile_generation_atomic_in_store(
        &profile_dir,
        "system",
        TARGET_GEN_PATH,
        &store_root,
    )?;
    assert_eq!(swap.prev_gen_num, Some(702));
    assert_eq!(swap.new_gen_num, 703);
    assert_eq!(swap.new_gen_link_path, profile_dir.join("system-703-link"));
    assert_eq!(swap.profile_link_path, link_system);
    assert_eq!(
        fs::read_link(&swap.new_gen_link_path)
            .map_err(|err| ConvergeDaemonError::Io {
                path: swap.new_gen_link_path.display().to_string(),
                detail: err.to_string(),
            })?
            .to_string_lossy(),
        TARGET_GEN_PATH
    );
    assert_eq!(
        fs::read_link(&link_system)
            .map_err(|err| ConvergeDaemonError::Io {
                path: link_system.display().to_string(),
                detail: err.to_string(),
            })?
            .to_string_lossy(),
        "system-703-link"
    );

    // 2. Roll back atomically to 702 without nix-env!
    let rolled = rollback_profile_generation_atomic(&profile_dir, "system", 702)?;
    assert_eq!(rolled.prev_gen_num, Some(703));
    assert_eq!(rolled.new_gen_num, 702);
    assert_eq!(rolled.target_gen_store_path, CURRENT_GEN_PATH);
    assert_eq!(
        fs::read_link(&link_system)
            .map_err(|err| ConvergeDaemonError::Io {
                path: link_system.display().to_string(),
                detail: err.to_string(),
            })?
            .to_string_lossy(),
        "system-702-link"
    );

    // 3. Reject corrupt / traversal / flag-like profile names fail-closed.
    for bad_name in [
        "",
        "../escape",
        "foo/bar",
        "-system",
        ".hidden",
        "a..b",
        "a b",
    ] {
        assert!(
            switch_profile_generation_atomic_in_store(
                &profile_dir,
                bad_name,
                TARGET_GEN_PATH,
                &store_root,
            )
            .is_err(),
            "expected invalid profile name '{bad_name}' to be rejected"
        );
    }

    // 4. Reject nonexistent target store path (including direct switch_profile_generation_atomic).
    let missing_gen = "/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-nixos-system-missing-25.05";
    assert!(
        switch_profile_generation_atomic_in_store(
            &profile_dir,
            "system",
            missing_gen,
            &store_root,
        )
        .is_err()
    );
    assert!(switch_profile_generation_atomic(&profile_dir, "system", missing_gen).is_err());

    // 5. Reject symlinked profile_dir and non-symlink generation collision fail-closed.
    let symlink_dir = dir.path.join("profiles-symlink");
    create_symlink_atomic(
        &dir.path,
        &profile_dir.to_string_lossy(),
        &symlink_dir,
        "test_symlink_dir",
        5_000,
    )?;
    assert!(
        switch_profile_generation_atomic_in_store(
            &symlink_dir,
            "system",
            TARGET_GEN_PATH,
            &store_root,
        )
        .is_err()
    );

    let poison_entry = profile_dir.join("system-704-link");
    fs::write(&poison_entry, b"not-a-symlink").map_err(|err| ConvergeDaemonError::Io {
        path: poison_entry.display().to_string(),
        detail: err.to_string(),
    })?;
    assert!(
        switch_profile_generation_atomic_in_store(
            &profile_dir,
            "system",
            TARGET_GEN_PATH,
            &store_root,
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn closure_fetch_mantle_iroh_mesh_validates_invokes_argv_only_and_fails_closed()
-> Result<(), ConvergeDaemonError> {
    let dir = ScopedTempDir::new("kiln-converged-mantle", "fetch").map_err(|detail| {
        ConvergeDaemonError::Io {
            path: "tempdir".to_owned(),
            detail,
        }
    })?;
    let store_root = dir.path.join("nix-store");
    fs::create_dir_all(&store_root).map_err(|err| ConvergeDaemonError::Io {
        path: store_root.display().to_string(),
        detail: err.to_string(),
    })?;
    let fleet_cfg_path = dir.path.join("iroh-fleet.json");
    fs::write(&fleet_cfg_path, r#"{"schema":"onix.iroh-fleet.v1"}"#).map_err(|err| {
        ConvergeDaemonError::Io {
            path: fleet_cfg_path.display().to_string(),
            detail: err.to_string(),
        }
    })?;

    let peer_ep = ed25519_public_key_hex_from_seed(&[7u8; 32]);
    let gen_b3 = hash_of("mantle-target-gen");

    let make_port = |backend: ClosureFetchBackend| SystemConvergeHostPort {
        host: "aspen1".to_owned(),
        endpoint_id: ed25519_public_key_hex_from_seed(&[1u8; 32]),
        current_system_link: dir.path.join("current-system"),
        store_root: store_root.clone(),
        closure_fetch_backend: Some(backend),
        profile_switch_backend: ProfileSwitchBackend::NativeAtomicSymlink {
            profile_dir: dir.path.join("profiles"),
            profile_name: "system".to_owned(),
        },
        gc_lock_path: dir.path.join("gc.lock"),
        pending_switch_path: dir.path.join("pending.json"),
        root_fs_path: dir.path.clone(),
        receipt_dir: None,
        raft_status_file: None,
        max_receipt_bytes: MAX_VERIFY_RECEIPT_BYTES_U64,
        command_timeout_ms: 10_000,
        rollback_timer_secs: DEFAULT_ROLLBACK_TIMER_SECS,
    };

    // 1. Invalid peer endpoint or invalid store path fails closed BEFORE spawning anything.
    let bad_peer_port = make_port(ClosureFetchBackend::MantleIrohMesh {
        mantle_bin: dir.path.join("nonexistent"),
        fleet_config: fleet_cfg_path.clone(),
        peer_endpoint: Some("not-hex-peer".to_owned()),
    });
    assert!(
        bad_peer_port
            .fetch_store_closure(TARGET_GEN_PATH, &gen_b3)
            .is_err()
    );
    assert!(
        bad_peer_port
            .fetch_store_closure("/tmp/not-a-nix-store-path", &gen_b3)
            .is_err()
    );

    // 2. Stub exits 0 without materializing target store path -> fails closed!
    let missing_stub = compile_mantle_fetch_stub(
        &dir.path,
        "mantle-skip",
        &store_root,
        &peer_ep,
        MantleStubBehavior::SkipMaterialize,
    )?;
    let missing_port = make_port(ClosureFetchBackend::MantleIrohMesh {
        mantle_bin: missing_stub,
        fleet_config: fleet_cfg_path.clone(),
        peer_endpoint: Some(peer_ep.clone()),
    });
    assert!(matches!(
        missing_port.fetch_store_closure(TARGET_GEN_PATH, &gen_b3),
        Err(ConvergeDaemonError::HostPort { .. })
    ));

    // 3. Stub exits non-zero -> fails closed!
    let fail_stub = compile_mantle_fetch_stub(
        &dir.path,
        "mantle-fail",
        &store_root,
        &peer_ep,
        MantleStubBehavior::NonZeroExit,
    )?;
    let fail_port = make_port(ClosureFetchBackend::MantleIrohMesh {
        mantle_bin: fail_stub,
        fleet_config: fleet_cfg_path.clone(),
        peer_endpoint: Some(peer_ep.clone()),
    });
    assert!(matches!(
        fail_port.fetch_store_closure(TARGET_GEN_PATH, &gen_b3),
        Err(ConvergeDaemonError::HostPort { .. })
    ));

    // 4. Stub emits wrong generation_blake3 -> fails closed!
    let wrong_b3_gen = "/nix/store/11111111111111111111111111111111-nixos-system-wrongb3-25.05";
    let wrong_b3_stub = compile_mantle_fetch_stub(
        &dir.path,
        "mantle-wrong-b3",
        &store_root,
        &peer_ep,
        MantleStubBehavior::WrongBlake3,
    )?;
    let wrong_b3_port = make_port(ClosureFetchBackend::MantleIrohMesh {
        mantle_bin: wrong_b3_stub,
        fleet_config: fleet_cfg_path.clone(),
        peer_endpoint: Some(peer_ep.clone()),
    });
    assert!(matches!(
        wrong_b3_port.fetch_store_closure(wrong_b3_gen, &gen_b3),
        Err(ConvergeDaemonError::HostPort { .. })
    ));

    // 5. Happy path: stub validates argv-only flags, materializes store path, emits verified blake3!
    let good_stub = compile_mantle_fetch_stub(
        &dir.path,
        "mantle-good",
        &store_root,
        &peer_ep,
        MantleStubBehavior::MaterializeAndVerify,
    )?;
    let good_port = make_port(ClosureFetchBackend::MantleIrohMesh {
        mantle_bin: good_stub,
        fleet_config: fleet_cfg_path,
        peer_endpoint: Some(peer_ep),
    });
    good_port.fetch_store_closure(TARGET_GEN_PATH, &gen_b3)?;
    let expected_disk = resolve_store_path_on_disk(&store_root, TARGET_GEN_PATH)?;
    assert!(expected_disk.is_dir());

    // 6. CLI subcommand wiring + conflicting backend flags fail closed!
    let serve_help = run_daemon_from_args(&["verify-serve".to_owned(), "--help".to_owned()])
        .map_err(|err| ConvergeDaemonError::InvalidConfig {
            reason: err.to_string(),
        })?;
    assert!(serve_help.contains("--onix-bin"));
    let dispatch_help = run_daemon_from_args(&["verify-dispatch".to_owned(), "--help".to_owned()])
        .map_err(|err| ConvergeDaemonError::InvalidConfig {
            reason: err.to_string(),
        })?;
    assert!(dispatch_help.contains("--generation-blake3"));
    assert!(
        run_daemon_from_args(&[
            "--iroh-secret-key".to_owned(),
            dir.path.join("k").display().to_string(),
            "--quorum-policy".to_owned(),
            "peer-health-majority".to_owned(),
            "--closure-backend".to_owned(),
            "mantle".to_owned(),
            "--nix-copy-from".to_owned(),
            "https://cache.nixos.org".to_owned(),
        ])
        .is_err()
    );
    Ok(())
}

#[test]
fn resolve_executable_path_pins_system_dirs_and_rejects_relative_or_unpinned_names() {
    assert!(resolve_executable_path("").is_none());
    assert!(resolve_executable_path("./ln").is_none());
    assert!(resolve_executable_path("../bin/ln").is_none());
    assert!(resolve_executable_path("ln\0evil").is_none());
    assert!(resolve_executable_path("nonexistent-ambient-path-hijack-tool-9999").is_none());
    if let Some(resolved) = resolve_executable_path("ln") {
        let parent = resolved
            .parent()
            .and_then(|p| p.to_str())
            .unwrap_or_default();
        assert!(
            PINNED_SYSTEM_BIN_DIRS.contains(&parent),
            "resolved tool must live under PINNED_SYSTEM_BIN_DIRS, got {}",
            resolved.display()
        );
    }
    let env = pinned_tool_environment();
    assert!(env.iter().any(|(k, v)| {
        k == &OsString::from("PATH") && v == &OsString::from(PINNED_SYSTEM_PATH_ENV)
    }));
}

#[test]
fn resolve_store_path_on_disk_supports_mantle_and_nix_stores() -> Result<(), ConvergeDaemonError> {
    let mantle_gen = "/mantle/store/faf1ib9q6bns3lq0lihws2pjm9l6sqcj-onixos-system-aspen2";
    let resolved_default =
        resolve_store_path_on_disk(Path::new(DEFAULT_NIX_STORE_DIR), mantle_gen)?;
    assert_eq!(resolved_default, PathBuf::from(mantle_gen));

    let custom_root = Path::new("/tmp/custom-store-root");
    let resolved_custom = resolve_store_path_on_disk(custom_root, mantle_gen)?;
    assert_eq!(
        resolved_custom,
        custom_root.join("faf1ib9q6bns3lq0lihws2pjm9l6sqcj-onixos-system-aspen2")
    );

    let nix_gen = "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-onixos-system-aspen1";
    let resolved_nix = resolve_store_path_on_disk(Path::new(DEFAULT_NIX_STORE_DIR), nix_gen)?;
    assert_eq!(resolved_nix, PathBuf::from(nix_gen));
    Ok(())
}
