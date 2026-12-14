//! Append-only structured decision log tool (`kiln-decision-log`).

use crate::gc_tools::util::{canonical_json, is_valid_iso8601_utc, utc_now_iso8601};
use fs2::FileExt;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

pub const COLUMNS: [&str; 6] = ["ts", "phase", "decision", "why", "evidence", "result"];
pub const HEADER_LINE: &str = "ts\tphase\tdecision\twhy\tevidence\tresult";
const FORMULA_PREFIXES: [char; 4] = ['=', '+', '-', '@'];

const USAGE: &str = "\
usage: kiln-decision-log <subcommand> ...

subcommands:
  start <tsv> <run-id>
  append <tsv> <phase> <decision> <why> <evidence> <result>
  validate <tsv> [--require-decisions] [--run-id <id>]
";

fn is_line_or_tab(ch: char) -> bool {
    matches!(
        ch,
        '\t' | '\r' | '\n' | '\x0b' | '\x0c' | '\u{0085}' | '\u{2028}' | '\u{2029}'
    )
}

fn is_forbidden_cell_char(ch: char) -> bool {
    matches!(
        ch,
        '\r' | '\x0b' | '\x0c' | '\u{0085}' | '\u{2028}' | '\u{2029}'
    )
}

pub fn split_lf_lines(raw: &str) -> Vec<&str> {
    if raw.is_empty() {
        return Vec::new();
    }
    let trimmed = raw.strip_suffix('\n').unwrap_or(raw);
    if trimmed.is_empty() {
        return Vec::new();
    }
    trimmed.split('\n').collect()
}

pub fn sanitize_cell(value: &str) -> String {
    let mut collapsed = String::with_capacity(value.len());
    let mut in_sep = false;
    for ch in value.chars() {
        if is_line_or_tab(ch) {
            if !in_sep {
                collapsed.push(' ');
                in_sep = true;
            }
        } else {
            in_sep = false;
            collapsed.push(ch);
        }
    }
    let cleaned = collapsed.trim();
    if cleaned
        .chars()
        .next()
        .is_some_and(|c| FORMULA_PREFIXES.contains(&c))
    {
        format!("'{cleaned}")
    } else {
        cleaned.to_owned()
    }
}

fn validate_nonempty_cells(cells: &BTreeMap<&str, String>) -> Vec<String> {
    let mut errors = Vec::new();
    for col in COLUMNS {
        if cells.get(col).is_none_or(String::is_empty) {
            errors.push(format!("column '{col}' must be non-empty"));
        }
    }
    errors
}

fn inspect_prior_ts_range_from_bytes(existing_bytes: &[u8]) -> String {
    if existing_bytes.is_empty() {
        return String::from("new decision log session");
    }
    let text = String::from_utf8_lossy(existing_bytes);
    let lines = split_lf_lines(&text);
    if lines.len() <= 1 {
        return String::from("new decision log session");
    }
    let data_lines: Vec<&str> = lines
        .get(1..)
        .unwrap_or(&[])
        .iter()
        .copied()
        .filter(|line| !line.trim().is_empty() && *line != HEADER_LINE)
        .collect();
    if data_lines.is_empty() {
        return String::from("new decision log session");
    }
    let first_ts = data_lines
        .first()
        .and_then(|l| l.split('\t').next())
        .map(str::trim)
        .unwrap_or("");
    let last_ts = data_lines
        .last()
        .and_then(|l| l.split('\t').next())
        .map(str::trim)
        .unwrap_or("");
    let prior_count = data_lines.len();
    if !first_ts.is_empty() && !last_ts.is_empty() {
        if first_ts == last_ts {
            format!("resuming log ({prior_count} prior rows, prior ts: {last_ts})")
        } else {
            format!(
                "resuming log ({prior_count} prior rows, prior ts range: {first_ts}..{last_ts})"
            )
        }
    } else {
        format!("resuming log ({prior_count} prior rows)")
    }
}

