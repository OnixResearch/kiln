//! CLI entrypoint for `kiln-branchfs-fuse`:
//! - `mount`: mount a live capability-fenced FUSE-3 workspace + UDS control plane.

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process;

use kiln_provider_api::workspace_branch::{
    BranchCreateRequest, WorkspaceMountPort, WriteScopePolicySpec,
};
use kiln_workspace_branchfs::{BranchConfig, BranchManager, BranchVfs, ControlServer};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.first().map(String::as_str) == Some("--help") {
        eprintln!(
            "Usage: kiln-branchfs-fuse mount --base <DIR> --storage <DIR> --mountpoint <DIR> \
             --socket <UDS> --branch <ID> --fence <N> [--allow <PREFIX>]... [--quota-bytes <N>]"
        );
        process::exit(0);
    }

    if args.first().map(String::as_str) != Some("mount") {
        eprintln!("unsupported subcommand; expected 'mount'");
        process::exit(2);
    }

    let mut base: Option<PathBuf> = None;
    let mut storage: Option<PathBuf> = None;
    let mut mountpoint: Option<PathBuf> = None;
    let mut socket: Option<PathBuf> = None;
    let mut branch: Option<String> = None;
    let mut fence: u64 = 1;
    let mut allowed: Vec<String> = Vec::new();
    let mut quota_bytes: Option<u64> = None;

    let mut idx = 1usize;
    while idx < args.len() {
        let flag = args.get(idx).map(String::as_str).unwrap_or_default();
        let next = args.get(idx + 1).cloned();
        match (flag, next) {
            ("--base", Some(v)) => base = Some(PathBuf::from(v)),
            ("--storage", Some(v)) => storage = Some(PathBuf::from(v)),
            ("--mountpoint", Some(v)) => mountpoint = Some(PathBuf::from(v)),
            ("--socket", Some(v)) => socket = Some(PathBuf::from(v)),
            ("--branch", Some(v)) => branch = Some(v),
            ("--fence", Some(v)) => {
                fence = v.parse().unwrap_or_else(|_| {
                    eprintln!("invalid --fence integer: {v}");
                    process::exit(2);
                });
            }
            ("--allow", Some(v)) => allowed.push(v),
            ("--quota-bytes", Some(v)) => {
                quota_bytes = Some(v.parse().unwrap_or_else(|_| {
                    eprintln!("invalid --quota-bytes integer: {v}");
                    process::exit(2);
                }));
            }
            _ => {
                eprintln!("unknown or incomplete flag: {flag}");
                process::exit(2);
            }
        }
        idx += 2;
    }

    let (Some(base), Some(storage), Some(mountpoint), Some(socket), Some(branch)) =
        (base, storage, mountpoint, socket, branch)
    else {
        eprintln!("missing required flags (--base, --storage, --mountpoint, --socket, --branch)");
        process::exit(2);
    };

    let policy = if allowed.is_empty() {
        WriteScopePolicySpec::whole_repository()
    } else {
        WriteScopePolicySpec::for_prefixes(allowed)
    };

    let mut manager = BranchManager::new(BranchConfig {
        base_root: base,
        storage_root: storage,
        base_snapshot_blake3: None,
        default_quota_bytes: quota_bytes,
    })
    .unwrap_or_else(|err| {
        eprintln!("failed to initialize BranchManager: {err:?}");
        process::exit(1);
    });

    let summary = manager
        .create_branch(BranchCreateRequest {
            branch_id: Some(branch.clone()),
            claim_fence: fence,
            policy,
            quota_bytes,
        })
        .unwrap_or_else(|err| {
            eprintln!("failed to create branch: {err:?}");
            process::exit(1);
        });

    let vfs = BranchVfs::new(manager);
    let _server = ControlServer::bind(socket.clone(), vfs.shared_manager()).unwrap_or_else(|err| {
        eprintln!("failed to bind UDS control socket: {err}");
        process::exit(1);
    });

    println!(
        "mounted branch '{}' (fence={}) at {} with control socket {}",
        summary.branch_id,
        summary.claim_fence,
        mountpoint.display(),
        socket.display()
    );

    let session =
        kiln_branchfs_fuse::spawn_branch_mount(vfs, branch, &mountpoint).unwrap_or_else(|err| {
            eprintln!("failed to mount FUSE-3 workspace: {err}");
            process::exit(1);
        });
    if let Err(err) = session.join() {
        eprintln!("FUSE session ended with error: {err}");
        process::exit(1);
    }
}
