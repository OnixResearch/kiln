//! OSC 7501 stream extraction, strict parser, and bounded per-terminal record store.

use alloc::string::ToString;

fn valid_osc7501_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= super::OSC_7501_MAX_KEY_BYTES
        && key.bytes().all(|b| b.is_ascii_lowercase())
}

fn valid_osc7501_value(val: &str) -> bool {
    val.bytes().all(|b| {
        b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b',' | b'+' | b'/' | b'=' | b'-')
    })
}

fn decode_b64_text(
    val: &str,
    max_encoded: usize,
    max_decoded: usize,
) -> Option<alloc::string::String> {
    if val.len() > max_encoded {
        return None;
    }
    let decoded = super::base64_decode(val)?;
    if decoded.len() > max_decoded {
        return None;
    }
    let text = alloc::string::String::from_utf8(decoded).ok()?;
    if super::text::contains_control_char(&text) {
        return None;
    }
    Some(text)
}

struct ParsedFields {
    state: Option<super::ProgramState>,
    id: Option<alloc::string::String>,
    kind: Option<super::BlockedKind>,
    progress: Option<u8>,
    app: Option<alloc::string::String>,
    title: Option<alloc::string::String>,
    msg: Option<alloc::string::String>,
}

impl ParsedFields {
    const fn empty() -> Self {
        Self {
            state: None,
            id: None,
            kind: None,
            progress: None,
            app: None,
            title: None,
            msg: None,
        }
    }

    fn apply_pair(&mut self, key: &str, val: &str) -> Option<()> {
        match key {
            "state" => {
                self.state = Some(parse_state(val)?);
            }
            "id" => {
                if !super::is_valid_osc7501_id(val) {
                    return None;
                }
                self.id = Some(val.to_string());
            }
            "kind" => {
                self.kind = parse_blocked_kind(val);
            }
            "progress" => {
                self.progress = val.parse::<u8>().ok().filter(|p| *p <= 100);
            }
            "app" => {
                self.app = super::is_valid_osc7501_segment(val).then(|| val.to_string());
            }
            "title" => {
                self.title = Some(decode_b64_text(
                    val,
                    super::OSC_7501_MAX_TITLE_ENCODED,
                    super::OSC_7501_MAX_TITLE_DECODED,
                )?);
            }
            "msg" => {
                self.msg = Some(decode_b64_text(
                    val,
                    super::OSC_7501_MAX_MSG_ENCODED,
                    super::OSC_7501_MAX_MSG_DECODED,
                )?);
            }
            _ => {}
        }
        Some(())
    }
}

fn parse_state(val: &str) -> Option<super::ProgramState> {
    match val {
        "idle" => Some(super::ProgramState::Idle),
        "working" => Some(super::ProgramState::Working),
        "done" => Some(super::ProgramState::Done),
        "blocked" => Some(super::ProgramState::Blocked),
        "error" => Some(super::ProgramState::Error),
        "clear" => Some(super::ProgramState::Clear),
        _ => None,
    }
}

fn parse_blocked_kind(val: &str) -> Option<super::BlockedKind> {
    match val {
        "permission" => Some(super::BlockedKind::Permission),
        "question" => Some(super::BlockedKind::Question),
        "auth" => Some(super::BlockedKind::Auth),
        _ => None,
    }
}

/// Strictly parse one OSC 7501 body (`state=...:app=...:msg=...`), enforcing
/// all limits, base64 UTF-8 decoding, control-character rejection, and
/// last-value-wins semantics from the Program Status Protocol specification.
#[must_use]
pub fn parse_osc7501_body(body: &str) -> Option<super::ProgramStatusReport> {
    if body.len() > super::OSC_7501_MAX_BYTES || body.trim() == "?" {
        return None;
    }
    let mut fields = ParsedFields::empty();

    for raw_pair in body.split(':') {
        let Some((raw_k, raw_v)) = raw_pair.split_once('=') else {
            continue;
        };
        let key = raw_k.trim();
        let val = raw_v.trim();
        if !valid_osc7501_key(key) {
            if key.len() > super::OSC_7501_MAX_KEY_BYTES {
                return None;
            }
            continue;
        }
        if !valid_osc7501_value(val) {
            continue;
        }
        fields.apply_pair(key, val)?;
    }

    let state = fields.state?;
    let kind = if state == super::ProgramState::Blocked {
        fields.kind
    } else {
        None
    };
    let progress = if matches!(
        state,
        super::ProgramState::Working | super::ProgramState::Blocked
    ) {
        fields.progress
    } else {
        None
    };
    Some(super::ProgramStatusReport {
        state,
        id: fields.id,
        kind,
        progress,
        app: fields.app,
        title: fields.title,
        msg: fields.msg,
    })
}

