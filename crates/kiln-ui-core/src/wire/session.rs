//! OSC 7577 Program Resume report model, signed wire encoder, strict parser,
//! constant-time MAC verifier, and bounded per-terminal resume store.

use alloc::string::ToString;

/// Hard maximum byte length of a single OSC 7577 sequence (`OSC` through `ST`).
pub const OSC_7577_MAX_BYTES: usize = 8_192;
/// Hard maximum argument count in a single OSC 7577 `argv` list.
pub const OSC_7577_MAX_ARGV: usize = 128;
/// Hard maximum stored OSC 7577 resume records per terminal.
pub const OSC_7577_MAX_RECORDS: usize = 64;

/// Payload of an OSC 7577 Program Resume report (mutually exclusive `argv` vs `clear`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProgramResumeAction {
    Resume {
        argv: alloc::vec::Vec<alloc::string::String>,
        cwd: Option<alloc::string::String>,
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

/// Parsed OSC 7577 report carrying the raw signed body and 64-hex MAC for
/// constant-time verification against a terminal's `OSC7577_TOKEN`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParsedProgramResume {
    pub report: ProgramResumeReport,
    pub signed_body: alloc::string::String,
    pub mac: alloc::string::String,
}

impl ParsedProgramResume {
    /// Verify `SHA-256(signed_body + ":" + token) == mac` in constant time.
    #[must_use]
    pub fn verify_mac(&self, token: &str) -> bool {
        if token.is_empty() || self.mac.len() != 64 {
            return false;
        }
        let mut preimage = alloc::vec::Vec::with_capacity(self.signed_body.len() + 1 + token.len());
        preimage.extend_from_slice(self.signed_body.as_bytes());
        preimage.push(b':');
        preimage.extend_from_slice(token.as_bytes());
        let expected = super::sha256_hex(&preimage);
        constant_time_eq_ascii_lower(expected.as_bytes(), self.mac.as_bytes())
    }

    /// Safe redacted program display name (basename of `argv[0]`, never secrets/flags).
    #[must_use]
    pub fn program_name(&self) -> Option<&str> {
        match &self.report.action {
            ProgramResumeAction::Resume { argv, .. } => argv
                .first()
                .map(|prog| prog.rsplit('/').next().unwrap_or(prog.as_str()))
                .filter(|name| !name.is_empty()),
            ProgramResumeAction::Clear => None,
        }
    }
}

fn constant_time_eq_ascii_lower(expected_lower: &[u8], actual: &[u8]) -> bool {
    if expected_lower.len() != actual.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&a, &b) in expected_lower.iter().zip(actual.iter()) {
        diff |= a ^ b.to_ascii_lowercase();
    }
    diff == 0
}

fn decode_utf8_no_ctrl(b64: &str) -> Option<alloc::string::String> {
    let bytes = super::base64_decode(b64)?;
    let text = alloc::string::String::from_utf8(bytes).ok()?;
    if super::text::contains_control_char(&text) {
        return None;
    }
    Some(text)
}

/// Strictly parse one OSC 7577 body (`pid=...:time=...:argv=...[:cwd=...]:mac=...`
/// or `pid=...:time=...:clear=1:mac=...`).
#[must_use]
pub fn parse_osc7577_body(body: &str) -> Option<ParsedProgramResume> {
    if body.is_empty() || body.len() > OSC_7577_MAX_BYTES {
        return None;
    }
    let (signed_body, mac_raw) = body.rsplit_once(":mac=")?;
    if mac_raw.len() != 64 || !mac_raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }

    let mut pid: Option<u32> = None;
    let mut time: Option<u64> = None;
    let mut argv: Option<alloc::vec::Vec<alloc::string::String>> = None;
    let mut cwd: Option<alloc::string::String> = None;
    let mut is_clear = false;

    for pair in signed_body.split(':') {
        let (key, val) = pair.split_once('=')?;
        match key {
            "pid" if pid.is_none() => {
                let parsed = val.parse::<u32>().ok()?;
                if parsed == 0 {
                    return None;
                }
                pid = Some(parsed);
            }
            "time" if time.is_none() => {
                let parsed = val.parse::<u64>().ok()?;
                if parsed == 0 {
                    return None;
                }
                time = Some(parsed);
            }
            "clear" if !is_clear && argv.is_none() => {
                if val != "1" {
                    return None;
                }
                is_clear = true;
            }
            "argv" if argv.is_none() && !is_clear => {
                if val.is_empty() {
                    return None;
                }
                let mut decoded = alloc::vec::Vec::new();
                for item in val.split(',') {
                    if decoded.len() >= OSC_7577_MAX_ARGV {
                        return None;
                    }
                    decoded.push(decode_utf8_no_ctrl(item)?);
                }
                let program = decoded.first()?;
                if !super::text::is_valid_osc7577_program(program) {
                    return None;
                }
                argv = Some(decoded);
            }
            "cwd" if cwd.is_none() && !is_clear => {
                let dir = decode_utf8_no_ctrl(val)?;
                if !dir.starts_with('/') {
                    return None;
                }
                cwd = Some(dir);
            }
            _ => return None,
        }
    }

    let pid = pid?;
    let time = time?;
    let action = if is_clear {
        if cwd.is_some() {
            return None;
        }
        ProgramResumeAction::Clear
    } else {
        ProgramResumeAction::Resume { argv: argv?, cwd }
    };

    Some(ParsedProgramResume {
        report: ProgramResumeReport { pid, time, action },
        signed_body: signed_body.to_string(),
        mac: mac_raw.to_ascii_lowercase(),
    })
}

