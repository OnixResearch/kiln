use std::os::unix::process::ExitStatusExt as _;

use base64::Engine as _;

const MAX_FAULT_PARKS: usize = 600;
const MAX_READY_POLLS: usize = 2_000;
const READY_POLL_INTERVAL_MS: u64 = 5;
const CORRUPT_INVENTORY_COUNT: usize = 32;

#[test]
fn interrupted_publication_child() {
    let Some(root) = std::env::var_os("KILN_CACHE_FAULT_ROOT") else {
        return;
    };
    let phase = std::env::var("KILN_CACHE_FAULT_PHASE").unwrap_or_else(|e| unreachable!("{e}"));
    let mut store = super::super::CacheStore::open(super::profile(std::path::Path::new(&root)))
        .unwrap_or_else(|e| unreachable!("{e}"));
    let mut entry = super::envelope(b"new complete entry");
    entry.entry.key.node_id = "second".into();
    let entry =
        super::super::CacheEnvelope::new(entry.entry).unwrap_or_else(|e| unreachable!("{e}"));
    store
        .publish_with_hook(&entry, super::now(), |current| {
            if format!("{current:?}") == phase {
                std::fs::write(std::path::Path::new(&root).join("phase-ready"), b"ready")
                    .unwrap_or_else(|e| unreachable!("{e}"));
                for _ in 0..MAX_FAULT_PARKS {
                    std::thread::park_timeout(std::time::Duration::from_millis(50));
                }
            }
        })
        .unwrap_or_else(|e| unreachable!("{e}"));
    unreachable!("requested phase was not reached");
}

fn wait_for_ready_or_kill(
    child: &mut std::process::Child,
    ready_path: &std::path::Path,
    phase: super::super::PublishPhase,
) {
    let mut is_ready = false;
    for _ in 0..MAX_READY_POLLS {
        if ready_path.exists() {
            is_ready = true;
            break;
        }
        if let Some(status) = child.try_wait().unwrap_or_else(|e| unreachable!("{e}")) {
            unreachable!("fault child exited before {phase:?}: {status}");
        }
        std::thread::sleep(std::time::Duration::from_millis(READY_POLL_INTERVAL_MS));
    }
    if !is_ready {
        let kill_result = child.kill();
        let wait_result = child.wait();
        unreachable!(
            "fault child did not reach {phase:?} (kill={kill_result:?}, wait={wait_result:?})"
        );
    }
}

fn assert_reopened_phase(
    policy: super::super::CacheProfile,
    id: &str,
    original_bytes: &[u8],
    phase: super::super::PublishPhase,
) {
    let mut reopened =
        super::super::CacheStore::open(policy).unwrap_or_else(|e| unreachable!("{e}"));
    assert_eq!(
        std::fs::read(reopened.directory.join(id)).unwrap_or_else(|e| unreachable!("{e}")),
        original_bytes
    );
    let mut second = super::key();
    second.node_id = "second".into();
    let restored = reopened
        .restore(&second, super::now())
        .unwrap_or_else(|e| unreachable!("{e}"));
    assert_eq!(
        restored.entry.is_some(),
        phase == super::super::PublishPhase::AfterRename
    );
    if let Some(entry) = restored.entry {
        assert_eq!(
            entry
                .entry
                .files
                .first()
                .unwrap_or_else(|| unreachable!("one fixture file"))
                .body_base64,
            base64::engine::general_purpose::STANDARD.encode(b"new complete entry")
        );
        assert_eq!(
            entry
                .verify(4096, 8)
                .unwrap_or_else(|e| unreachable!("{e}")),
            18
        );
    }
    assert_eq!(
        std::fs::read_dir(reopened.directory.join("staging"))
            .unwrap_or_else(|e| unreachable!("{e}"))
            .count(),
        0
    );
}

fn run_sigkill_phase(phase: super::super::PublishPhase) {
    let root = super::private_root();
    let policy = super::profile(root.path());
    let original = super::envelope(b"existing entry");
    let mut store =
        super::super::CacheStore::open(policy.clone()).unwrap_or_else(|e| unreachable!("{e}"));
    store
        .publish(&original, super::now())
        .unwrap_or_else(|e| unreachable!("{e}"));
    let id = super::key()
        .identity()
        .unwrap_or_else(|e| unreachable!("{e}"));
    let original_bytes =
        std::fs::read(store.directory.join(&id)).unwrap_or_else(|e| unreachable!("{e}"));
    drop(store);
    let mut child =
        std::process::Command::new(std::env::current_exe().unwrap_or_else(|e| unreachable!("{e}")))
            .args([
                "--exact",
                "blobvault::tests::faults::interrupted_publication_child",
                "--nocapture",
            ])
            .env("KILN_CACHE_FAULT_ROOT", root.path())
            .env("KILN_CACHE_FAULT_PHASE", format!("{phase:?}"))
            .spawn()
            .unwrap_or_else(|e| unreachable!("{e}"));
    wait_for_ready_or_kill(&mut child, &root.path().join("phase-ready"), phase);
    child.kill().unwrap_or_else(|e| unreachable!("{e}")); // Unix Child::kill sends SIGKILL.
    assert_eq!(
        child
            .wait()
            .unwrap_or_else(|e| unreachable!("{e}"))
            .signal(),
        Some(9)
    );
    assert_reopened_phase(policy, &id, &original_bytes, phase);
}

#[test]
fn sigkill_each_publish_phase_recovers_without_partial_keys() {
    for phase in [
        super::super::PublishPhase::Receiving,
        super::super::PublishPhase::Verifying,
        super::super::PublishPhase::BeforeRename,
        super::super::PublishPhase::AfterRename,
    ] {
        run_sigkill_phase(phase);
    }
}

#[test]
fn excessive_corrupt_inventory_disables_store_without_mutating_retained_bytes() {
    let root = super::private_root();
    let mut policy = super::profile(root.path());
    policy.maximum_entries = 1;
    let mut store =
        super::super::CacheStore::open(policy).unwrap_or_else(|error| unreachable!("{error}"));
    let cold = store
        .restore(&super::key(), super::now())
        .unwrap_or_else(|error| unreachable!("{error}"));
    assert_eq!(cold.outcome, super::super::RestoreOutcome::Miss);
    let original = super::envelope(b"retained verified entry");
    store
        .publish(&original, super::now())
        .unwrap_or_else(|error| unreachable!("{error}"));
    let path = store.directory.join(
        super::key()
            .identity()
            .unwrap_or_else(|error| unreachable!("{error}")),
    );
    let before = std::fs::read(&path).unwrap_or_else(|error| unreachable!("{error}"));
    let mut corrupt = Vec::with_capacity(CORRUPT_INVENTORY_COUNT);
    for index in 0_u64..32 {
        let entry_path = store
            .directory
            .join(blake3::hash(&index.to_be_bytes()).to_hex().as_str());
        std::fs::write(&entry_path, b"corrupt").unwrap_or_else(|error| unreachable!("{error}"));
        corrupt.push(entry_path);
    }
    let degraded = store
        .restore(&super::key(), super::now())
        .unwrap_or_else(|error| unreachable!("{error}"));
    assert_eq!(
        degraded.outcome,
        super::super::RestoreOutcome::DisabledInventoryBound
    );
    assert!(degraded.entry.is_none());
    assert_eq!(
        std::fs::read(path).unwrap_or_else(|error| unreachable!("{error}")),
        before
    );
    for entry_path in corrupt {
        assert_eq!(
            std::fs::read(entry_path).unwrap_or_else(|error| unreachable!("{error}")),
            b"corrupt"
        );
    }
}
