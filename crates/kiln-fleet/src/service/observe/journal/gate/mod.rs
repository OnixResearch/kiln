//! Structured log admission, JSONL formatting, and stderr emission.

mod check;
pub(super) mod emit;

pub use self::check::{AdmittedLog, LogAdmissionError};
pub use self::emit::{admit_log_fields, event, format_log_line, info, now_ms, warn};
