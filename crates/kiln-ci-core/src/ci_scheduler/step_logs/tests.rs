use super::*;
use alloc::string::String;
use alloc::vec;

fn key(step: &str) -> StepLogKey {
    StepLogKey {
        attempt_id: AttemptId::new("attempt-1").unwrap_or_else(|_| unreachable!()),
        step_id: Alias::new(step).unwrap_or_else(|_| unreachable!()),
    }
}

fn stream(step: &str, channel: LogChannel) -> LogStreamKey {
    LogStreamKey {
        step: key(step),
        channel,
    }
}

fn book() -> StepLogBook {
    StepLogBook::new(StepLogBounds::default()).unwrap_or_else(|_| unreachable!())
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn read_all(book: &StepLogBook, step: &str, channel: LogChannel) -> Vec<u8> {
    book.read_range(&LogRangeQuery {
        stream: stream(step, channel),
        start: LogOffset::ZERO,
        max_bytes: MAX_LOG_READ_BYTES,
    })
    .map(|view| view.bytes)
    .unwrap_or_default()
}

// r[verify kiln.ci.logs.indexed]
#[test]
fn multi_channel_interleaving_keeps_per_channel_offsets_and_global_sequence()
-> Result<(), StepLogError> {
    let mut book = book();
    book.open_step(key("build"), SecretRedactor::default())?;
    book.append(&key("build"), LogChannel::Header, b"$ nix build .#kiln\n")?;
    book.append(&key("build"), LogChannel::Stdout, b"building...\n")?;
    book.append(&key("build"), LogChannel::Stderr, b"warning: dirty tree\n")?;
    book.append(&key("build"), LogChannel::Stdout, b"done\n")?;

    assert_eq!(
        text(&read_all(&book, "build", LogChannel::Stdout)),
        "building...\ndone\n"
    );
    assert_eq!(
        text(&read_all(&book, "build", LogChannel::Stderr)),
        "warning: dirty tree\n"
    );

    let batch = book.tail(&LogTailCursor::start(key("build")), MAX_LOG_READ_BYTES)?;
    let order: Vec<(LogChannel, u64, u64)> = batch
        .chunks
        .iter()
        .map(|chunk| {
            (
                chunk.channel(),
                chunk.sequence().get(),
                chunk.offset().get(),
            )
        })
        .collect();
    assert_eq!(
        order,
        vec![
            (LogChannel::Header, 0, 0),
            (LogChannel::Stdout, 1, 0),
            (LogChannel::Stderr, 2, 0),
            (LogChannel::Stdout, 3, 12),
        ]
    );
    assert_eq!(batch.next_cursor.next_sequence, LogSequence::new(4));
    assert!(!batch.complete);
    Ok(())
}

// r[verify kiln.ci.logs.indexed]
#[test]
fn secrets_are_redacted_before_persist_including_split_appends() -> Result<(), StepLogError> {
    let mut book = book();
    let secrets = SecretRedactor::new(["hunter2-super-secret"])?;
    book.open_step(key("deploy"), secrets)?;
    book.append(
        &key("deploy"),
        LogChannel::Stdout,
        b"password is hunter2-super-",
    )?;
    // Nothing persisted before a line terminator: partial secret never touches storage.
    assert!(read_all(&book, "deploy", LogChannel::Stdout).is_empty());
    book.append(&key("deploy"), LogChannel::Stdout, b"secret ok\n")?;
    book.append(
        &key("deploy"),
        LogChannel::Stderr,
        b"curl -H 'Authorization: Bearer abc.def' token ghp_ABCDEF123 AKIAXYZ\n",
    )?;
    book.append(
        &key("deploy"),
        LogChannel::Stderr,
        b"-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEA\n-----END OPENSSH PRIVATE KEY-----\nafter\n",
    )?;
    let stdout = text(&read_all(&book, "deploy", LogChannel::Stdout));
    assert_eq!(stdout, "password is [REDACTED] ok\n");
    let stderr = text(&read_all(&book, "deploy", LogChannel::Stderr));
    assert!(!stderr.contains("abc.def"));
    assert!(!stderr.contains("ghp_ABCDEF123"));
    assert!(!stderr.contains("AKIAXYZ"));
    assert!(!stderr.contains("b3BlbnNzaC1rZXktdjEA"));
    assert!(stderr.contains("Bearer [REDACTED]"));
    assert!(stderr.contains("after\n"));

    // Negative: invalid declared secrets are rejected.
    assert!(SecretRedactor::new(["abc"]).is_err());
    assert!(SecretRedactor::new(["multi\nline"]).is_err());
    Ok(())
}

#[test]
fn forced_flush_never_splits_a_declared_secret() -> Result<(), StepLogError> {
    let secret = b"S3CR3T-TOKEN-VALUE";
    let mut book = book();
    book.open_step(key("long"), SecretRedactor::new([secret])?)?;
    // One unterminated line far longer than the pending bound, with the
    // secret straddling the forced flush boundary.
    let mut line = vec![b'x'; MAX_PENDING_LINE_BYTES - 5];
    line.extend_from_slice(secret);
    line.extend_from_slice(&[b'y'; 100]);
    book.append(&key("long"), LogChannel::Stdout, &line)?;
    book.finish_step(&key("long"))?;
    let stored = read_all(&book, "long", LogChannel::Stdout);
    assert!(find_subslice(&stored, secret).is_none());
    assert!(find_subslice(&stored, LOG_REDACTED_MARKER).is_some());
    Ok(())
}

// r[verify kiln.ci.logs.indexed.scenario]
#[test]
fn disconnected_reader_resumes_from_cursor_without_loss_or_duplication() -> Result<(), StepLogError>
{
    let mut book = book();
    book.open_step(key("test"), SecretRedactor::default())?;
    let mut expected = Vec::new();
    let mut received = Vec::new();
    let mut cursor = LogTailCursor::start(key("test"));
    for round in 0..50_u32 {
        let line = alloc::format!("line {round}\n");
        let channel = if round % 3 == 0 {
            LogChannel::Stderr
        } else {
            LogChannel::Stdout
        };
        book.append(&key("test"), channel, line.as_bytes())?;
        expected.push((channel, line.into_bytes()));
        // Reader is "disconnected" for most rounds and only polls occasionally,
        // with a tiny byte budget; builder appends are never blocked.
        if round % 7 == 0 {
            let batch = book.tail(&cursor, 1)?;
            received.extend(
                batch
                    .chunks
                    .iter()
                    .map(|c| (c.channel(), c.bytes().to_vec())),
            );
            cursor = batch.next_cursor;
        }
    }
    book.finish_step(&key("test"))?;
    // Reconnect with the last cursor and drain.
    loop {
        let batch = book.tail(&cursor, 64)?;
        received.extend(
            batch
                .chunks
                .iter()
                .map(|c| (c.channel(), c.bytes().to_vec())),
        );
        cursor = batch.next_cursor;
        if batch.complete {
            break;
        }
    }
    assert_eq!(received, expected);
    // Re-reading at the final cursor yields nothing more (no duplication).
    let after = book.tail(&cursor, 64)?;
    assert!(after.chunks.is_empty());
    assert!(after.complete);
    Ok(())
}

#[test]
fn out_of_range_offsets_sequences_and_bounds_are_rejected() -> Result<(), StepLogError> {
    let mut book = book();
    book.open_step(key("s"), SecretRedactor::default())?;
    book.append(&key("s"), LogChannel::Stdout, b"hello\n")?;
    let past_end = book.read_range(&LogRangeQuery {
        stream: stream("s", LogChannel::Stdout),
        start: LogOffset::new(7),
        max_bytes: 16,
    });
    assert_eq!(
        past_end.err(),
        Some(StepLogError::OffsetOutOfRange {
            requested: LogOffset::new(7),
            end: LogOffset::new(6),
        })
    );
    // At the end is a valid empty read (live tail position).
    let at_end = book.read_range(&LogRangeQuery {
        stream: stream("s", LogChannel::Stdout),
        start: LogOffset::new(6),
        max_bytes: 16,
    })?;
    assert!(at_end.bytes.is_empty());
    // Bounded mid-range read.
    let mid = book.read_range(&LogRangeQuery {
        stream: stream("s", LogChannel::Stdout),
        start: LogOffset::new(1),
        max_bytes: 3,
    })?;
    assert_eq!(text(&mid.bytes), "ell");
    assert_eq!(mid.end, LogOffset::new(4));

    let zero_bound = book.read_range(&LogRangeQuery {
        stream: stream("s", LogChannel::Stdout),
        start: LogOffset::ZERO,
        max_bytes: 0,
    });
    assert!(matches!(
        zero_bound,
        Err(StepLogError::InvalidReadBound { .. })
    ));
    let ahead = book.tail(
        &LogTailCursor {
            step: key("s"),
            next_sequence: LogSequence::new(99),
        },
        16,
    );
    assert!(matches!(ahead, Err(StepLogError::SequenceAhead { .. })));
    assert_eq!(
        book.append(&key("missing"), LogChannel::Stdout, b"x").err(),
        Some(StepLogError::UnknownStep)
    );
    Ok(())
}

#[test]
fn oversized_and_empty_chunks_and_appends_after_finish_are_rejected() -> Result<(), StepLogError> {
    let mut book = book();
    book.open_step(key("s"), SecretRedactor::default())?;
    let oversized = vec![b'a'; MAX_LOG_CHUNK_BYTES + 1];
    assert_eq!(
        book.append(&key("s"), LogChannel::Stdout, &oversized).err(),
        Some(StepLogError::ChunkTooLarge {
            len: MAX_LOG_CHUNK_BYTES + 1,
            max: MAX_LOG_CHUNK_BYTES,
        })
    );
    assert_eq!(
        book.append(&key("s"), LogChannel::Stdout, b"").err(),
        Some(StepLogError::EmptyChunk)
    );
    // Nothing persisted by rejected appends.
    assert_eq!(
        book.channel_end(&key("s"), LogChannel::Stdout)?,
        LogOffset::ZERO
    );
    book.finish_step(&key("s"))?;
    assert_eq!(
        book.append(&key("s"), LogChannel::Stdout, b"late\n").err(),
        Some(StepLogError::StepComplete)
    );
    assert_eq!(
        book.open_step(key("s"), SecretRedactor::default()).err(),
        Some(StepLogError::StepAlreadyOpen)
    );
    Ok(())
}

#[test]
fn bounded_ring_eviction_is_loss_visible_to_range_and_tail_readers() -> Result<(), StepLogError> {
    let mut book = StepLogBook::new(StepLogBounds {
        max_steps: 2,
        segment_bytes: 8,
        max_segments_per_channel: 2,
    })?;
    book.open_step(key("ring"), SecretRedactor::default())?;
    for _ in 0..4 {
        book.append(&key("ring"), LogChannel::Stdout, b"1234567\n")?;
    }
    let evicted = book.read_range(&LogRangeQuery {
        stream: stream("ring", LogChannel::Stdout),
        start: LogOffset::ZERO,
        max_bytes: 64,
    });
    assert_eq!(
        evicted.err(),
        Some(StepLogError::OffsetEvicted {
            requested: LogOffset::ZERO,
            retained_start: LogOffset::new(16),
        })
    );
    let stale = book.tail(&LogTailCursor::start(key("ring")), 64);
    assert_eq!(
        stale.err(),
        Some(StepLogError::SequenceEvicted {
            requested: LogSequence::ZERO,
            resume_at: LogSequence::new(2),
        })
    );
    // Capacity bound on steps.
    book.open_step(key("other"), SecretRedactor::default())?;
    assert!(matches!(
        book.open_step(key("third"), SecretRedactor::default()),
        Err(StepLogError::StepCapacityExceeded { .. })
    ));
    Ok(())
}
