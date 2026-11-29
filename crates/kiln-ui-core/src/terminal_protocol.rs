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

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Hard maximum byte length of a single OSC 7501 sequence (`OSC` through `ST`).
pub const OSC_7501_MAX_BYTES: usize = 4_096;
/// Hard maximum decoded UTF-8 byte length of OSC 7501 `msg`.
pub const OSC_7501_MAX_MSG_DECODED: usize = 2_048;
/// Hard maximum decoded UTF-8 byte length of OSC 7501 `title`.
pub const OSC_7501_MAX_TITLE_DECODED: usize = 192;
/// Hard maximum byte length of OSC 7501 `id`.
pub const OSC_7501_MAX_ID_BYTES: usize = 128;
/// Hard maximum segment length in OSC 7501 `id` and `app`.
pub const OSC_7501_MAX_SEGMENT_BYTES: usize = 32;
/// Hard maximum depth of OSC 7501 `id` segments.
pub const OSC_7501_MAX_ID_DEPTH: usize = 8;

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
    pub id: Option<String>,
    pub kind: Option<BlockedKind>,
    pub progress: Option<u8>,
    pub app: Option<String>,
    pub title: Option<String>,
    pub msg: Option<String>,
}

impl ProgramStatusReport {
    /// Build a root-record report with `app` and single-line message.
    #[must_use]
    pub fn root(state: ProgramState, app: &str, msg: Option<&str>) -> Self {
        Self {
            state,
            id: None,
            kind: None,
            progress: None,
            app: Some(app.to_string()),
            title: None,
            msg: msg.map(|m| sanitize_single_line(m, OSC_7501_MAX_MSG_DECODED)),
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
    pub fn encode(&self) -> Result<String, &'static str> {
        let mut pairs: Vec<String> = Vec::new();
        pairs.push(format!("state={}", self.state.as_str()));

        if let Some(id) = &self.id {
            if !is_valid_osc7501_id(id) {
                return Err("invalid_osc7501_id");
            }
            pairs.push(format!("id={id}"));
        }

        if let Some(kind) = self.kind
            && self.state == ProgramState::Blocked
        {
            pairs.push(format!("kind={}", kind.as_str()));
        }

        if let Some(progress) = self.progress
            && matches!(self.state, ProgramState::Working | ProgramState::Blocked)
        {
            if progress > 100 {
                return Err("invalid_osc7501_progress");
            }
            pairs.push(format!("progress={progress}"));
        }

        if let Some(app) = &self.app {
            if !is_valid_osc7501_segment(app) {
                return Err("invalid_osc7501_app");
            }
            pairs.push(format!("app={app}"));
        }

        if let Some(title) = &self.title {
            if title.len() > OSC_7501_MAX_TITLE_DECODED || contains_control_char(title) {
                return Err("invalid_osc7501_title");
            }
            pairs.push(format!("title={}", base64_encode(title.as_bytes())));
        }

        if let Some(msg) = &self.msg {
            if msg.len() > OSC_7501_MAX_MSG_DECODED || contains_control_char(msg) {
                return Err("invalid_osc7501_msg");
            }
            pairs.push(format!("msg={}", base64_encode(msg.as_bytes())));
        }

        let seq = format!("\x1b]7501;{}\x1b\\", pairs.join(":"));
        if seq.len() > OSC_7501_MAX_BYTES {
            return Err("osc7501_sequence_too_large");
        }
        Ok(seq)
    }
}

/// Payload of an OSC 7577 Program Resume report (mutually exclusive `argv` vs `clear`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProgramResumeAction {
    Resume {
        argv: Vec<String>,
        cwd: Option<String>,
    },
    Clear,
}

/// Structured OSC 7577 Program Resume report.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProgramResumeReport {
    pub pid: u32,
    pub time: u64,
    pub action: ProgramResumeAction,
}

impl ProgramResumeReport {
    /// Encode and sign this report using `token` (`SHA-256(body + ":" + token)`),
    /// returning a complete OSC 7577 escape sequence (`ESC ] 7577 ; <body>:mac=<hex> ESC \`).
    ///
    /// # Errors
    /// Returns a static diagnostic if `pid`, `time`, `token`, `argv`, or `cwd`
    /// violates the OSC 7577 specification.
    pub fn encode(&self, token: &str) -> Result<String, &'static str> {
        if self.pid == 0 {
            return Err("invalid_osc7577_pid");
        }
        if self.time == 0 {
            return Err("invalid_osc7577_time");
        }
        if token.is_empty() {
            return Err("empty_osc7577_token");
        }