/// Extract all valid OSC 7501 reports from a raw terminal output stream
/// (terminated by either `ST` = `ESC \` or `BEL` = `0x07`).
#[must_use]
pub fn extract_osc7501_sequences(stream: &str) -> alloc::vec::Vec<super::ProgramStatusReport> {
    const PREFIX: &str = "\x1b]7501;";
    let mut reports = alloc::vec::Vec::new();
    let mut rest = stream;
    while let Some(start) = rest.find(PREFIX) {
        if reports.len() >= super::OSC_7501_MAX_RECORDS {
            break;
        }
        let after_prefix = rest.get(start + PREFIX.len()..).unwrap_or("");
        let st_pos = after_prefix.find("\x1b\\");
        let bel_pos = after_prefix.find('\x07');
        let (end, advance) = match (st_pos, bel_pos) {
            (Some(s), Some(b)) if s < b => (s, s + 2),
            (Some(_), Some(b)) => (b, b + 1),
            (Some(s), None) => (s, s + 2),
            (None, Some(b)) => (b, b + 1),
            (None, None) => break,
        };
        if let Some(body) = after_prefix.get(..end)
            && PREFIX.len() + body.len() + 2 <= super::OSC_7501_MAX_BYTES
            && let Some(report) = parse_osc7501_body(body)
        {
            reports.push(report);
        }
        rest = after_prefix.get(advance..).unwrap_or("");
    }
    reports
}

/// Bounded per-terminal OSC 7501 record store (up to `256` records with LRU
/// eviction, hierarchical `state=clear`, and `app` ancestor inheritance).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ProgramStatusStore {
    tick: u64,
    records: alloc::collections::BTreeMap<alloc::string::String, (u64, super::ProgramStatusReport)>,
}

impl ProgramStatusStore {
    /// Apply one validated OSC 7501 report to the store.
    pub fn apply(&mut self, report: super::ProgramStatusReport) {
        self.tick = self.tick.saturating_add(1);
        if report.state == super::ProgramState::Clear {
            match report.id.as_deref() {
                None => self.records.clear(),
                Some(target) => {
                    let prefix = alloc::format!("{target}/");
                    self.records
                        .retain(|key, _| key != target && !key.starts_with(&prefix));
                }
            }
            return;
        }
        let key = report.id.clone().unwrap_or_default();
        if !self.records.contains_key(&key)
            && self.records.len() >= super::OSC_7501_MAX_RECORDS
            && let Some(oldest_key) = self
                .records
                .iter()
                .min_by_key(|(_, (ts, _))| *ts)
                .map(|(k, _)| k.clone())
        {
            self.records.remove(&oldest_key);
        }
        self.records.insert(key, (self.tick, report));
    }

    /// Return the current root record, if present.
    #[must_use]
    pub fn root(&self) -> Option<&super::ProgramStatusReport> {
        self.records.get("").map(|(_, r)| r)
    }

    /// Return all active records ordered by record id (`""` is root).
    #[must_use]
    pub fn active_records(&self) -> alloc::vec::Vec<&super::ProgramStatusReport> {
        self.records.values().map(|(_, r)| r).collect()
    }

    /// Resolve effective `app` for `id`, inheriting from the nearest ancestor
    /// (including root) when absent.
    #[must_use]
    pub fn effective_app(&self, id: Option<&str>) -> Option<&str> {
        let mut cursor = id.unwrap_or("");
        loop {
            if let Some((_, rec)) = self.records.get(cursor)
                && let Some(app) = rec.app.as_deref()
            {
                return Some(app);
            }
            if cursor.is_empty() {
                return None;
            }
            cursor = cursor.rsplit_once('/').map_or("", |(parent, _)| parent);
        }
    }
}
