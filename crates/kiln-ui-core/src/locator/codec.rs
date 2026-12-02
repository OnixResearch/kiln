//! Validation and parsing for `BufferUri` and browser query strings.

use alloc::string::ToString;

fn require_segment(
    value: &str,
    field: &'static str,
    allow_slash: bool,
) -> Result<(), super::UriError> {
    if value.is_empty() {
        return Err(super::UriError::MissingField(field));
    }
    super::validate_segment(value, allow_slash)
}

impl super::BufferUri {
    /// Validate that all fields of this URI obey Kiln exact-identity and bounding rules.
    pub fn validate(&self) -> Result<(), super::UriError> {
        match self {
            Self::Triage
            | Self::Fleet
            | Self::Claims
            | Self::Attempts
            | Self::Runs
            | Self::Repos => Ok(()),
            Self::CairnIndex { repo } | Self::Queue { repo } => {
                if !repo.is_empty() {
                    super::validate_segment(repo, true)?;
                }
                Ok(())
            }
            Self::SwarmBoard { board } => require_segment(board, "board", false),
            Self::HerdrPane { machine, pane_id } => {
                require_segment(machine, "machine", false)?;
                require_segment(pane_id, "pane_id", false)
            }
            Self::Attempt { id } | Self::CiRun { id } | Self::Decision { id } => {
                if !super::is_valid_blake3_hex(id) {
                    return Err(super::UriError::InvalidBlake3);
                }
                Ok(())
            }
            Self::Claim { id, fence } => {
                if !super::is_valid_blake3_hex(id) {
                    return Err(super::UriError::InvalidBlake3);
                }
                if *fence == 0 {
                    return Err(super::UriError::InvalidFence);
                }
                Ok(())
            }
            Self::CairnChange { repo, change } => {
                require_segment(repo, "repo", true)?;
                require_segment(change, "change", false)
            }
            Self::JjChange {
                repo,
                change_id,
                rev,
            } => {
                require_segment(repo, "repo", true)?;
                require_segment(change_id, "change_id", false)?;
                require_segment(rev, "rev", false)
            }
            Self::Machine { name } => require_segment(name, "name", false),
        }
    }

    /// Parse a canonical `kiln://` URI string with strict fail-closed validation.
    pub fn parse_uri(input: &str) -> Result<Self, super::UriError> {
        if input.len() > super::MAX_QUERY_BYTES {
            return Err(super::UriError::TooLong);
        }
        let rest = input
            .strip_prefix("kiln://")
            .ok_or(super::UriError::UnknownSchemeOrKind)?;
        let (head, tail) = match rest.split_once('/') {
            Some((h, t)) => (h, Some(t)),
            None => (rest, None),
        };
        let uri = parse_uri_parts(head, tail)?;
        uri.validate()?;
        Ok(uri)
    }

    /// Restore `(Perspective, BufferUri)` from a browser query string (without leading `?`).
    pub fn from_query_string(query: &str) -> Result<(super::Perspective, Self), super::UriError> {
        let stripped = query.strip_prefix('?').unwrap_or(query);
        if stripped.len() > super::MAX_QUERY_BYTES {
            return Err(super::UriError::TooLong);
        }
        let mut perspective = super::Perspective::Cockpit;
        let mut buf: Option<Self> = None;
        for part in stripped.split('&') {
            if part.is_empty() {
                continue;
            }
            let Some((k, v)) = part.split_once('=') else {
                continue;
            };
            match k {
                "p" => {
                    perspective = super::Perspective::from_slug(v)
                        .ok_or(super::UriError::UnknownSchemeOrKind)?;
                }
                "buf" => {
                    buf = Some(Self::parse_uri(v)?);
                }
                _ => {}
            }
        }
        let resolved = buf.unwrap_or_else(|| perspective.default_buffer());
        Ok((perspective, resolved))
    }
}

fn parse_uri_parts(head: &str, tail: Option<&str>) -> Result<super::BufferUri, super::UriError> {
    match (head, tail) {
        ("triage", None) => Ok(super::BufferUri::Triage),
        ("fleet", None) => Ok(super::BufferUri::Fleet),
        ("claims", None) => Ok(super::BufferUri::Claims),
        ("attempts", None) => Ok(super::BufferUri::Attempts),
        ("runs", None) => Ok(super::BufferUri::Runs),
        ("repos", None) => Ok(super::BufferUri::Repos),
        ("cairn", None) => Ok(super::BufferUri::CairnIndex {
            repo: alloc::string::String::new(),
        }),
        ("cairn", Some(repo)) => Ok(super::BufferUri::CairnIndex {
            repo: repo.to_string(),
        }),
        ("queue", None) => Ok(super::BufferUri::Queue {
            repo: alloc::string::String::new(),
        }),
        ("queue", Some(repo)) => Ok(super::BufferUri::Queue {
            repo: repo.to_string(),
        }),
        ("swarm", Some(board)) => Ok(super::BufferUri::SwarmBoard {
            board: board.to_string(),
        }),
        ("pane", Some(rest)) => {
            let (machine, pane_id) = rest
                .split_once('/')
                .ok_or(super::UriError::MissingField("pane_id"))?;
            Ok(super::BufferUri::HerdrPane {
                machine: machine.to_string(),
                pane_id: pane_id.to_string(),
            })
        }
        ("attempt", Some(id)) => Ok(super::BufferUri::Attempt { id: id.to_string() }),
        ("claim", Some(spec)) => parse_claim_uri(spec),
        ("cairn-change", Some(spec)) => parse_cairn_change_uri(spec),
        ("jj", Some(spec)) => parse_jj_uri(spec),
        ("run", Some(id)) => Ok(super::BufferUri::CiRun { id: id.to_string() }),
        ("decision", Some(id)) => Ok(super::BufferUri::Decision { id: id.to_string() }),
        ("machine", Some(name)) => Ok(super::BufferUri::Machine {
            name: name.to_string(),
        }),
        _ => Err(super::UriError::UnknownSchemeOrKind),
    }
}

fn parse_claim_uri(spec: &str) -> Result<super::BufferUri, super::UriError> {
    let (id, fence_str) = spec
        .split_once('@')
        .ok_or(super::UriError::MissingField("fence"))?;
    let fence = fence_str
        .parse::<u64>()
        .map_err(|_| super::UriError::InvalidFence)?;
    Ok(super::BufferUri::Claim {
        id: id.to_string(),
        fence,
    })
}

fn parse_cairn_change_uri(spec: &str) -> Result<super::BufferUri, super::UriError> {
    let (repo, change) = spec
        .rsplit_once('/')
        .ok_or(super::UriError::MissingField("change"))?;
    Ok(super::BufferUri::CairnChange {
        repo: repo.to_string(),
        change: change.to_string(),
    })
}

fn parse_jj_uri(spec: &str) -> Result<super::BufferUri, super::UriError> {
    let (left, rev) = spec
        .rsplit_once('@')
        .ok_or(super::UriError::MissingField("rev"))?;
    let (repo, change_id) = left
        .rsplit_once('/')
        .ok_or(super::UriError::MissingField("change_id"))?;
    Ok(super::BufferUri::JjChange {
        repo: repo.to_string(),
        change_id: change_id.to_string(),
        rev: rev.to_string(),
    })
}