        let body = match &self.action {
            ProgramResumeAction::Clear => {
                format!("pid={}:time={}:clear=1", self.pid, self.time)
            }
            ProgramResumeAction::Resume { argv, cwd } => {
                let Some(program) = argv.first() else {
                    return Err("empty_osc7577_argv");
                };
                if !is_valid_osc7577_program(program) {
                    return Err("invalid_osc7577_program");
                }
                let mut encoded_args = Vec::with_capacity(argv.len());
                for arg in argv {
                    if contains_control_char(arg) {
                        return Err("control_char_in_osc7577_argv");
                    }
                    encoded_args.push(base64_encode(arg.as_bytes()));
                }
                let mut parts = format!(
                    "pid={}:time={}:argv={}",
                    self.pid,
                    self.time,
                    encoded_args.join(",")
                );
                if let Some(dir) = cwd {
                    if !dir.starts_with('/') || contains_control_char(dir) {
                        return Err("invalid_osc7577_cwd");
                    }
                    parts.push_str(":cwd=");
                    parts.push_str(&base64_encode(dir.as_bytes()));
                }
                parts
            }
        };

        let mut preimage = Vec::with_capacity(body.len() + 1 + token.len());
        preimage.extend_from_slice(body.as_bytes());
        preimage.push(b':');
        preimage.extend_from_slice(token.as_bytes());
        let mac = sha256_hex(&preimage);

        Ok(format!("\x1b]7577;{body}:mac={mac}\x1b\\"))
    }
}

/// Sanitize arbitrary text into a valid single-line UTF-8 string without control
/// characters (`U+0000..=U+001F`, `U+007F`, `U+0080..=U+009F`), bounded to at
/// most `max_bytes` UTF-8 bytes.
#[must_use]
pub fn sanitize_single_line(text: &str, max_bytes: usize) -> String {
    let mut out = String::new();
    let mut last_space = false;
    for ch in text.chars() {
        let mapped = if is_control_char(ch) { ' ' } else { ch };
        if mapped == ' ' {
            if out.is_empty() || last_space {
                continue;
            }
            last_space = true;
        } else {
            last_space = false;
        }
        let next_len = out.len() + mapped.len_utf8();
        if next_len > max_bytes {
            break;
        }
        out.push(mapped);
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Sanitize an arbitrary identifier (e.g. machine label) into a valid OSC 7501
/// segment (`[A-Za-z0-9_.+-]{1,32}`).
#[must_use]
pub fn sanitize_osc7501_segment(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if out.len() >= OSC_7501_MAX_SEGMENT_BYTES {
            break;
        }
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '+' | '-') {
            out.push(ch);
        } else {
            out.push('-');
        }
    }
    if out.is_empty() {
        "unknown".to_string()
    } else {
        out
    }
}

/// Check whether a token satisfies OSC 7577's length & character rules
/// (`22..=64` characters of `[A-Za-z0-9_-]`).
#[must_use]
pub fn is_valid_osc7577_token(token: &str) -> bool {
    (OSC_7577_MIN_TOKEN_LEN..=OSC_7577_MAX_TOKEN_LEN).contains(&token.len())
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Check whether `segment` matches `[A-Za-z0-9_.+-]{1,32}`.
#[must_use]
pub fn is_valid_osc7501_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment.len() <= OSC_7501_MAX_SEGMENT_BYTES
        && segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'+' | b'-'))
}

/// Check whether `id` matches `segment ("/" segment)*` within OSC 7501 limits.
#[must_use]
pub fn is_valid_osc7501_id(id: &str) -> bool {
    if id.is_empty() || id.len() > OSC_7501_MAX_ID_BYTES {
        return false;
    }
    let mut count = 0usize;
    for seg in id.split('/') {
        count += 1;
        if count > OSC_7501_MAX_ID_DEPTH || !is_valid_osc7501_segment(seg) {
            return false;
        }
    }
    true
}

fn is_valid_osc7577_program(program: &str) -> bool {
    if program.is_empty() || contains_control_char(program) {
        return false;
    }
    if program.starts_with('/') {
        // Absolute path: must not be "/" alone
        program.len() > 1
    } else {
        // Bare command name: must not contain '/' (relative path) and must not start with '-'
        !program.contains('/') && !program.starts_with('-')
    }
}

const fn is_control_char(ch: char) -> bool {
    matches!(ch as u32, 0x00..=0x1F | 0x7F | 0x80..=0x9F)
}

fn contains_control_char(text: &str) -> bool {
    text.chars().any(is_control_char)
}