fn locked_append<F>(tsv_path: &Path, build_fields: F) -> Result<Vec<String>, Vec<String>>
where
    F: FnOnce(&[u8]) -> BTreeMap<&'static str, String>,
{
    if let Some(parent) = tsv_path.parent()
        && !parent.as_os_str().is_empty()
        && let Err(err) = fs::create_dir_all(parent)
    {
        return Err(vec![format!("failed to create parent directory: {err}")]);
    }

    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(tsv_path)
        .map_err(|err| vec![format!("failed to open {}: {err}", tsv_path.display())])?;

    file.lock_exclusive()
        .map_err(|err| vec![format!("failed to lock {}: {err}", tsv_path.display())])?;

    let outcome = (|| -> Result<Vec<String>, Vec<String>> {
        file.seek(SeekFrom::Start(0))
            .map_err(|err| vec![format!("seek error: {err}")])?;
        let mut existing_bytes = Vec::new();
        file.read_to_end(&mut existing_bytes)
            .map_err(|err| vec![format!("read error: {err}")])?;

        let raw_fields = build_fields(&existing_bytes);
        let mut sanitized: BTreeMap<&str, String> = BTreeMap::new();
        for col in COLUMNS {
            let val = raw_fields.get(col).map(String::as_str).unwrap_or("");
            sanitized.insert(col, sanitize_cell(val));
        }
        let cell_errors = validate_nonempty_cells(&sanitized);
        if !cell_errors.is_empty() {
            return Err(cell_errors);
        }

        let row: Vec<String> = COLUMNS
            .iter()
            .map(|c| sanitized.get(c).cloned().unwrap_or_default())
            .collect();
        let needs_header = existing_bytes.is_empty();
        let needs_leading_newline = !needs_header && !existing_bytes.ends_with(b"\n");

        let mut out = String::new();
        if needs_header {
            out.push_str(HEADER_LINE);
            out.push('\n');
        } else if needs_leading_newline {
            out.push('\n');
        }
        out.push_str(&row.join("\t"));
        out.push('\n');

        file.seek(SeekFrom::End(0))
            .map_err(|err| vec![format!("seek end error: {err}")])?;
        file.write_all(out.as_bytes())
            .map_err(|err| vec![format!("write error: {err}")])?;
        file.flush()
            .map_err(|err| vec![format!("flush error: {err}")])?;
        Ok(row)
    })();

    let _ = FileExt::unlock(&file);
    outcome
}

pub fn start_log(tsv_path: &Path, run_id: &str) -> Result<(), Vec<String>> {
    if sanitize_cell(run_id).is_empty() {
        return Err(vec![String::from("run-id must be non-empty")]);
    }
    let run_id_owned = run_id.to_owned();
    locked_append(tsv_path, move |existing_bytes| {
        let mut fields = BTreeMap::new();
        fields.insert("ts", utc_now_iso8601());
        fields.insert("phase", String::from("start"));
        fields.insert("decision", String::from("begin run"));
        fields.insert("why", inspect_prior_ts_range_from_bytes(existing_bytes));
        fields.insert("evidence", run_id_owned);
        fields.insert("result", String::from("started"));
        fields
    })
    .map(|_| ())
}

