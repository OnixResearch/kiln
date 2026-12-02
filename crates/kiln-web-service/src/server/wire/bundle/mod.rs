pub(crate) mod gzip;
mod specs;
mod tables;

const STATIC_CACHE_CONTROL: &str = "private, no-cache";
const MAX_ACCEPT_ENCODING_BYTES: usize = 512;
const MAX_ACCEPT_ENCODING_ITEMS: usize = 16;
const MAX_IF_NONE_MATCH_BYTES: usize = 1024;
const MAX_IF_NONE_MATCH_ITEMS: usize = 16;
const ETAG_HEX_PREFIX: usize = 24;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Encoding {
    Identity,
    Gzip,
}

struct Entry {
    content_type: &'static str,
    raw: &'static [u8],
    etag_identity: String,
    gzip: Vec<u8>,
    etag_gzip: String,
}

static TABLE: std::sync::OnceLock<std::collections::BTreeMap<&'static str, Entry>> =
    std::sync::OnceLock::new();

fn build_table() -> std::collections::BTreeMap<&'static str, Entry> {
    let mut map = std::collections::BTreeMap::new();
    let all = specs::part_one()
        .into_iter()
        .chain(specs::part_two())
        .chain(specs::part_three())
        .chain(specs::part_four());
    for (path, content_type, raw) in all.take(specs::MAX_ASSET_SPECS) {
        if map.len() >= specs::MAX_ASSET_SPECS {
            break;
        }
        let digest = blake3::hash(raw).to_hex();
        let prefix = &digest.as_str()[..ETAG_HEX_PREFIX];
        let etag_identity = format!("\"{prefix}\"");
        let etag_gzip = format!("\"{prefix}-gzip\"");
        let compressed = gzip::encode(raw);
        map.insert(
            path,
            Entry {
                content_type,
                raw,
                etag_identity,
                gzip: compressed,
                etag_gzip,
            },
        );
    }
    map
}

fn table() -> &'static std::collections::BTreeMap<&'static str, Entry> {
    TABLE.get_or_init(build_table)
}

fn valid_coding_token(token: &str) -> bool {
    !token.is_empty()
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'*'))
}

fn parse_qvalue(raw: &str) -> Option<u16> {
    let value = raw.trim();
    if value == "1" {
        return Some(1000);
    }
    if let Some(frac) = value.strip_prefix("1.") {
        if frac.is_empty() || frac.len() > 3 || !frac.bytes().all(|b| b == b'0') {
            return None;
        }
        return Some(1000);
    }
    if value == "0" {
        return Some(0);
    }
    if let Some(frac) = value.strip_prefix("0.") {
        if frac.is_empty() || frac.len() > 3 || !frac.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let mut scaled = frac.parse::<u16>().ok()?;
        for _ in 0..(3 - frac.len()) {
            scaled *= 10;
        }
        return Some(scaled);
    }
    None
}

fn parse_encoding_item(trimmed: &str) -> Option<(String, u16)> {
    let mut segments = trimmed.split(';');
    let coding = segments.next().unwrap_or("").trim().to_ascii_lowercase();
    if !valid_coding_token(&coding) {
        return None;
    }
    let mut q = 1000_u16;
    let mut has_seen_q = false;
    let mut is_param_ok = true;
    for param in segments {
        let param = param.trim();
        let Some((k, v)) = param.split_once('=') else {
            is_param_ok = false;
            break;
        };
        if !k.trim().eq_ignore_ascii_case("q") || has_seen_q {
            is_param_ok = false;
            break;
        }
        let Some(parsed_q) = parse_qvalue(v) else {
            is_param_ok = false;
            break;
        };
        q = parsed_q;
        has_seen_q = true;
    }
    if !is_param_ok {
        return None;
    }
    Some((coding, q))
}

/// Pure Accept-Encoding negotiation; malformed headers gracefully fall back to Identity.
pub(crate) fn negotiate_encoding(header: Option<&str>) -> Encoding {
    let Some(raw) = header else {
        return Encoding::Identity;
    };
    if raw.len() > MAX_ACCEPT_ENCODING_BYTES || raw.chars().any(char::is_control) {
        return Encoding::Identity;
    }
    let mut gzip_q: Option<u16> = None;
    let mut star_q: Option<u16> = None;
    let mut identity_q: Option<u16> = None;
    let mut items = 0usize;
    for part in raw.split(',') {
        items += 1;
        if items > MAX_ACCEPT_ENCODING_ITEMS {
            return Encoding::Identity;
        }
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((coding, q)) = parse_encoding_item(trimmed) else {
            continue;
        };
        match coding.as_str() {
            "gzip" | "x-gzip" => gzip_q = Some(gzip_q.map_or(q, |prev| prev.max(q))),
            "identity" => identity_q = Some(identity_q.map_or(q, |prev| prev.max(q))),
            "*" => star_q = Some(star_q.map_or(q, |prev| prev.max(q))),
            _ => {}
        }
    }
    let gzip_eff = gzip_q.or(star_q).unwrap_or(0);
    let identity_eff = identity_q.or(star_q).unwrap_or(1);
    if gzip_eff > 0 && gzip_eff >= identity_eff {
        Encoding::Gzip
    } else {
        Encoding::Identity
    }
}

/// Pure If-None-Match comparison against the selected representation's ETag.
pub(crate) fn matches_if_none_match(header: Option<&str>, etag: &str) -> bool {
    let Some(raw) = header else {
        return false;
    };
    if raw.len() > MAX_IF_NONE_MATCH_BYTES || raw.chars().any(char::is_control) {
        return false;
    }
    let trimmed = raw.trim();
    if trimmed == "*" {
        return true;
    }
    let target = etag.strip_prefix("W/").unwrap_or(etag);
    trimmed
        .split(',')
        .take(MAX_IF_NONE_MATCH_ITEMS)
        .map(str::trim)
        .any(|candidate| candidate.strip_prefix("W/").unwrap_or(candidate) == target)
}

pub(crate) fn serve(
    path: &str,
    accept_encoding: Option<&str>,
    if_none_match: Option<&str>,
) -> Option<crate::engine::ApiResponse> {
    let entry = table().get(path)?;
    let encoding = negotiate_encoding(accept_encoding);
    let etag = match encoding {
        Encoding::Gzip => &entry.etag_gzip,
        Encoding::Identity => &entry.etag_identity,
    };
    let mut headers = vec![
        ("ETag", etag.clone()),
        ("Cache-Control", STATIC_CACHE_CONTROL.to_owned()),
        ("Vary", "Accept-Encoding".to_owned()),
    ];
    if matches_if_none_match(if_none_match, etag) {
        return Some(crate::engine::ApiResponse {
            status: 304,
            content_type: entry.content_type,
            body: Vec::new(),
            download_name: None,
            headers,
        });
    }
    let body = match encoding {
        Encoding::Gzip => {
            headers.push(("Content-Encoding", "gzip".to_owned()));
            entry.gzip.clone()
        }
        Encoding::Identity => entry.raw.to_vec(),
    };
    Some(crate::engine::ApiResponse {
        status: 200,
        content_type: entry.content_type,
        body,
        download_name: None,
        headers,
    })
}
