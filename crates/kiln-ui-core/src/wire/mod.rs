//! Pure `no_std + alloc` encoders and validators for open terminal session
//! protocols supported by Rex and other modern terminals:
//!
//! - **OSC 7501 — Program Status Protocol**
//!   (`https://www.superlogical.com/rex/docs/build/program-status`)
//! - **OSC 7577 — Program Resume Protocol**
//!   (`https://www.superlogical.com/rex/docs/build/program-resume`)
//!
//! Zero I/O, zero `unsafe`, zero external dependencies. Thin terminal shells
//! (`kiln cockpit`, `kiln-fleet`, etc.) construct wire sequences here and write
//! them directly to `/dev/tty` or stdout.

mod mac;
mod reader;
mod session;
#[cfg(test)]
mod tests;
mod text;

use alloc::string::ToString;

pub use self::mac::sha256_hex;
pub use self::reader::{ProgramStatusStore, extract_osc7501_sequences, parse_osc7501_body};
pub use self::session::{
    OSC_7577_MAX_ARGV, OSC_7577_MAX_BYTES, OSC_7577_MAX_RECORDS, ParsedProgramResume,
    ProgramResumeAction, ProgramResumeReport, ProgramResumeStore, extract_osc7577_sequences,
    parse_osc7577_body,
};
pub use self::text::{
    base64_decode, base64_encode, is_valid_osc7501_id, is_valid_osc7501_segment,
    is_valid_osc7577_token, parse_osc7_pwd, sanitize_osc7501_segment, sanitize_single_line,
};

/// Hard maximum byte length of a single OSC 7501 sequence (`OSC` through `ST`).
pub const OSC_7501_MAX_BYTES: usize = 4_096;
/// Hard maximum key length in OSC 7501.
pub const OSC_7501_MAX_KEY_BYTES: usize = 16;
/// Hard maximum encoded base64 length of OSC 7501 `msg`.
pub const OSC_7501_MAX_MSG_ENCODED: usize = 2_732;
/// Hard maximum decoded UTF-8 byte length of OSC 7501 `msg`.
pub const OSC_7501_MAX_MSG_DECODED: usize = 2_048;
/// Hard maximum encoded base64 length of OSC 7501 `title`.
pub const OSC_7501_MAX_TITLE_ENCODED: usize = 256;
/// Hard maximum decoded UTF-8 byte length of OSC 7501 `title`.
pub const OSC_7501_MAX_TITLE_DECODED: usize = 192;
/// Hard maximum byte length of OSC 7501 `id`.
pub const OSC_7501_MAX_ID_BYTES: usize = 128;
/// Hard maximum segment length in OSC 7501 `id` and `app`.
pub const OSC_7501_MAX_SEGMENT_BYTES: usize = 32;
/// Hard maximum depth of OSC 7501 `id` segments.
pub const OSC_7501_MAX_ID_DEPTH: usize = 8;
/// Hard maximum number of stored OSC 7501 records per terminal.
pub const OSC_7501_MAX_RECORDS: usize = 256;

/// Environment variable set by terminals supporting OSC 7577 Program Resume.
pub const OSC_7577_TOKEN_ENV: &str = "OSC7577_TOKEN";
/// Minimum spec-recommended length of an `OSC7577_TOKEN`.
pub const OSC_7577_MIN_TOKEN_LEN: usize = 22;
/// Maximum spec-recommended length of an `OSC7577_TOKEN`.
pub const OSC_7577_MAX_TOKEN_LEN: usize = 64;

/// Program execution state reported via OSC 7501.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProgramState {
    Idle,
    Working,
    Done,
    Blocked,
    Error,
    Clear,
}

impl ProgramState {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working => "working",
            Self::Done => "done",
            Self::Blocked => "blocked",
            Self::Error => "error",
            Self::Clear => "clear",
        }
    }
}

/// Optional reason category carried with `ProgramState::Blocked` in OSC 7501.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BlockedKind {
    Permission,
    Question,
    Auth,
}

