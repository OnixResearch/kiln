//! Pure Mneme claim pre-flight briefing core.
//!
//! Given claimed repository units and read-only Mneme playbook and `no_go`
//! blocker entries supplied by a host shell, [`build_claim_preflight_brief`]
//! deterministically matches relevant playbooks and active blockers, enforces
//! strict output bounds, and binds the result with a domain-separated BLAKE3
//! digest.

use alloc::collections::BTreeSet;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use serde::{Deserialize, Serialize};

use crate::monorepo::{finish, update_field, update_usize};
use crate::types::ContentId;

/// Domain separation tag for deterministic claim pre-flight briefing digests.
pub const PREFLIGHT_BRIEF_DOMAIN: &str = "kiln.claim.mneme_preflight.v1";
/// Maximum number of matched playbooks included in one claim pre-flight brief.
pub const MAX_PREFLIGHT_PLAYBOOKS: usize = 8;
/// Maximum number of matched active `no_go` blockers included in one brief.
pub const MAX_PREFLIGHT_BLOCKERS: usize = 8;
/// Maximum number of normalized claim units preserved in one brief.
pub const MAX_PREFLIGHT_UNITS: usize = 64;

/// Read-only Mneme playbook summary eligible for claim pre-flight matching.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct MnemePlaybookHint {
    pub name: String,
    pub title: String,
    pub triggers: Vec<String>,
}

/// Active Mneme `no_go` blocker eligible for claim pre-flight warning.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct MnemeNoGoBlocker {
    pub target: String,
    pub reason: String,
    pub head_rev: Option<String>,
}

/// Deterministic, bounded claim pre-flight brief bound with a BLAKE3 digest.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ClaimPreflightBrief {
    pub claim_units: Vec<String>,
    pub playbooks: Vec<MnemePlaybookHint>,
    pub active_blockers: Vec<MnemeNoGoBlocker>,
    pub brief_digest: ContentId,
}

impl ClaimPreflightBrief {
    /// Returns `true` when neither playbooks nor active blockers matched.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.playbooks.is_empty() && self.active_blockers.is_empty()
    }
}

/// Normalizes a Kiln scope or unit string (e.g. `"OnixResearch/mneme Cargo.toml"`
/// or `"crates/kiln-ci-core"`) into a clean relative unit path.
#[must_use]
pub fn normalize_claim_unit(raw: &str) -> String {
    let trimmed = raw.trim();
    let unit = match trimmed.rsplit_once(' ') {
        Some((_, suffix)) if !suffix.is_empty() => suffix,
        Some(_) | None => trimmed,
    };
    let stripped = unit.trim_start_matches("./").trim_end_matches('/');
    if stripped.is_empty() {
        ".".to_string()
    } else {
        stripped.to_string()
    }
}

fn path_basename(unit: &str) -> &str {
    match unit.rsplit_once('/') {
        Some((_, base)) if !base.is_empty() => base,
        Some(_) | None => unit,
    }
}

fn unit_matches_trigger(unit: &str, trigger: &str) -> bool {
    let trig = trigger.trim();
    if trig.is_empty() {
        return false;
    }
    if trig == "*" || trig == "." || unit == "." {
        return true;
    }
    let candidate = trig
        .strip_prefix("file:")
        .or_else(|| trig.strip_prefix("unit:"))
        .or_else(|| trig.strip_prefix("path:"))
        .unwrap_or(trig)
        .trim_start_matches("./")
        .trim_end_matches('/');
    if candidate.is_empty() {
        return false;
    }
    let base = path_basename(unit);
    unit == candidate
        || base == candidate
        || unit.starts_with(candidate)
            && unit
                .as_bytes()
                .get(candidate.len())
                .is_some_and(|ch| *ch == b'/')
        || candidate.starts_with(unit)
            && candidate
                .as_bytes()
                .get(unit.len())
                .is_some_and(|ch| *ch == b'/')
}

fn unit_matches_blocker_target(unit: &str, target: &str) -> bool {
    let norm_target = normalize_claim_unit(target);
    if norm_target == "*" || norm_target == "." || unit == "." {
        return true;
    }
    unit_matches_trigger(unit, &norm_target)
}

fn compute_brief_digest(
    claim_units: &[String],
    playbooks: &[MnemePlaybookHint],
    active_blockers: &[MnemeNoGoBlocker],
) -> ContentId {
    let mut hasher = blake3::Hasher::new();
    update_field(&mut hasher, "domain", PREFLIGHT_BRIEF_DOMAIN.as_bytes());
    update_usize(&mut hasher, "claim_units_len", claim_units.len());
    for unit in claim_units {
        update_field(&mut hasher, "claim_unit", unit.as_bytes());
    }
    update_usize(&mut hasher, "playbooks_len", playbooks.len());
    for playbook in playbooks {
        update_field(&mut hasher, "playbook.name", playbook.name.as_bytes());
        update_field(&mut hasher, "playbook.title", playbook.title.as_bytes());
        update_usize(
            &mut hasher,
            "playbook.triggers_len",
            playbook.triggers.len(),
        );
        for trigger in &playbook.triggers {
            update_field(&mut hasher, "playbook.trigger", trigger.as_bytes());
        }
    }
    update_usize(&mut hasher, "blockers_len", active_blockers.len());
    for blocker in active_blockers {
        update_field(&mut hasher, "blocker.target", blocker.target.as_bytes());
        update_field(&mut hasher, "blocker.reason", blocker.reason.as_bytes());
        update_field(
            &mut hasher,
            "blocker.head_rev",
            blocker.head_rev.as_deref().unwrap_or("").as_bytes(),
        );
    }
    finish(hasher)
}

