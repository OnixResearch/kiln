//! Indexed, redacted, multi-channel CI step logs for observation clients.
//!
//! The pure core lives in `kiln_ci_core::ci_scheduler::step_logs` so that the
//! fleet step-log store shell and observation projections share exactly one
//! implementation of `LogOffset`, `LogSequence`, `LogChannel`,
//! `RedactedChunk`, `LogRangeQuery`, `LogTailCursor`, the bounded chunk
//! constants, and the pre-persist secret redaction engine.

// r[impl kiln.ci.logs.indexed]

pub use kiln_ci_core::ci_scheduler::step_logs::*;

#[cfg(test)]
mod tests {
    use super::*;
    use kiln_types::{Alias, AttemptId};

    // r[verify kiln.ci.logs.indexed]
    #[test]
    fn facade_exposes_shared_redacting_book() -> Result<(), StepLogError> {
        let key = StepLogKey {
            attempt_id: AttemptId::new("attempt-facade").unwrap_or_else(|_| unreachable!()),
            step_id: Alias::new("step").unwrap_or_else(|_| unreachable!()),
        };
        let mut book = StepLogBook::new(StepLogBounds::default())?;
        book.open_step(key.clone(), SecretRedactor::new(["facade-secret"])?)?;
        book.append(&key, LogChannel::Stdout, b"value=facade-secret\n")?;
        let view = book.read_range(&LogRangeQuery {
            stream: LogStreamKey {
                step: key,
                channel: LogChannel::Stdout,
            },
            start: LogOffset::ZERO,
            max_bytes: MAX_LOG_READ_BYTES,
        })?;
        assert_eq!(view.bytes, b"value=[REDACTED]\n".to_vec());
        Ok(())
    }
}
