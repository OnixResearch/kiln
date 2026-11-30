use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::*;

#[test]
fn monotonic_record_and_lossless_resume_from_bookmark() {
    let mut ring = WatchRing::new(16);
    assert_eq!(ring.head_rv(), 0);
    assert_eq!(ring.watch_since(0), Ok(Vec::new()));

    let e1 = ring
        .record(
            WatchEventKind::Added,
            WatchResourceKind::Claim,
            String::from("claim-1"),
            1_000,
            Some(String::from("{\"id\":\"claim-1\"}")),
        )
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(e1.rv, 1);
    assert_eq!(ring.head_rv(), 1);

    let bookmark = ring.bookmark(1_500);
    assert_eq!(bookmark.rv, 1);
    assert_eq!(bookmark.kind, WatchEventKind::Bookmark);
    assert_eq!(ring.head_rv(), 1);

    let e2 = ring
        .record(
            WatchEventKind::Modified,
            WatchResourceKind::MachineDrift,
            String::from("aspen3"),
            2_000,
            None,
        )
        .unwrap_or_else(|_| unreachable!());
    let e3 = ring
        .record(
            WatchEventKind::Deleted,
            WatchResourceKind::Claim,
            String::from("claim-1"),
            3_000,
            None,
        )
        .unwrap_or_else(|_| unreachable!());

    let resumed = ring
        .watch_since(bookmark.rv)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(resumed, alloc::vec![e2, e3]);
    assert_eq!(ring.watch_since(3), Ok(Vec::new()));
}

#[test]
fn evicted_cursor_returns_too_old_with_exact_bounds() {
    let mut ring = WatchRing::new(3);
    for idx in 1..=6u64 {
        let _ = ring
            .record(
                WatchEventKind::Modified,
                WatchResourceKind::Machine,
                format!("host-{idx}"),
                idx * 100,
                None,
            )
            .unwrap_or_else(|_| unreachable!());
    }
    // Retained window is rv 4, 5, 6.
    assert_eq!(ring.head_rv(), 6);
    assert_eq!(ring.oldest_rv(), Some(4));

    // Cursor 3 needs rv 4..=6 -> still exact, no gap!
    let exact_edge = ring.watch_since(3).unwrap_or_else(|_| unreachable!());
    assert_eq!(exact_edge.len(), 3);
    assert_eq!(exact_edge.first().map(|e| e.rv), Some(4));

    // Cursor 2 needs rv 3 which was evicted -> TooOld!
    assert_eq!(
        ring.watch_since(2),
        Err(WatchError::TooOld {
            cursor_rv: 2,
            oldest_rv: 4,
            current_head_rv: 6,
        })
    );
}

#[test]
fn rejects_ahead_cursor_and_malformed_events() {
    let mut ring = WatchRing::new(8);
    assert_eq!(
        ring.watch_since(5),
        Err(WatchError::CursorAhead {
            cursor_rv: 5,
            current_head_rv: 0,
        })
    );
    assert!(matches!(
        ring.record(
            WatchEventKind::Bookmark,
            WatchResourceKind::Bookmark,
            String::from("bm"),
            10,
            None,
        ),
        Err(WatchError::InvalidEvent { .. })
    ));
    assert!(matches!(
        ring.record(
            WatchEventKind::Added,
            WatchResourceKind::Claim,
            String::from("bad\nkey"),
            10,
            None,
        ),
        Err(WatchError::InvalidEvent { .. })
    ));
    let oversized = "x".repeat(MAX_WATCH_PAYLOAD_BYTES + 1);
    assert!(matches!(
        ring.record(
            WatchEventKind::Added,
            WatchResourceKind::Claim,
            String::from("ok-key"),
            10,
            Some(oversized),
        ),
        Err(WatchError::InvalidEvent { .. })
    ));
    // Failed writes leave head_rv unchanged.
    assert_eq!(ring.head_rv(), 0);
}