/// Standard RFC 4648 Base64 encoder (with `=` padding) — pure `no_std`.
#[must_use]
pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut chunks = input.chunks_exact(3);
    for chunk in &mut chunks {
        let b0 = *chunk.first().unwrap_or(&0);
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        let n = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
        out.push(*TABLE.get(((n >> 18) & 0x3F) as usize).unwrap_or(&b'A') as char);
        out.push(*TABLE.get(((n >> 12) & 0x3F) as usize).unwrap_or(&b'A') as char);
        out.push(*TABLE.get(((n >> 6) & 0x3F) as usize).unwrap_or(&b'A') as char);
        out.push(*TABLE.get((n & 0x3F) as usize).unwrap_or(&b'A') as char);
    }
    let rem = chunks.remainder();
    match rem.len() {
        1 => {
            let b0 = *rem.first().unwrap_or(&0);
            let n = (b0 as u32) << 16;
            out.push(*TABLE.get(((n >> 18) & 0x3F) as usize).unwrap_or(&b'A') as char);
            out.push(*TABLE.get(((n >> 12) & 0x3F) as usize).unwrap_or(&b'A') as char);
            out.push('=');
            out.push('=');
        }
        2 => {
            let b0 = *rem.first().unwrap_or(&0);
            let b1 = *rem.get(1).unwrap_or(&0);
            let n = ((b0 as u32) << 16) | ((b1 as u32) << 8);
            out.push(*TABLE.get(((n >> 18) & 0x3F) as usize).unwrap_or(&b'A') as char);
            out.push(*TABLE.get(((n >> 12) & 0x3F) as usize).unwrap_or(&b'A') as char);
            out.push(*TABLE.get(((n >> 6) & 0x3F) as usize).unwrap_or(&b'A') as char);
            out.push('=');
        }
        _ => {}
    }
    out
}