/// Deterministically matches Mneme playbooks and active `no_go` blockers
/// against the claimed units and binds the resulting brief with a BLAKE3 digest.
#[must_use]
pub fn build_claim_preflight_brief(
    raw_claim_units: &[String],
    candidate_playbooks: &[MnemePlaybookHint],
    candidate_blockers: &[MnemeNoGoBlocker],
) -> ClaimPreflightBrief {
    let mut unit_set = BTreeSet::new();
    for raw in raw_claim_units {
        if raw.trim().is_empty() {
            continue;
        }
        unit_set.insert(normalize_claim_unit(raw));
        if unit_set.len() >= MAX_PREFLIGHT_UNITS {
            break;
        }
    }
    let claim_units: Vec<String> = unit_set.into_iter().collect();

    let mut matched_playbooks = BTreeSet::new();
    for playbook in candidate_playbooks {
        if playbook.name.trim().is_empty() {
            continue;
        }
        let matches = claim_units.iter().any(|unit| {
            playbook
                .triggers
                .iter()
                .any(|trigger| unit_matches_trigger(unit, trigger))
        });
        if matches {
            let mut normalized = playbook.clone();
            normalized.triggers.sort();
            normalized.triggers.dedup();
            matched_playbooks.insert(normalized);
        }
    }
    let playbooks: Vec<MnemePlaybookHint> = matched_playbooks
        .into_iter()
        .take(MAX_PREFLIGHT_PLAYBOOKS)
        .collect();

    let mut matched_blockers = BTreeSet::new();
    for blocker in candidate_blockers {
        if blocker.target.trim().is_empty() || blocker.reason.trim().is_empty() {
            continue;
        }
        let matches = claim_units
            .iter()
            .any(|unit| unit_matches_blocker_target(unit, &blocker.target));
        if matches {
            matched_blockers.insert(blocker.clone());
        }
    }
    let active_blockers: Vec<MnemeNoGoBlocker> = matched_blockers
        .into_iter()
        .take(MAX_PREFLIGHT_BLOCKERS)
        .collect();

    let brief_digest = compute_brief_digest(&claim_units, &playbooks, &active_blockers);
    ClaimPreflightBrief {
        claim_units,
        playbooks,
        active_blockers,
        brief_digest,
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    #[test]
    fn matches_file_trigger_and_unit_blocker_deterministically() {
        let units = vec![
            "OnixResearch/mneme Cargo.toml".to_string(),
            "OnixResearch/mneme crates/mneme-cli".to_string(),
        ];
        let playbooks = vec![
            MnemePlaybookHint {
                name: "pin-core".to_string(),
                title: "Use just pin-core <rev>".to_string(),
                triggers: vec!["file:Cargo.toml".to_string(), "file:flake.nix".to_string()],
            },
            MnemePlaybookHint {
                name: "unrelated".to_string(),
                title: "Other".to_string(),
                triggers: vec!["file:dylint.toml".to_string()],
            },
        ];
        let blockers = vec![
            MnemeNoGoBlocker {
                target: "crates/mneme-cli".to_string(),
                reason: "daemon timeout regression".to_string(),
                head_rev: Some("5885c33e".to_string()),
            },
            MnemeNoGoBlocker {
                target: "crates/mneme-desktop".to_string(),
                reason: "unrelated desktop issue".to_string(),
                head_rev: None,
            },
        ];

        let brief = build_claim_preflight_brief(&units, &playbooks, &blockers);
        assert!(!brief.is_empty());
        assert_eq!(brief.claim_units, vec!["Cargo.toml", "crates/mneme-cli"]);
        assert_eq!(brief.playbooks.len(), 1);
        assert_eq!(
            brief.playbooks.first().map(|p| p.name.as_str()),
            Some("pin-core")
        );
        assert_eq!(brief.active_blockers.len(), 1);
        assert_eq!(
            brief.active_blockers.first().map(|b| b.target.as_str()),
            Some("crates/mneme-cli")
        );

        let units_rev = vec![
            "OnixResearch/mneme crates/mneme-cli".to_string(),
            "OnixResearch/mneme Cargo.toml".to_string(),
        ];
        let brief_rev = build_claim_preflight_brief(&units_rev, &playbooks, &blockers);
        assert_eq!(brief.brief_digest, brief_rev.brief_digest);
    }

    #[test]
    fn whole_repo_claim_matches_all_playbooks_and_respects_bounds() {
        let units = vec!["OnixResearch/kiln .".to_string()];
        let playbooks: Vec<MnemePlaybookHint> = (0..12)
            .map(|idx| MnemePlaybookHint {
                name: alloc::format!("pb-{idx:02}"),
                title: "Rule".to_string(),
                triggers: vec!["file:Cargo.toml".to_string()],
            })
            .collect();
        let blockers: Vec<MnemeNoGoBlocker> = (0..12)
            .map(|idx| MnemeNoGoBlocker {
                target: alloc::format!("crates/u-{idx:02}"),
                reason: "blocked".to_string(),
                head_rev: None,
            })
            .collect();

        let brief = build_claim_preflight_brief(&units, &playbooks, &blockers);
        assert_eq!(brief.playbooks.len(), MAX_PREFLIGHT_PLAYBOOKS);
        assert_eq!(brief.active_blockers.len(), MAX_PREFLIGHT_BLOCKERS);
    }
}