pub fn append_log(
    tsv_path: &Path,
    phase: &str,
    decision: &str,
    why: &str,
    evidence: &str,
    result: &str,
) -> Result<(), Vec<String>> {
    // Validate non-empty before touching the filesystem or creating a file.
    let mut prelim = BTreeMap::new();
    prelim.insert("ts", utc_now_iso8601());
    prelim.insert("phase", sanitize_cell(phase));
    prelim.insert("decision", sanitize_cell(decision));
    prelim.insert("why", sanitize_cell(why));
    prelim.insert("evidence", sanitize_cell(evidence));
    prelim.insert("result", sanitize_cell(result));
    let prelim_errors = validate_nonempty_cells(&prelim);
    if !prelim_errors.is_empty() {
        return Err(prelim_errors);
    }

    let phase_s = phase.to_owned();
    let decision_s = decision.to_owned();
    let why_s = why.to_owned();
    let evidence_s = evidence.to_owned();
    let result_s = result.to_owned();
    locked_append(tsv_path, move |_existing_bytes| {
        let mut fields = BTreeMap::new();
        fields.insert("ts", utc_now_iso8601());
        fields.insert("phase", phase_s);
        fields.insert("decision", decision_s);
        fields.insert("why", why_s);
        fields.insert("evidence", evidence_s);
        fields.insert("result", result_s);
        fields
    })
    .map(|_| ())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationSummary {
    pub errors: Vec<String>,
    pub rows: usize,
    pub valid: bool,
}

impl ValidationSummary {
    pub fn to_json(&self) -> Value {
        json!({
            "errors": self.errors,
            "rows": self.rows,
            "valid": self.valid,
        })
    }
}

pub fn validate_tsv(
    tsv_path: &Path,
    require_decisions: bool,
    run_id: Option<&str>,
) -> ValidationSummary {
    if !tsv_path.is_file() {
        return ValidationSummary {
            errors: vec![format!("file not found: {}", tsv_path.display())],
            rows: 0,
            valid: false,
        };
    }

    let raw_bytes = match fs::read(tsv_path) {
        Ok(b) => b,
        Err(err) => {
            return ValidationSummary {
                errors: vec![format!("failed to read file: {err}")],
                rows: 0,
                valid: false,
            };
        }
    };
    let raw = match String::from_utf8(raw_bytes) {
        Ok(s) => s,
        Err(err) => {
            return ValidationSummary {
                errors: vec![format!("invalid UTF-8 encoding: {err}")],
                rows: 0,
                valid: false,
            };
        }
    };

    let lines = split_lf_lines(&raw);
    let Some(&header) = lines.first() else {
        return ValidationSummary {
            errors: vec![String::from("empty file: missing header")],
            rows: 0,
            valid: false,
        };
    };

    let mut errors = Vec::new();
    if header != HEADER_LINE {
        errors.push(format!(
            "line 1: expected header {HEADER_LINE:?}, got {header:?}"
        ));
    }

    let data_rows = lines.get(1..).unwrap_or(&[]);
    let mut latest_start_evidence: Option<String> = None;
    let mut decisions_after_latest_start = 0usize;

    for (offset, &line) in data_rows.iter().enumerate() {
        let lineno = offset.saturating_add(2);
        if line == HEADER_LINE {
            errors.push(format!("line {lineno}: duplicate header row"));
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() != COLUMNS.len() {
            errors.push(format!(
                "line {lineno}: expected {} columns, got {}",
                COLUMNS.len(),
                cols.len()
            ));
            continue;
        }

        let mut row_valid = true;
        for (&col_name, &cell) in COLUMNS.iter().zip(cols.iter()) {
            if cell.chars().any(is_forbidden_cell_char) {
                errors.push(format!(
                    "line {lineno}: forbidden line separator in column {col_name}"
                ));
                row_valid = false;
            }
            if cell.trim().is_empty() {
                errors.push(format!("line {lineno}: empty cell in column {col_name}"));
                row_valid = false;
            } else if cell
                .trim_start()
                .chars()
                .next()
                .is_some_and(|c| FORMULA_PREFIXES.contains(&c))
            {
                errors.push(format!(
                    "line {lineno}: unguarded formula prefix in column {col_name}"
                ));
                row_valid = false;
            }
        }

        let ts_col = cols.first().copied().unwrap_or("");
        if !ts_col.trim().is_empty() && !is_valid_iso8601_utc(ts_col) {
            errors.push(format!(
                "line {lineno}: invalid ISO8601 UTC timestamp {ts_col:?}"
            ));
            row_valid = false;
        }

        let phase_col = cols.get(1).copied().unwrap_or("");
        let evidence_col = cols.get(4).copied().unwrap_or("");
        if phase_col == "start" {
            latest_start_evidence = Some(evidence_col.to_owned());
            decisions_after_latest_start = 0;
        } else if row_valid {
            decisions_after_latest_start = decisions_after_latest_start.saturating_add(1);
        }
    }

    if let Some(rid) = run_id {
        let expected_run_id = sanitize_cell(rid);
        if expected_run_id.is_empty() {
            errors.push(String::from("--run-id must be non-empty"));
        } else {
            match latest_start_evidence {
                None => errors.push(format!(
                    "no start row found matching --run-id {expected_run_id:?}"
                )),
                Some(ref actual) if actual != &expected_run_id => errors.push(format!(
                    "latest start row evidence {actual:?} does not match --run-id {expected_run_id:?}"
                )),
                Some(_) => {}
            }
        }
    }

    if require_decisions && decisions_after_latest_start == 0 {
        errors.push(String::from(
            "no non-start decision rows recorded after latest start (--require-decisions)",
        ));
    }

    let valid = errors.is_empty();
    ValidationSummary {
        errors,
        rows: data_rows.len(),
        valid,
    }
}

fn cmd_start(args: &[String]) -> i32 {
    if args.len() != 2 {
        eprintln!("usage: kiln-decision-log start <tsv> <run-id>");
        return 2;
    }
    let tsv = args.first().map(String::as_str).unwrap_or("");
    let run_id = args.get(1).map(String::as_str).unwrap_or("");
    match start_log(Path::new(tsv), run_id) {
        Ok(()) => 0,
        Err(errs) => {
            for e in errs {
                eprintln!("kiln-decision-log: {e}");
            }
            2
        }
    }
}

fn cmd_append(args: &[String]) -> i32 {
    if args.len() != 6 {
        eprintln!(
            "usage: kiln-decision-log append <tsv> <phase> <decision> <why> <evidence> <result>"
        );
        return 2;
    }
    let tsv = args.first().map(String::as_str).unwrap_or("");
    let phase = args.get(1).map(String::as_str).unwrap_or("");
    let decision = args.get(2).map(String::as_str).unwrap_or("");
    let why = args.get(3).map(String::as_str).unwrap_or("");
    let evidence = args.get(4).map(String::as_str).unwrap_or("");
    let result = args.get(5).map(String::as_str).unwrap_or("");

    match append_log(Path::new(tsv), phase, decision, why, evidence, result) {
        Ok(()) => 0,
        Err(errs) => {
            for e in errs {
                eprintln!("kiln-decision-log: {e}");
            }
            2
        }
    }
}

fn cmd_validate(args: &[String]) -> i32 {
    let mut require_decisions = false;
    let mut run_id: Option<String> = None;
    let mut positional: Vec<String> = Vec::new();
    let mut i = 0usize;

    while let Some(arg) = args.get(i) {
        if arg == "--require-decisions" {
            require_decisions = true;
            i = i.saturating_add(1);
        } else if arg == "--run-id" {
            let Some(val) = args.get(i.saturating_add(1)) else {
                eprintln!("kiln-decision-log: --run-id requires a value");
                return 2;
            };
            run_id = Some(val.clone());
            i = i.saturating_add(2);
        } else if let Some(val) = arg.strip_prefix("--run-id=") {
            run_id = Some(val.to_owned());
            i = i.saturating_add(1);
        } else if arg.starts_with('-') {
            eprintln!("kiln-decision-log: unknown validate flag: {arg}");
            return 2;
        } else {
            positional.push(arg.clone());
            i = i.saturating_add(1);
        }
    }

    if positional.len() != 1 {
        eprintln!("usage: kiln-decision-log validate <tsv> [--require-decisions] [--run-id <id>]");
        return 2;
    }

    let tsv = positional.first().map(String::as_str).unwrap_or("");
    let summary = validate_tsv(Path::new(tsv), require_decisions, run_id.as_deref());
    print!("{}", canonical_json(&summary.to_json()));
    if summary.valid { 0 } else { 1 }
}

pub fn run(args: &[String]) -> i32 {
    let Some(subcommand) = args.first().map(String::as_str) else {
        print!("{USAGE}");
        return 2;
    };
    if matches!(subcommand, "-h" | "--help") {
        print!("{USAGE}");
        return 0;
    }
    let mut rest = args.get(1..).unwrap_or(&[]);
    if rest.first().is_some_and(|a| a == "-h" || a == "--help") {
        print!("{USAGE}");
        return 0;
    }
    if rest.first().is_some_and(|a| a == "--") {
        rest = rest.get(1..).unwrap_or(&[]);
    }

    match subcommand {
        "start" => cmd_start(rest),
        "append" => cmd_append(rest),
        "validate" => cmd_validate(rest),
        other => {
            eprintln!("kiln-decision-log: unknown subcommand: {other}");
            eprint!("{USAGE}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gc_tools::util::create_private_temp_dir;
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn start_append_unicode_sanitization_and_validate() -> Result<(), String> {
        let tmp = create_private_temp_dir("kiln-decision-log-test.")?;
        let tsv = tmp.join("logs/decisions.tsv");

        assert!(start_log(&tsv, "run-001").is_ok());

        let v_req_fail = validate_tsv(&tsv, true, None);
        assert!(!v_req_fail.valid);

        assert!(
            append_log(
                &tsv,
                "=phase\t1\u{2028}x",
                "+keep\nchange\u{2029}y",
                "-why\r\nmore\u{0085}z",
                "@evidence\x0b\x0cw",
                "kept\tok",
            )
            .is_ok()
        );
        assert!(start_log(&tsv, "run-002").is_ok());

        let raw = fs::read_to_string(&tsv).map_err(|e| e.to_string())?;
        let lines = split_lf_lines(&raw);
        assert_eq!(lines.first().copied(), Some(HEADER_LINE));
        assert_eq!(lines.len(), 4);

        let row2: Vec<&str> = lines.get(2).copied().unwrap_or("").split('\t').collect();
        assert_eq!(row2.len(), 6);
        assert_eq!(row2.get(1).copied(), Some("'=phase 1 x"));
        assert_eq!(row2.get(2).copied(), Some("'+keep change y"));
        assert_eq!(row2.get(3).copied(), Some("'-why more z"));
        assert_eq!(row2.get(4).copied(), Some("'@evidence w"));
        assert_eq!(row2.get(5).copied(), Some("kept ok"));

        let row3 = lines.get(3).copied().unwrap_or("");
        assert!(row3.contains("prior ts"));

        let v_ok = validate_tsv(&tsv, false, None);
        assert!(v_ok.valid);
        assert_eq!(v_ok.rows, 3);

        let v_post_start_fail = validate_tsv(&tsv, true, Some("run-002"));
        assert!(!v_post_start_fail.valid);
        assert!(
            v_post_start_fail
                .errors
                .join("\n")
                .contains("after latest start")
        );

        assert!(append_log(&tsv, "verify", "keep", "clean", "ev-2", "ok").is_ok());
        let v_run2_ok = validate_tsv(&tsv, true, Some("run-002"));
        assert!(v_run2_ok.valid);
        assert_eq!(v_run2_ok.rows, 4);

        let v_wrong_run = validate_tsv(&tsv, true, Some("run-001"));
        assert!(!v_wrong_run.valid);
        assert!(
            v_wrong_run
                .errors
                .join("\n")
                .contains("does not match --run-id")
        );

        let empty_reject = tmp.join("empty_reject.tsv");
        assert!(
            append_log(
                &empty_reject,
                "verify",
                "keep",
                "   \u{2028}\t  ",
                "ev",
                "ok"
            )
            .is_err()
        );
        assert!(!empty_reject.exists());

        let _ = fs::remove_dir_all(&tmp);
        Ok(())
    }

    #[test]
    fn concurrent_flock_no_duplicate_headers() -> Result<(), String> {
        let tmp = create_private_temp_dir("kiln-decision-flock-test.")?;
        let tsv = Arc::new(tmp.join("concurrent.tsv"));
        let mut handles = Vec::new();
        for idx in 0..16usize {
            let p = Arc::clone(&tsv);
            handles.push(thread::spawn(move || {
                append_log(
                    &p,
                    "verify",
                    &format!("decision-{idx}"),
                    "parallel write",
                    &format!("ev-{idx}"),
                    "ok",
                )
            }));
        }
        for h in handles {
            let res = h.join().map_err(|_| String::from("thread panicked"))?;
            assert!(res.is_ok());
        }
        let v = validate_tsv(&tsv, true, None);
        assert!(v.valid, "errors: {:?}", v.errors);
        assert_eq!(v.rows, 16);

        let _ = fs::remove_dir_all(&tmp);
        Ok(())
    }

    #[test]
    fn validate_catches_invalid_utf8_duplicate_header_bad_ts_formula_u2028_and_crlf()
    -> Result<(), String> {
        let tmp = create_private_temp_dir("kiln-decision-corrupt-test.")?;

        let bad_utf8 = tmp.join("bad_utf8.tsv");
        fs::write(&bad_utf8, [0xff, 0xfe, 0x00, b'x']).map_err(|e| e.to_string())?;
        assert!(!validate_tsv(&bad_utf8, false, None).valid);

        let corrupt = tmp.join("corrupt.tsv");
        fs::write(
            &corrupt,
            [
                HEADER_LINE,
                HEADER_LINE,
                "not-a-timestamp\tverify\tkeep\treason\tev\tok",
                "2026-12-06T00:00:00Z\tverify\t=cmd()\treason\tev\tok",
                "2026-12-06T00:00:01Z\tverify\tkeep\tline\u{2028}break\tev\tok",
            ]
            .join("\n")
                + "\n",
        )
        .map_err(|e| e.to_string())?;
        let summary = validate_tsv(&corrupt, false, None);
        assert!(!summary.valid);
        let joined = summary.errors.join("\n");
        assert!(joined.contains("duplicate header"));
        assert!(joined.contains("ISO8601 UTC"));
        assert!(joined.contains("unguarded formula"));
        assert!(joined.contains("forbidden line separator"));

        let crlf = tmp.join("crlf.tsv");
        fs::write(
            &crlf,
            b"ts\tphase\tdecision\twhy\tevidence\tresult\r\n2026-12-06T00:00:00Z\tverify\tkeep\treason\tev\tok\r\n",
        )
        .map_err(|e| e.to_string())?;
        let v_crlf = validate_tsv(&crlf, false, None);
        assert!(!v_crlf.valid);
        assert!(
            v_crlf
                .errors
                .join("\n")
                .contains("forbidden line separator")
        );

        let _ = fs::remove_dir_all(&tmp);
        Ok(())
    }
}