/// Pure `no_std` FIPS 180-4 SHA-256 returning 64 lowercase hex characters
/// (required by OSC 7577's protocol-mandated `mac` algorithm).
#[must_use]
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for block in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (idx, word) in block.chunks_exact(4).enumerate() {
            if let Some(slot) = w.get_mut(idx) {
                let b0 = *word.first().unwrap_or(&0);
                let b1 = *word.get(1).unwrap_or(&0);
                let b2 = *word.get(2).unwrap_or(&0);
                let b3 = *word.get(3).unwrap_or(&0);
                *slot = u32::from_be_bytes([b0, b1, b2, b3]);
            }
        }
        for i in 16..64 {
            let w15 = *w.get(i - 15).unwrap_or(&0);
            let w2 = *w.get(i - 2).unwrap_or(&0);
            let w16 = *w.get(i - 16).unwrap_or(&0);
            let w7 = *w.get(i - 7).unwrap_or(&0);
            let s0 = w15.rotate_right(7) ^ w15.rotate_right(18) ^ (w15 >> 3);
            let s1 = w2.rotate_right(17) ^ w2.rotate_right(19) ^ (w2 >> 10);
            if let Some(slot) = w.get_mut(i) {
                *slot = w16.wrapping_add(s0).wrapping_add(w7).wrapping_add(s1);
            }
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let ki = *K.get(i).unwrap_or(&0);
            let wi = *w.get(i).unwrap_or(&0);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(ki)
                .wrapping_add(wi);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for word in h {
        for byte in word.to_be_bytes() {
            out.push(*HEX.get((byte >> 4) as usize).unwrap_or(&b'0') as char);
            out.push(*HEX.get((byte & 0x0f) as usize).unwrap_or(&b'0') as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn osc7577_matches_all_four_official_rex_spec_test_vectors() {
        let token = "dummy-token-replace-me";

        // Vector 1: Neovim session restore
        let nvim = ProgramResumeReport {
            pid: 74877,
            time: 1795543200,
            action: ProgramResumeAction::Resume {
                argv: vec![
                    "nvim".into(),
                    "-S".into(),
                    "/home/user/.local/state/nvim/sessions/8f2c1d.vim".into(),
                ],
                cwd: None,
            },
        };
        assert_eq!(
            nvim.encode(token),
            Ok(
                "\x1b]7577;pid=74877:time=1795543200:argv=bnZpbQ==,LVM=,L2hvbWUvdXNlci8ubG9jYWwvc3RhdGUvbnZpbS9zZXNzaW9ucy84ZjJjMWQudmlt:mac=9dbb99bfb856749a87563839d7ce9062818d78cf25909db93f309e0cd3b1909b\x1b\\"
                    .to_string()
            )
        );

        // Vector 2: Clear on quit
        let clear = ProgramResumeReport {
            pid: 74877,
            time: 1795543200,
            action: ProgramResumeAction::Clear,
        };
        assert_eq!(
            clear.encode(token),
            Ok(
                "\x1b]7577;pid=74877:time=1795543200:clear=1:mac=c30603369f98fef581a4098be889175b0c74f0641e49f8b25f4326cb38f97c93\x1b\\"
                    .to_string()
            )
        );

        // Vector 3: lazygit with cwd
        let lazygit = ProgramResumeReport {
            pid: 74877,
            time: 1795543200,
            action: ProgramResumeAction::Resume {
                argv: vec!["lazygit".into()],
                cwd: Some("/home/user/src/project".into()),
            },
        };
        assert_eq!(
            lazygit.encode(token),
            Ok(
                "\x1b]7577;pid=74877:time=1795543200:argv=bGF6eWdpdA==:cwd=L2hvbWUvdXNlci9zcmMvcHJvamVjdA==:mac=35cb909805c380336efd3689a125acc774a9dec8422a1d21492ebec06ca758e1\x1b\\"
                    .to_string()
            )
        );

        // Vector 4: resume-wrap ssh devbox
        let wrap = ProgramResumeReport {
            pid: 90412,
            time: 1795543200,
            action: ProgramResumeAction::Resume {
                argv: vec!["resume-wrap".into(), "ssh".into(), "devbox".into()],
                cwd: None,
            },
        };
        assert_eq!(
            wrap.encode(token),
            Ok(
                "\x1b]7577;pid=90412:time=1795543200:argv=cmVzdW1lLXdyYXA=,c3No,ZGV2Ym94:mac=e76149d0ba54a83570ffab0583867dacdfa23928ba9d18604f0badea88b62b65\x1b\\"
                    .to_string()
            )
        );
    }

    #[test]
    fn osc7577_rejects_relative_program_relative_cwd_and_control_chars() {
        let token = "dummy-token-replace-me";
        let rel_prog = ProgramResumeReport {
            pid: 1,
            time: 100,
            action: ProgramResumeAction::Resume {
                argv: vec!["./run.sh".into()],
                cwd: None,
            },
        };
        assert_eq!(rel_prog.encode(token), Err("invalid_osc7577_program"));

        let dash_prog = ProgramResumeReport {
            pid: 1,
            time: 100,
            action: ProgramResumeAction::Resume {
                argv: vec!["-bad".into()],
                cwd: None,
            },
        };
        assert_eq!(dash_prog.encode(token), Err("invalid_osc7577_program"));

        let rel_cwd = ProgramResumeReport {
            pid: 1,
            time: 100,
            action: ProgramResumeAction::Resume {
                argv: vec!["kiln".into()],
                cwd: Some("relative/dir".into()),
            },
        };
        assert_eq!(rel_cwd.encode(token), Err("invalid_osc7577_cwd"));

        let ctrl_arg = ProgramResumeReport {
            pid: 1,
            time: 100,
            action: ProgramResumeAction::Resume {
                argv: vec!["kiln".into(), "line1\nline2".into()],
                cwd: None,
            },
        };
        assert_eq!(ctrl_arg.encode(token), Err("control_char_in_osc7577_argv"));
    }

    #[test]
    fn osc7501_matches_spec_example_and_rejects_control_chars_and_bad_ids() {
        let terraform = ProgramStatusReport {
            state: ProgramState::Blocked,
            id: None,
            kind: Some(BlockedKind::Permission),
            progress: None,
            app: Some("terraform".into()),
            title: None,
            msg: Some("Apply 3 to add, 1 to change, 0 to destroy?".into()),
        };
        assert_eq!(
            terraform.encode(),
            Ok(
                "\x1b]7501;state=blocked:kind=permission:app=terraform:msg=QXBwbHkgMyB0byBhZGQsIDEgdG8gY2hhbmdlLCAwIHRvIGRlc3Ryb3k/\x1b\\"
                    .to_string()
            )
        );

        let bad_msg = ProgramStatusReport {
            state: ProgramState::Working,
            id: None,
            kind: None,
            progress: Some(50),
            app: Some("kiln-cockpit".into()),
            title: None,
            msg: Some("bad\nline".into()),
        };
        assert_eq!(bad_msg.encode(), Err("invalid_osc7501_msg"));

        let bad_id = ProgramStatusReport {
            state: ProgramState::Working,
            id: Some("a/b/c/d/e/f/g/h/i".into()),
            kind: None,
            progress: None,
            app: None,
            title: None,
            msg: None,
        };
        assert_eq!(bad_id.encode(), Err("invalid_osc7501_id"));
    }
}