impl BlockedKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Permission => "permission",
            Self::Question => "question",
            Self::Auth => "auth",
        }
    }
}

/// Structured OSC 7501 Program Status report.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProgramStatusReport {
    pub state: ProgramState,
    pub id: Option<alloc::string::String>,
    pub kind: Option<BlockedKind>,
    pub progress: Option<u8>,
    pub app: Option<alloc::string::String>,
    pub title: Option<alloc::string::String>,
    pub msg: Option<alloc::string::String>,
}

impl ProgramStatusReport {
    /// Build a root-record report with `app` and single-line message.
    #[must_use]
    pub fn root(state: ProgramState, app: &str, msg: Option<&str>) -> Self {
        const MAX_MSG_DECODED_U32: u32 = 2_048;
        Self {
            state,
            id: None,
            kind: None,
            progress: None,
            app: Some(app.to_string()),
            title: None,
            msg: msg.map(|m| sanitize_single_line(m, MAX_MSG_DECODED_U32)),
        }
    }

    /// Build a `state=clear` report for the root record (`id = None`) or a
    /// named child subtree (`id = Some(...)`).
    #[must_use]
    pub fn clear(id: Option<&str>) -> Self {
        Self {
            state: ProgramState::Clear,
            id: id.map(ToString::to_string),
            kind: None,
            progress: None,
            app: None,
            title: None,
            msg: None,
        }
    }

    /// Encode this report into a complete OSC 7501 escape sequence
    /// (`ESC ] 7501 ; <pairs> ESC \`).
    ///
    /// # Errors
    /// Returns a static diagnostic if `id`, `app`, `progress`, `title`, `msg`,
    /// or total sequence length violates the OSC 7501 specification.
    pub fn encode(&self) -> Result<alloc::string::String, &'static str> {
        let mut pairs: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();
        pairs.push(alloc::format!("state={}", self.state.as_str()));

        if let Some(id) = &self.id {
            if !is_valid_osc7501_id(id) {
                return Err("invalid_osc7501_id");
            }
            pairs.push(alloc::format!("id={id}"));
        }

        if let Some(kind) = self.kind
            && self.state == ProgramState::Blocked
        {
            pairs.push(alloc::format!("kind={}", kind.as_str()));
        }

        if let Some(progress) = self.progress
            && matches!(self.state, ProgramState::Working | ProgramState::Blocked)
        {
            if progress > 100 {
                return Err("invalid_osc7501_progress");
            }
            pairs.push(alloc::format!("progress={progress}"));
        }

        if let Some(app) = &self.app {
            if !is_valid_osc7501_segment(app) {
                return Err("invalid_osc7501_app");
            }
            pairs.push(alloc::format!("app={app}"));
        }

        if let Some(title_pair) = self.encode_title_pair()? {
            pairs.push(title_pair);
        }
        if let Some(msg_pair) = self.encode_msg_pair()? {
            pairs.push(msg_pair);
        }

        let seq = alloc::format!("\x1b]7501;{}\x1b\\", pairs.join(":"));
        if seq.len() > OSC_7501_MAX_BYTES {
            return Err("osc7501_sequence_too_large");
        }
        Ok(seq)
    }

    fn encode_title_pair(&self) -> Result<Option<alloc::string::String>, &'static str> {
        let Some(title) = &self.title else {
            return Ok(None);
        };
        if title.len() > OSC_7501_MAX_TITLE_DECODED || text::contains_control_char(title) {
            return Err("invalid_osc7501_title");
        }
        Ok(Some(alloc::format!(
            "title={}",
            base64_encode(title.as_bytes())
        )))
    }

    fn encode_msg_pair(&self) -> Result<Option<alloc::string::String>, &'static str> {
        let Some(msg) = &self.msg else {
            return Ok(None);
        };
        if msg.len() > OSC_7501_MAX_MSG_DECODED || text::contains_control_char(msg) {
            return Err("invalid_osc7501_msg");
        }
        Ok(Some(alloc::format!(
            "msg={}",
            base64_encode(msg.as_bytes())
        )))
    }
}
