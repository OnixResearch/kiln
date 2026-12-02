//! OSC 7577 Program Resume report model and signed wire encoder.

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
