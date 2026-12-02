#[test]
fn monotonic_record_and_lossless_resume_from_bookmark() {
    let mut ring = super::WatchRing::new(16usize);
    assert_eq!(ring.head_rv(), 0);
    assert_eq!(ring.watch_since(0), Ok(alloc::vec::Vec::new()));

    let e1 = ring
        .record(
            super::WatchEventKind::Added,
            super::WatchResourceKind::Claim,
            alloc::string::String::from("claim-1"),
            1_000,
            Some(alloc::string::String::from("{\"id\":\"claim-1\"}")),
        )
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(e1.rv, 1);
    assert_eq!(ring.head_rv(), 1);

    let bookmark = ring.bookmark(1_500);
    assert_eq!(bookmark.rv, 1);
    assert_eq!(bookmark.kind, super::WatchEventKind::Bookmark);
    assert_eq!(ring.head_rv(), 1);

    let e2 = ring
        .record(
            super::WatchEventKind::Modified,
            super::WatchResourceKind::MachineDrift,
            alloc::string::String::from("aspen3"),
            2_000,
            None,
        )
        .unwrap_or_else(|_| unreachable!());
    let e3 = ring
        .record(
            super::WatchEventKind::Deleted,
            super::WatchResourceKind::Claim,
            alloc::string::String::from("claim-1"),
            3_000,
            None,
        )
        .unwrap_or_else(|_| unreachable!());

    let resumed = ring
        .watch_since(bookmark.rv)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(resumed, alloc::vec![e2, e3]);
    assert_eq!(ring.watch_since(3), Ok(alloc::vec::Vec::new()));
}

#[test]
fn evicted_cursor_returns_too_old_with_exact_bounds() {
    let mut ring = super::WatchRing::new(3usize);
    for idx in 1..=6u64 {
        let _ = ring
            .record(
                super::WatchEventKind::Modified,
                super::WatchResourceKind::Machine,
                alloc::format!("host-{idx}"),
                idx * 100,
                None,
            )
            .unwrap_or_else(|_| unreachable!());
    }
    assert_eq!(ring.head_rv(), 6);
    assert_eq!(ring.oldest_rv(), Some(4));

    let exact_edge = ring.watch_since(3).unwrap_or_else(|_| unreachable!());
    assert_eq!(exact_edge.len(), 3);
    assert_eq!(exact_edge.first().map(|e| e.rv), Some(4));

    assert_eq!(
        ring.watch_since(2),
        Err(super::WatchError::TooOld {
            cursor_rv: 2,
            oldest_rv: 4,
            current_head_rv: 6,
        })
    );
}

#[test]
fn rejects_ahead_cursor_and_malformed_events() {
    let mut ring = super::WatchRing::new(8usize);
    assert_eq!(
        ring.watch_since(5),
        Err(super::WatchError::CursorAhead {
            cursor_rv: 5,
            current_head_rv: 0,
        })
    );
    assert!(matches!(
        ring.record(
            super::WatchEventKind::Bookmark,
            super::WatchResourceKind::Bookmark,
            alloc::string::String::from("bm"),
            10,
            None,
        ),
        Err(super::WatchError::InvalidEvent { .. })
    ));
    assert!(matches!(
        ring.record(
            super::WatchEventKind::Added,
            super::WatchResourceKind::Claim,
            alloc::string::String::from("bad\nkey"),
            10,
            None,
        ),
        Err(super::WatchError::InvalidEvent { .. })
    ));
    let oversized = "x".repeat(super::MAX_WATCH_PAYLOAD_BYTES + 1);
    assert!(matches!(
        ring.record(
            super::WatchEventKind::Added,
            super::WatchResourceKind::Claim,
            alloc::string::String::from("ok-key"),
            10,
            Some(oversized),
        ),
        Err(super::WatchError::InvalidEvent { .. })
    ));
    assert_eq!(ring.head_rv(), 0);
}