/// Extract all structurally valid OSC 7577 sequences from a raw terminal output
/// stream (supporting both ST `ESC \` and BEL `0x07` terminators).
#[must_use]
pub fn extract_osc7577_sequences(stream: &str) -> alloc::vec::Vec<ParsedProgramResume> {
    const PREFIX: &str = "\x1b]7577;";
    let mut reports = alloc::vec::Vec::new();
    let mut rest = stream;
    while let Some(idx) = rest.find(PREFIX) {
        if reports.len() >= OSC_7577_MAX_RECORDS {
            break;
        }
        let after = &rest[idx + PREFIX.len()..];
        let st = after.find("\x1b\\");
        let bel = after.find('\x07');
        let (end, advance) = match (st, bel) {
            (Some(s), Some(b)) if s <= b => (s, s + 2),
            (Some(_), Some(b)) => (b, b + 1),
            (Some(s), None) => (s, s + 2),
            (None, Some(b)) => (b, b + 1),
            (None, None) => break,
        };
        let body = &after[..end];
        if PREFIX.len() + body.len() + 2 <= OSC_7577_MAX_BYTES
            && let Some(parsed) = parse_osc7577_body(body)
        {
            reports.push(parsed);
        }
        rest = &after[advance..];
    }
    reports
}

/// Bounded per-terminal OSC 7577 Program Resume store verifying MACs against the
/// terminal's secret `OSC7577_TOKEN` and tracking the active chosen resume record.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ProgramResumeStore {
    records: alloc::collections::BTreeMap<u32, ProgramResumeReport>,
    latest_pid: Option<u32>,
}

impl ProgramResumeStore {
    fn select_latest_pid(&self) -> Option<u32> {
        self.records
            .iter()
            .max_by_key(|(pid, rec)| (rec.time, **pid))
            .map(|(pid, _)| *pid)
    }

    /// Verify `parsed` against `token` and apply it (`Resume` inserts/updates,
    /// `Clear` removes that PID's resume record). Rejects forged MACs and stale
    /// timestamps older than an already-stored record for the same PID.
    pub fn apply_verified(&mut self, parsed: &ParsedProgramResume, token: &str) -> bool {
        if !parsed.verify_mac(token) {
            return false;
        }
        if let Some(existing) = self.records.get(&parsed.report.pid)
            && parsed.report.time < existing.time
        {
            return false;
        }
        match &parsed.report.action {
            ProgramResumeAction::Clear => {
                self.records.remove(&parsed.report.pid);
                self.latest_pid = self.select_latest_pid();
            }
            ProgramResumeAction::Resume { .. } => {
                if !self.records.contains_key(&parsed.report.pid)
                    && self.records.len() >= OSC_7577_MAX_RECORDS
                    && let Some(oldest_pid) = self
                        .records
                        .iter()
                        .min_by_key(|(pid, rec)| (rec.time, **pid))
                        .map(|(pid, _)| *pid)
                {
                    self.records.remove(&oldest_pid);
                }
                self.records.insert(parsed.report.pid, parsed.report.clone());
                self.latest_pid = self.select_latest_pid();
            }
        }
        true
    }

    /// Return the currently chosen (most recently reported) resume record, if any.
    #[must_use]
    pub fn chosen(&self) -> Option<&ProgramResumeReport> {
        self.latest_pid.and_then(|pid| self.records.get(&pid))
    }

    /// Number of stored active resume records.
    #[must_use]
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Whether the store holds no active resume records.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
}

impl ProgramResumeReport {
    /// Encode and sign this report using `token` (`SHA-256(body + ":" + token)`),
    /// returning a complete OSC 7577 escape sequence (`ESC ] 7577 ; <body>:mac=<hex> ESC \`).
    ///
    /// # Errors
    /// Returns a static diagnostic if `pid`, `time`, `token`, `argv`, or `cwd`
    /// violates the OSC 7577 specification.
    pub fn encode(&self, token: &str) -> Result<alloc::string::String, &'static str> {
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
                alloc::format!("pid={}:time={}:clear=1", self.pid, self.time)
            }
            ProgramResumeAction::Resume { argv, cwd } => {
                encode_resume_body(self.pid, self.time, argv, cwd.as_deref())?
            }
        };

        let mut preimage = alloc::vec::Vec::with_capacity(body.len() + 1 + token.len());
        preimage.extend_from_slice(body.as_bytes());
        preimage.push(b':');
        preimage.extend_from_slice(token.as_bytes());
        let mac = super::sha256_hex(&preimage);

        Ok(alloc::format!("\x1b]7577;{body}:mac={mac}\x1b\\"))
    }
}

fn encode_resume_body(
    pid: u32,
    time: u64,
    argv: &[alloc::string::String],
    cwd: Option<&str>,
) -> Result<alloc::string::String, &'static str> {
    let Some(program) = argv.first() else {
        return Err("empty_osc7577_argv");
    };
    if !super::text::is_valid_osc7577_program(program) {
        return Err("invalid_osc7577_program");
    }
    let mut encoded_args = alloc::vec::Vec::with_capacity(argv.len());
    for arg in argv {
        if super::text::contains_control_char(arg) {
            return Err("control_char_in_osc7577_argv");
        }
        encoded_args.push(super::base64_encode(arg.as_bytes()));
    }
    let mut parts = alloc::format!("pid={pid}:time={time}:argv={}", encoded_args.join(","));
    if let Some(dir) = cwd {
        if !dir.starts_with('/') || super::text::contains_control_char(dir) {
            return Err("invalid_osc7577_cwd");
        }
        parts.push_str(":cwd=");
        parts.push_str(&super::base64_encode(dir.as_bytes()));
    }
    Ok(parts)
}

#[cfg(test)]
mod chaos_regressions {
    use super::*;

    #[test]
    fn program_resume_store_rejects_stale_updates_and_keeps_max_timestamp_chosen() {
        let token = "test-secret-token";
        let mut store = ProgramResumeStore::default();

        let newer = ProgramResumeReport {
            pid: 100,
            time: 2_000,
            action: ProgramResumeAction::Resume {
                argv: alloc::vec!["claude".to_string()],
                cwd: None,
            },
        };
        let older_other = ProgramResumeReport {
            pid: 200,
            time: 1_500,
            action: ProgramResumeAction::Resume {
                argv: alloc::vec!["omp".to_string()],
                cwd: None,
            },
        };
        let stale_same_pid = ProgramResumeReport {
            pid: 100,
            time: 1_000,
            action: ProgramResumeAction::Resume {
                argv: alloc::vec!["stale".to_string()],
                cwd: None,
            },
        };
        let stale_clear = ProgramResumeReport {
            pid: 100,
            time: 1_999,
            action: ProgramResumeAction::Clear,
        };

        let parse = |r: &ProgramResumeReport| {
            let seq = r.encode(token).unwrap_or_else(|e| unreachable!("{e}"));
            extract_osc7577_sequences(&seq)
                .into_iter()
                .next()
                .unwrap_or_else(|| unreachable!("must parse"))
        };

        assert!(store.apply_verified(&parse(&newer), token));
        assert_eq!(store.chosen().map(|r| (r.pid, r.time)), Some((100, 2_000)));

        // Out-of-order older record for another PID must not hijack `chosen()`.
        assert!(store.apply_verified(&parse(&older_other), token));
        assert_eq!(store.chosen().map(|r| (r.pid, r.time)), Some((100, 2_000)));

        // Stale update or stale clear for PID 100 must be rejected.
        assert!(!store.apply_verified(&parse(&stale_same_pid), token));
        assert!(!store.apply_verified(&parse(&stale_clear), token));
        assert_eq!(store.chosen().map(|r| (r.pid, r.time)), Some((100, 2_000)));
    }
}
