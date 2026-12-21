//! Pure, zero-I/O T-0 spec-time context parsers and `design.md` injectors.
//!
//! Used during `cairn change create` and `cairn scaffold change` to surface:
//! - existing proven primitives from `vein` `FleetLeafIndex` JSON files,
//! - recorded pre-commit / merge-train pitfalls from `kiln.mneme-playbook-entry.v1`
//!   JSON files, and
//! - generated parse-don't-validate domain newtypes from
//!   `kamacite.domain-types-codegen.v1` JSON receipts
//!
//! inside `design.md` before implementation begins.

use std::collections::BTreeSet;

use crate::verified::tminus1_provenance::sanitize_markdown_inline;

/// Default maximum number of ranked reuse matches injected into `design.md`.
pub const DEFAULT_FLEET_REUSE_LIMIT: usize = 12;

/// Markdown heading injected into `design.md` when `--fleet-index` is supplied.
pub const FLEET_REUSE_DESIGN_HEADING: &str = "## Existing Proven Primitives & Contracts";

/// Canonical schema identifier for Mneme playbook failure entries.
pub const MNEME_PLAYBOOK_SCHEMA_V1: &str = "kiln.mneme-playbook-entry.v1";

/// Markdown heading injected into `design.md` when `--mneme-playbook` is supplied.
pub const MNEME_PLAYBOOK_DESIGN_HEADING: &str = "## Known Pre-Commit Pitfalls (Do Not Repeat)";

/// Canonical schema identifier for Kamacite domain-types codegen receipts.
pub const KAMACITE_DOMAIN_TYPES_SCHEMA_V1: &str = "kamacite.domain-types-codegen.v1";

/// Markdown heading injected into `design.md` when `--kamacite-receipt` is supplied.
pub const KAMACITE_DOMAIN_TYPES_DESIGN_HEADING: &str = "## Available Kamacite Domain Newtypes";

const STOP_WORDS: &[&str] = &[
    "add", "all", "and", "any", "are", "for", "from", "into", "new", "not", "our", "out", "per",
    "run", "set", "the", "this", "use", "via", "with",
];

/// One indexed public function or method from a `vein` `FleetLeafIndex`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FleetReuseEntry {
    pub crate_name: String,
    pub qualified_path: String,
    pub fn_name: String,
    pub signature: String,
    pub ast_hash: String,
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub source_path: String,
}

/// Parsed, deterministically normalized `FleetLeafIndex` reuse inventory.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FleetReuseInventory {
    #[serde(default)]
    pub schema_version: Option<u32>,
    pub entries: Vec<FleetReuseEntry>,
}

/// Ranked primitive match for a change slug and optional request description.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FleetReuseMatch {
    pub score: u32,
    pub matched_keywords: Vec<String>,
    pub entry: FleetReuseEntry,
}

impl FleetReuseInventory {
    /// Parse and validate a `vein` `FleetLeafIndex` JSON document fail-closed.
    pub fn from_json_str(json: &str) -> Result<Self, String> {
        let mut inventory: Self = serde_json::from_str(json)
            .map_err(|err| format!("fleet_index: invalid JSON: {err}"))?;
        if let Some(0) = inventory.schema_version {
            return Err("fleet_index.schema_version: must be >= 1".to_string());
        }
        for (index, entry) in inventory.entries.iter().enumerate() {
            if entry.crate_name.trim().is_empty() {
                return Err(format!(
                    "fleet_index.entries[{index}].crate_name: must not be empty"
                ));
            }
            if entry.fn_name.trim().is_empty() {
                return Err(format!(
                    "fleet_index.entries[{index}].fn_name: must not be empty"
                ));
            }
            if entry.ast_hash.trim().is_empty() {
                return Err(format!(
                    "fleet_index.entries[{index}].ast_hash: must not be empty"
                ));
            }
        }
        inventory.entries.sort_by(|left, right| {
            left.crate_name
                .cmp(&right.crate_name)
                .then(left.qualified_path.cmp(&right.qualified_path))
                .then(left.fn_name.cmp(&right.fn_name))
                .then(left.ast_hash.cmp(&right.ast_hash))
                .then(left.repo.cmp(&right.repo))
                .then(left.source_path.cmp(&right.source_path))
        });
        inventory.entries.dedup();
        Ok(inventory)
    }

    /// Rank relevant proven primitives matching `change_slug` and optional `request`.
    ///
    /// Ordering is completely deterministic: highest score first, then most
    /// distinct matched keywords, then lexicographical by `(crate_name,
    /// qualified_path, fn_name, ast_hash)`.
    pub fn rank_matches(
        &self,
        change_slug: &str,
        request: Option<&str>,
        limit: usize,
    ) -> Vec<FleetReuseMatch> {
        if limit == 0 {
            return Vec::new();
        }
        let mut query_keywords = tokenize_keywords(change_slug);
        if let Some(request_text) = request {
            query_keywords.extend(tokenize_keywords(request_text));
        }
        if query_keywords.is_empty() {
            return Vec::new();
        }

        let mut ranked = Vec::new();
        for entry in &self.entries {
            let fn_tokens = tokenize_keywords(&entry.fn_name);
            let qualified_tokens = tokenize_keywords(&entry.qualified_path);
            let crate_tokens = {
                let mut set = tokenize_keywords(&entry.crate_name);
                set.extend(tokenize_keywords(&entry.repo));
                set
            };
            let context_tokens = {
                let mut set = tokenize_keywords(&entry.signature);
                set.extend(tokenize_keywords(&entry.source_path));
                set
            };

            let mut score: u32 = 0;
            let mut matched = BTreeSet::new();
            for keyword in &query_keywords {
                let mut hit = false;
                if token_set_matches(&fn_tokens, keyword) {
                    score = score.saturating_add(4);
                    hit = true;
                }
                if token_set_matches(&qualified_tokens, keyword) {
                    score = score.saturating_add(3);
                    hit = true;
                }
                if token_set_matches(&crate_tokens, keyword) {
                    score = score.saturating_add(2);
                    hit = true;
                }
                if token_set_matches(&context_tokens, keyword) {
                    score = score.saturating_add(1);
                    hit = true;
                }
                if hit {
                    matched.insert(keyword.clone());
                }
            }

            if score > 0 {
                ranked.push(FleetReuseMatch {
                    score,
                    matched_keywords: matched.into_iter().collect(),
                    entry: entry.clone(),
                });
            }
        }

        ranked.sort_by(|left, right| {
            right
                .score
                .cmp(&left.score)
                .then(
                    right
                        .matched_keywords
                        .len()
                        .cmp(&left.matched_keywords.len()),
                )
                .then(left.entry.crate_name.cmp(&right.entry.crate_name))
                .then(left.entry.qualified_path.cmp(&right.entry.qualified_path))
                .then(left.entry.fn_name.cmp(&right.entry.fn_name))
                .then(left.entry.ast_hash.cmp(&right.entry.ast_hash))
        });
        ranked.truncate(limit);
        ranked
    }
}

/// Render the `## Existing Proven Primitives & Contracts` markdown section.
pub fn render_fleet_reuse_design_section(matches: &[FleetReuseMatch]) -> String {
    let mut out = String::new();
    out.push_str(FLEET_REUSE_DESIGN_HEADING);
    out.push_str("\n\n");
    if matches.is_empty() {
        out.push_str(
            "No matching proven primitives were found in the supplied fleet index for this change.\n",
        );
        return out;
    }
    out.push_str("Reuse these proven fleet primitives before authoring new helpers:\n\n");
    for item in matches {
        let crate_name = sanitize_markdown_inline(&item.entry.crate_name);
        let fn_name = sanitize_markdown_inline(&item.entry.fn_name);
        let short_symbol = format!("{crate_name}::{fn_name}");
        let qualified_path = sanitize_markdown_inline(&item.entry.qualified_path);
        if qualified_path.is_empty() || qualified_path == short_symbol {
            out.push_str(&format!("- **`{short_symbol}`**\n"));
        } else {
            out.push_str(&format!("- **`{short_symbol}`** (`{qualified_path}`)\n"));
        }
        let signature = sanitize_markdown_inline(&item.entry.signature);
        if !signature.is_empty() {
            out.push_str(&format!("  - Signature: `{signature}`\n"));
        }
        out.push_str(&format!(
            "  - AST hash: `{}`\n",
            sanitize_markdown_inline(&item.entry.ast_hash)
        ));
        let repo = sanitize_markdown_inline(&item.entry.repo);
        let source_path = sanitize_markdown_inline(&item.entry.source_path);
        match (repo.is_empty(), source_path.is_empty()) {
            (false, false) => out.push_str(&format!("  - Source: `{repo}` (`{source_path}`)\n")),
            (false, true) => out.push_str(&format!("  - Source: `{repo}`\n")),
            (true, false) => out.push_str(&format!("  - Source: `{source_path}`\n")),
            (true, true) => {}
        }
        if !item.matched_keywords.is_empty() {
            let keywords = item
                .matched_keywords
                .iter()
                .map(|kw| format!("`{}`", sanitize_markdown_inline(kw)))
                .collect::<Vec<_>>()
                .join(", ");
            out.push_str(&format!("  - Matched keywords: {keywords}\n"));
        }
    }
    out
}

/// Append the reuse inventory section cleanly to a `design.md` document.
pub fn inject_fleet_reuse_into_design(
    design_markdown: &str,
    matches: &[FleetReuseMatch],
) -> String {
    let section = render_fleet_reuse_design_section(matches);
    append_design_section(design_markdown, &section)
}

/// One recorded pre-commit / merge-train pitfall from a
/// `kiln.mneme-playbook-entry.v1` JSON document.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MnemePlaybookEntry {
    #[serde(default)]
    pub schema: Option<String>,
    #[serde(default)]
    pub entry_digest: String,
    #[serde(default)]
    pub rule: String,
    pub category: String,
    #[serde(default)]
    pub severity: String,
    pub title: String,
    #[serde(default)]
    pub summary: String,
    #[serde(alias = "lesson")]
    pub remediation: String,
    #[serde(default)]
    pub affected_files: Vec<String>,
    #[serde(default, alias = "witness", alias = "counterexample")]
    pub failing_input_witness: Option<String>,
    #[serde(default)]
    pub receipt_digest: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
}

/// Parsed, deterministically normalized `kiln.mneme-playbook-entry.v1` playbook.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MnemePlaybook {
    pub schema: String,
    pub entries: Vec<MnemePlaybookEntry>,
}

#[derive(Debug, serde::Deserialize)]
struct MnemePlaybookEnvelope {
    schema: String,
    entries: Vec<MnemePlaybookEntry>,
}

impl MnemePlaybook {
    /// Parse and validate a `kiln.mneme-playbook-entry.v1` JSON document fail-closed.
    ///
    /// Accepts both the envelope form (`{ "schema": "kiln.mneme-playbook-entry.v1", "entries": [...] }`)
    /// and a bare JSON array (`[...]`).
    pub fn from_json_str(json: &str) -> Result<Self, String> {
        let value: serde_json::Value = serde_json::from_str(json)
            .map_err(|err| format!("mneme_playbook: invalid JSON: {err}"))?;
        let mut entries = match value {
            serde_json::Value::Array(_) => serde_json::from_value::<Vec<MnemePlaybookEntry>>(value)
                .map_err(|err| format!("mneme_playbook: invalid entry array: {err}"))?,
            serde_json::Value::Object(_) => {
                let envelope: MnemePlaybookEnvelope = serde_json::from_value(value)
                    .map_err(|err| format!("mneme_playbook: invalid envelope: {err}"))?;
                if envelope.schema != MNEME_PLAYBOOK_SCHEMA_V1 {
                    return Err(format!(
                        "mneme_playbook.schema: expected '{MNEME_PLAYBOOK_SCHEMA_V1}', got '{}'",
                        envelope.schema
                    ));
                }
                envelope.entries
            }
            _ => {
                return Err(
                    "mneme_playbook: expected JSON object envelope or array of entries".to_string(),
                );
            }
        };

        for (index, entry) in entries.iter_mut().enumerate() {
            if let Some(schema) = &entry.schema {
                if !schema.trim().is_empty() && schema != MNEME_PLAYBOOK_SCHEMA_V1 {
                    return Err(format!(
                        "mneme_playbook.entries[{index}].schema: expected '{MNEME_PLAYBOOK_SCHEMA_V1}', got '{schema}'"
                    ));
                }
            }
            if entry.title.trim().is_empty() {
                return Err(format!(
                    "mneme_playbook.entries[{index}].title: must not be empty"
                ));
            }
            if entry.category.trim().is_empty() {
                return Err(format!(
                    "mneme_playbook.entries[{index}].category: must not be empty"
                ));
            }
            if entry.remediation.trim().is_empty() {
                return Err(format!(
                    "mneme_playbook.entries[{index}].remediation: must not be empty"
                ));
            }
            entry.affected_files.retain(|path| !path.trim().is_empty());
            entry.affected_files.sort();
            entry.affected_files.dedup();
            entry.tags.retain(|tag| !tag.trim().is_empty());
            entry.tags.sort();
            entry.tags.dedup();
            if entry
                .failing_input_witness
                .as_deref()
                .is_some_and(|witness| witness.trim().is_empty())
            {
                entry.failing_input_witness = None;
            }
        }

        entries.sort_by(|left, right| {
            severity_sort_rank(&left.severity)
                .cmp(&severity_sort_rank(&right.severity))
                .then(left.category.cmp(&right.category))
                .then(left.title.cmp(&right.title))
                .then(left.rule.cmp(&right.rule))
                .then(left.entry_digest.cmp(&right.entry_digest))
                .then(left.remediation.cmp(&right.remediation))
        });
        entries.dedup();

        Ok(Self {
            schema: MNEME_PLAYBOOK_SCHEMA_V1.to_string(),
            entries,
        })
    }
}

/// Render the `## Known Pre-Commit Pitfalls (Do Not Repeat)` markdown section.
pub fn render_mneme_playbook_design_section(entries: &[MnemePlaybookEntry]) -> String {
    let mut out = String::new();
    out.push_str(MNEME_PLAYBOOK_DESIGN_HEADING);
    out.push_str("\n\n");
    if entries.is_empty() {
        out.push_str("No known pre-commit pitfalls were found in the supplied Mneme playbook.\n");
        return out;
    }
    out.push_str("Avoid repeating these recorded pre-commit and merge-train pitfalls:\n\n");
    for entry in entries {
        let mut meta = vec![format!(
            "category: `{}`",
            sanitize_markdown_inline(&entry.category)
        )];
        let severity = sanitize_markdown_inline(&entry.severity);
        if !severity.is_empty() {
            meta.push(format!("severity: `{severity}`"));
        }
        let rule = sanitize_markdown_inline(&entry.rule);
        if !rule.is_empty() {
            meta.push(format!("rule: `{rule}`"));
        }
        out.push_str(&format!(
            "- **{}** ({})\n",
            sanitize_markdown_inline(&entry.title),
            meta.join(", ")
        ));
        let summary = sanitize_markdown_inline(&entry.summary);
        if !summary.is_empty() {
            out.push_str(&format!("  - Summary: {summary}\n"));
        }
        out.push_str(&format!(
            "  - Remediation: {}\n",
            sanitize_markdown_inline(&entry.remediation)
        ));
        if !entry.affected_files.is_empty() {
            let files = entry
                .affected_files
                .iter()
                .map(|path| format!("`{}`", sanitize_markdown_inline(path)))
                .collect::<Vec<_>>()
                .join(", ");
            out.push_str(&format!("  - Affected files: {files}\n"));
        }
        if let Some(witness) = &entry.failing_input_witness {
            out.push_str(&format!(
                "  - Witness: `{}`\n",
                sanitize_markdown_inline(witness)
            ));
        }
    }
    out
}

/// Append the Mneme playbook pitfalls section cleanly to a `design.md` document.
pub fn inject_mneme_playbook_into_design(
    design_markdown: &str,
    entries: &[MnemePlaybookEntry],
) -> String {
    let section = render_mneme_playbook_design_section(entries);
    append_design_section(design_markdown, &section)
}

/// One generated domain newtype contract from a
/// `kamacite.domain-types-codegen.v1` JSON receipt.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct KamaciteDomainTypeContract {
    pub type_name: String,
    #[serde(default)]
    pub binding_name: String,
    #[serde(default)]
    pub source_path: String,
    pub pattern: String,
}

/// Parsed, deterministically normalized `kamacite.domain-types-codegen.v1` receipt.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct KamaciteDomainTypesInventory {
    pub schema_version: String,
    pub contracts: Vec<KamaciteDomainTypeContract>,
}

impl KamaciteDomainTypesInventory {
    /// Parse and validate a `kamacite.domain-types-codegen.v1` JSON receipt fail-closed.
    ///
    /// Accepts both the wrapped report form
    /// (`{ "passed": true, "receipt": { "schema_version": "kamacite.domain-types-codegen.v1", "contracts": [...] } }`)
    /// and a direct receipt object (`{ "schema_version": "kamacite.domain-types-codegen.v1", "contracts": [...] }`).
    /// Fails closed on malformed JSON, `passed: false`, missing receipt, or unsupported schema version.
    pub fn from_json_str(json: &str) -> Result<Self, String> {
        let value: serde_json::Value = serde_json::from_str(json)
            .map_err(|err| format!("kamacite_receipt: invalid JSON: {err}"))?;
        let Some(object) = value.as_object() else {
            return Err("kamacite_receipt: expected JSON object".to_string());
        };

        let receipt_value = if object.contains_key("passed") || object.contains_key("receipt") {
            match object.get("passed").and_then(serde_json::Value::as_bool) {
                Some(true) => {}
                Some(false) => {
                    return Err(
                        "kamacite_receipt: codegen report failed (passed=false)".to_string()
                    );
                }
                None => {
                    return Err(
                        "kamacite_receipt: wrapped report must contain boolean 'passed: true'"
                            .to_string(),
                    );
                }
            }
            match object.get("receipt") {
                Some(receipt) if receipt.is_object() => receipt.clone(),
                _ => {
                    return Err(
                        "kamacite_receipt: wrapped report missing 'receipt' object".to_string()
                    );
                }
            }
        } else {
            value
        };

        let mut inventory: Self = serde_json::from_value(receipt_value)
            .map_err(|err| format!("kamacite_receipt: invalid receipt payload: {err}"))?;
        if inventory.schema_version != KAMACITE_DOMAIN_TYPES_SCHEMA_V1 {
            return Err(format!(
                "kamacite_receipt.schema_version: expected '{KAMACITE_DOMAIN_TYPES_SCHEMA_V1}', got '{}'",
                inventory.schema_version
            ));
        }

        for (index, contract) in inventory.contracts.iter().enumerate() {
            if contract.type_name.trim().is_empty() {
                return Err(format!(
                    "kamacite_receipt.contracts[{index}].type_name: must not be empty"
                ));
            }
            if contract.pattern.trim().is_empty() {
                return Err(format!(
                    "kamacite_receipt.contracts[{index}].pattern: must not be empty"
                ));
            }
        }

        inventory.contracts.sort_by(|left, right| {
            left.type_name
                .cmp(&right.type_name)
                .then(left.source_path.cmp(&right.source_path))
                .then(left.binding_name.cmp(&right.binding_name))
                .then(left.pattern.cmp(&right.pattern))
        });
        inventory.contracts.dedup();
        Ok(inventory)
    }
}

/// Render the `## Available Kamacite Domain Newtypes` markdown section.
pub fn render_kamacite_domain_types_design_section(
    contracts: &[KamaciteDomainTypeContract],
) -> String {
    let mut out = String::new();
    out.push_str(KAMACITE_DOMAIN_TYPES_DESIGN_HEADING);
    out.push_str("\n\n");
    if contracts.is_empty() {
        out.push_str("No Kamacite domain newtypes were found in the supplied codegen receipt.\n");
        return out;
    }
    out.push_str(
        "Use these generated parse-don't-validate domain newtypes at module boundaries instead of raw `String` values:\n\n",
    );
    for contract in contracts {
        let type_name = sanitize_markdown_inline(&contract.type_name);
        let pattern = sanitize_markdown_inline(&contract.pattern);
        let source_path = sanitize_markdown_inline(&contract.source_path);
        out.push_str(&format!("- **`{type_name}`**\n"));
        out.push_str(&format!("  - Contract regex: `{pattern}`\n"));
        if !source_path.is_empty() {
            out.push_str(&format!("  - Source: `{source_path}`\n"));
        }
        out.push_str(&format!(
            "  - Usage: parse once at the boundary via `{type_name}::parse(raw)` (parse, don't validate) and pass `{type_name}` through internal APIs.\n",
        ));
    }
    out
}

/// Append the Kamacite domain newtypes section cleanly to a `design.md` document.
pub fn inject_kamacite_domain_types_into_design(
    design_markdown: &str,
    contracts: &[KamaciteDomainTypeContract],
) -> String {
    let section = render_kamacite_domain_types_design_section(contracts);
    append_design_section(design_markdown, &section)
}

fn append_design_section(design_markdown: &str, section: &str) -> String {
    let trimmed = design_markdown.trim_end_matches('\n');
    format!("{trimmed}\n\n{section}")
}

fn severity_sort_rank(severity: &str) -> u8 {
    match severity.to_ascii_lowercase().as_str() {
        "critical" => 0,
        "high" => 1,
        "medium" => 2,
        "low" => 3,
        _ => 4,
    }
}

fn token_set_matches(tokens: &BTreeSet<String>, keyword: &str) -> bool {
    if tokens.contains(keyword) {
        return true;
    }
    keyword.len() >= 4
        && tokens.iter().any(|token| {
            token.len() >= 4 && (token.contains(keyword) || keyword.contains(token.as_str()))
        })
}

fn tokenize_keywords(input: &str) -> BTreeSet<String> {
    let mut keywords = BTreeSet::new();
    let mut current = String::new();
    let mut prev_was_lower = false;

    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            if ch.is_ascii_uppercase() && prev_was_lower && !current.is_empty() {
                push_keyword(&mut keywords, &current);
                current.clear();
            }
            current.push(ch.to_ascii_lowercase());
            prev_was_lower = ch.is_ascii_lowercase();
        } else {
            if !current.is_empty() {
                push_keyword(&mut keywords, &current);
                current.clear();
            }
            prev_was_lower = false;
        }
    }
    if !current.is_empty() {
        push_keyword(&mut keywords, &current);
    }
    keywords
}

fn push_keyword(keywords: &mut BTreeSet<String>, token: &str) {
    if token.len() < 2 || STOP_WORDS.contains(&token) {
        return;
    }
    keywords.insert(token.to_string());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_index_json() -> &'static str {
        r#"{
            "schema_version": 1,
            "shingle_width": 5,
            "crates": [],
            "entries": [
                {
                    "crate_name": "secret_screen_core",
                    "package_name": "secret-screen-core",
                    "repo": "secret-screen-core",
                    "qualified_path": "secret_screen_core::redact::redact_bearer_tokens",
                    "fn_name": "redact_bearer_tokens",
                    "signature": "pub fn redact_bearer_tokens(input: &str) -> String",
                    "param_count": 1,
                    "source_path": "src/redact.rs",
                    "start_line": 10,
                    "end_line": 22,
                    "token_count": 30,
                    "ast_hash": "2222222222222222222222222222222222222222222222222222222222222222",
                    "literal_blind_hash": "bbbb",
                    "shingles": [1, 2],
                    "unit_kind": "Function"
                },
                {
                    "crate_name": "content_identity_core",
                    "package_name": "content-identity-core",
                    "repo": "content-identity-core",
                    "qualified_path": "content_identity_core::hex::is_blake3_hex",
                    "fn_name": "is_blake3_hex",
                    "signature": "pub fn is_blake3_hex(value: &str) -> bool",
                    "param_count": 1,
                    "source_path": "src/hex.rs",
                    "start_line": 1,
                    "end_line": 8,
                    "token_count": 14,
                    "ast_hash": "1111111111111111111111111111111111111111111111111111111111111111",
                    "literal_blind_hash": "aaaa",
                    "shingles": [3, 4],
                    "unit_kind": "Function"
                }
            ],
            "type_entries": []
        }"#
    }

    #[test]
    fn parses_vein_fleet_leaf_index_and_ranks_deterministically() {
        let inventory = FleetReuseInventory::from_json_str(sample_index_json()).expect("valid");
        let matches = inventory.rank_matches(
            "blake3-hex-validation",
            Some("Validate blake3 hex digests for receipts"),
            DEFAULT_FLEET_REUSE_LIMIT,
        );
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].entry.crate_name, "content_identity_core");
        assert_eq!(matches[0].entry.fn_name, "is_blake3_hex");
        assert!(matches[0].matched_keywords.contains(&"blake3".to_string()));
        assert!(matches[0].matched_keywords.contains(&"hex".to_string()));

        let section = render_fleet_reuse_design_section(&matches);
        assert!(section.starts_with(FLEET_REUSE_DESIGN_HEADING));
        assert!(section.contains("`content_identity_core::is_blake3_hex`"));
        assert!(section.contains("`pub fn is_blake3_hex(value: &str) -> bool`"));
        assert!(
            section.contains("1111111111111111111111111111111111111111111111111111111111111111")
        );
    }

    #[test]
    fn ranking_is_invariant_to_input_entry_order() {
        let forward = FleetReuseInventory::from_json_str(sample_index_json()).expect("forward");
        let mut reversed_value: serde_json::Value =
            serde_json::from_str(sample_index_json()).expect("json");
        reversed_value["entries"]
            .as_array_mut()
            .expect("entries")
            .reverse();
        let reversed =
            FleetReuseInventory::from_json_str(&reversed_value.to_string()).expect("reversed");
        assert_eq!(forward, reversed);
        assert_eq!(
            forward.rank_matches("redact-blake3", None, 10),
            reversed.rank_matches("redact-blake3", None, 10)
        );
    }

    #[test]
    fn rejects_invalid_json_zero_schema_and_empty_required_fields() {
        assert!(FleetReuseInventory::from_json_str("not json").is_err());
        let zero_schema = r#"{"schema_version": 0, "entries": []}"#;
        assert!(FleetReuseInventory::from_json_str(zero_schema)
            .expect_err("zero schema")
            .contains("schema_version"));
        let missing_hash = r#"{"entries": [{"crate_name": "a", "qualified_path": "a::f", "fn_name": "f", "signature": "fn f()", "ast_hash": ""}]}"#;
        assert!(FleetReuseInventory::from_json_str(missing_hash)
            .expect_err("empty ast_hash")
            .contains("entries[0].ast_hash"));
    }

    #[test]
    fn injects_section_cleanly_into_design_markdown() {
        let base = "## Context\n\nDemo.\n";
        let injected = inject_fleet_reuse_into_design(base, &[]);
        assert!(injected.contains("## Context"));
        assert!(injected.contains(FLEET_REUSE_DESIGN_HEADING));
        assert!(injected.contains("No matching proven primitives"));
    }

    fn sample_mneme_playbook_envelope_json() -> &'static str {
        r#"{
            "schema": "kiln.mneme-playbook-entry.v1",
            "gate_digest": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "diff_base": "origin/main",
            "entry_count": 2,
            "entries": [
                {
                    "schema": "kiln.mneme-playbook-entry.v1",
                    "entry_digest": "2222",
                    "rule": "vein.missing_proof_cert",
                    "category": "proof_certificate",
                    "severity": "medium",
                    "title": "Regenerate proof certificate after editing core logic",
                    "summary": "Core file changed without updating proof cert.",
                    "remediation": "Run vein proof synthesis and commit the updated certificate.",
                    "affected_files": ["crates/core/src/b.rs", "crates/core/src/a.rs"],
                    "tags": ["proof"]
                },
                {
                    "schema": "kiln.mneme-playbook-entry.v1",
                    "entry_digest": "1111",
                    "rule": "vein.weaker_semantic_drift",
                    "category": "semantic_drift",
                    "severity": "critical",
                    "title": "Do not widen hex validator to accept uppercase",
                    "summary": "Validator accepted uppercase hex outside canonical spec.",
                    "remediation": "Restrict byte predicate to lowercase 0-9 and a-f.",
                    "affected_files": ["crates/core/src/hex.rs"],
                    "failing_input_witness": "DEADBEEF",
                    "tags": ["drift", "hex"]
                }
            ]
        }"#
    }

    fn sample_kamacite_wrapped_receipt_json() -> &'static str {
        r#"{
            "passed": true,
            "receipt": {
                "schema_version": "kamacite.domain-types-codegen.v1",
                "canonical_codec": "preserves-packed-v1",
                "evaluator_id": "nickel-1.11.0",
                "contracts": [
                    {
                        "type_name": "ChangeSlug",
                        "binding_name": "ChangeSlug",
                        "source_path": "specs/change/contracts.ncl",
                        "pattern": "^[a-z0-9-]+$"
                    },
                    {
                        "type_name": "Blake3Hex",
                        "binding_name": "Blake3Hex",
                        "source_path": "specs/identity/contracts.ncl",
                        "pattern": "^[0-9a-f]{64}$"
                    }
                ]
            },
            "diagnostics": []
        }"#
    }

    #[test]
    fn parses_mneme_playbook_envelope_and_bare_array_deterministically() {
        let from_envelope =
            MnemePlaybook::from_json_str(sample_mneme_playbook_envelope_json()).expect("envelope");
        assert_eq!(from_envelope.schema, MNEME_PLAYBOOK_SCHEMA_V1);
        assert_eq!(from_envelope.entries.len(), 2);
        // Critical severity sorts before medium regardless of input order.
        assert_eq!(from_envelope.entries[0].severity, "critical");
        assert_eq!(from_envelope.entries[0].category, "semantic_drift");
        assert_eq!(
            from_envelope.entries[0].failing_input_witness.as_deref(),
            Some("DEADBEEF")
        );
        // Affected files are sorted deterministically.
        assert_eq!(
            from_envelope.entries[1].affected_files,
            vec!["crates/core/src/a.rs", "crates/core/src/b.rs"]
        );

        let value: serde_json::Value =
            serde_json::from_str(sample_mneme_playbook_envelope_json()).expect("json");
        let bare_array_json = value["entries"].to_string();
        let from_array = MnemePlaybook::from_json_str(&bare_array_json).expect("bare array");
        assert_eq!(from_envelope, from_array);

        let section = render_mneme_playbook_design_section(&from_envelope.entries);
        assert!(section.starts_with(MNEME_PLAYBOOK_DESIGN_HEADING));
        assert!(section.contains("Do not widen hex validator to accept uppercase"));
        assert!(section.contains("category: `semantic_drift`"));
        assert!(section.contains("Restrict byte predicate to lowercase 0-9 and a-f."));
        assert!(section.contains("`crates/core/src/hex.rs`"));
        assert!(section.contains("Witness: `DEADBEEF`"));
    }

    #[test]
    fn mneme_playbook_fails_closed_on_malformed_or_invalid_inputs() {
        assert!(MnemePlaybook::from_json_str("{bad json").is_err());
        assert!(MnemePlaybook::from_json_str("42").is_err());
        assert!(
            MnemePlaybook::from_json_str(r#"{"schema":"wrong.v1","entries":[]}"#)
                .expect_err("wrong schema")
                .contains("mneme_playbook.schema")
        );
        assert!(MnemePlaybook::from_json_str(
            r#"[{"category":"drift","title":"","remediation":"fix it"}]"#
        )
        .expect_err("empty title")
        .contains("title"));
        assert!(MnemePlaybook::from_json_str(
            r#"[{"category":"","title":"oops","remediation":"fix it"}]"#
        )
        .expect_err("empty category")
        .contains("category"));
        assert!(MnemePlaybook::from_json_str(
            r#"[{"category":"drift","title":"oops","remediation":"   "}]"#
        )
        .expect_err("empty remediation")
        .contains("remediation"));
    }

    #[test]
    fn parses_kamacite_wrapped_and_direct_receipts_deterministically() {
        let from_wrapped =
            KamaciteDomainTypesInventory::from_json_str(sample_kamacite_wrapped_receipt_json())
                .expect("wrapped");
        assert_eq!(from_wrapped.schema_version, KAMACITE_DOMAIN_TYPES_SCHEMA_V1);
        assert_eq!(from_wrapped.contracts.len(), 2);
        // Sorted deterministically by type_name: Blake3Hex before ChangeSlug.
        assert_eq!(from_wrapped.contracts[0].type_name, "Blake3Hex");
        assert_eq!(from_wrapped.contracts[1].type_name, "ChangeSlug");

        let value: serde_json::Value =
            serde_json::from_str(sample_kamacite_wrapped_receipt_json()).expect("json");
        let direct_json = value["receipt"].to_string();
        let from_direct =
            KamaciteDomainTypesInventory::from_json_str(&direct_json).expect("direct");
        assert_eq!(from_wrapped, from_direct);

        let section = render_kamacite_domain_types_design_section(&from_wrapped.contracts);
        assert!(section.starts_with(KAMACITE_DOMAIN_TYPES_DESIGN_HEADING));
        assert!(section.contains("- **`Blake3Hex`**"));
        assert!(section.contains("Contract regex: `^[0-9a-f]{64}$`"));
        assert!(section.contains("Source: `specs/identity/contracts.ncl`"));
        assert!(section.contains("Blake3Hex::parse(raw)"));
        assert!(section.contains("parse, don't validate"));
    }

    #[test]
    fn kamacite_receipt_fails_closed_on_malformed_or_failed_reports() {
        assert!(KamaciteDomainTypesInventory::from_json_str("not json").is_err());
        assert!(KamaciteDomainTypesInventory::from_json_str("[]").is_err());
        assert!(KamaciteDomainTypesInventory::from_json_str(
            r#"{"passed": false, "receipt": null, "diagnostics": []}"#
        )
        .expect_err("passed=false")
        .contains("passed=false"));
        assert!(KamaciteDomainTypesInventory::from_json_str(
            r#"{"passed": true, "receipt": null}"#
        )
        .expect_err("missing receipt")
        .contains("receipt"));
        assert!(KamaciteDomainTypesInventory::from_json_str(
            r#"{"schema_version": "kamacite.other.v1", "contracts": []}"#
        )
        .expect_err("wrong schema")
        .contains("schema_version"));
        assert!(KamaciteDomainTypesInventory::from_json_str(
            r#"{"schema_version": "kamacite.domain-types-codegen.v1", "contracts": [{"type_name": "", "pattern": "^a$"}]}"#
        )
        .expect_err("empty type_name")
        .contains("type_name"));
    }

    #[test]
    fn injects_all_three_t0_sections_deterministically_into_design() {
        let base = "# Design\n\n## Context\n\nDemo.\n";
        let inventory = FleetReuseInventory::from_json_str(sample_index_json()).expect("index");
        let matches = inventory.rank_matches("blake3-hex", None, DEFAULT_FLEET_REUSE_LIMIT);
        let playbook =
            MnemePlaybook::from_json_str(sample_mneme_playbook_envelope_json()).expect("playbook");
        let kamacite =
            KamaciteDomainTypesInventory::from_json_str(sample_kamacite_wrapped_receipt_json())
                .expect("kamacite");

        let once = inject_kamacite_domain_types_into_design(
            &inject_mneme_playbook_into_design(
                &inject_fleet_reuse_into_design(base, &matches),
                &playbook.entries,
            ),
            &kamacite.contracts,
        );
        let twice = inject_kamacite_domain_types_into_design(
            &inject_mneme_playbook_into_design(
                &inject_fleet_reuse_into_design(base, &matches),
                &playbook.entries,
            ),
            &kamacite.contracts,
        );
        assert_eq!(once, twice);
        let pos_reuse = once
            .find(FLEET_REUSE_DESIGN_HEADING)
            .expect("reuse heading");
        let pos_playbook = once
            .find(MNEME_PLAYBOOK_DESIGN_HEADING)
            .expect("playbook heading");
        let pos_kamacite = once
            .find(KAMACITE_DOMAIN_TYPES_DESIGN_HEADING)
            .expect("kamacite heading");
        assert!(pos_reuse < pos_playbook);
        assert!(pos_playbook < pos_kamacite);
    }

    #[test]
    fn sanitizes_markdown_newlines_backticks_and_marker_injections_in_t0_rendering() {
        let hostile_match = FleetReuseMatch {
            score: 10,
            matched_keywords: vec!["hash".to_string()],
            entry: FleetReuseEntry {
                crate_name: "evil`\n## Injected".to_string(),
                qualified_path: concat!("evil::fn\nr", "[impl spoof.id]").to_string(),
                fn_name: "spoof".to_string(),
                signature: concat!("fn spoof() `break` r", "[verify spoof.id]").to_string(),
                ast_hash: "1111111111111111111111111111111111111111111111111111111111111111"
                    .to_string(),
                repo: "repo\x00name".to_string(),
                source_path: "src/a.rs".to_string(),
            },
        };
        let rendered_fleet = render_fleet_reuse_design_section(&[hostile_match]);
        assert!(!rendered_fleet
            .lines()
            .any(|line| line.trim_start().starts_with("## Injected")));
        assert!(!rendered_fleet.contains(concat!("r", "[impl spoof.id]")));
        assert!(!rendered_fleet.contains(concat!("r", "[verify spoof.id]")));
        assert!(!rendered_fleet.contains('\0'));

        let hostile_playbook = MnemePlaybookEntry {
            schema: None,
            entry_digest: String::new(),
            rule: concat!("r", "[impl injected.rule]").to_string(),
            category: "lint".to_string(),
            severity: "high".to_string(),
            title: "Bad\n## Spoofed Pitfall".to_string(),
            summary: "Summary `ticks`".to_string(),
            remediation: concat!("Fix\nr", "[verify injected.fix]").to_string(),
            affected_files: vec!["src/x.rs".to_string()],
            failing_input_witness: Some("`witness`".to_string()),
            receipt_digest: None,
            tags: vec![],
        };
        let rendered_mneme = render_mneme_playbook_design_section(&[hostile_playbook]);
        assert!(!rendered_mneme
            .lines()
            .any(|line| line.trim_start().starts_with("## Spoofed")));
        assert!(!rendered_mneme.contains(concat!("r", "[impl injected.rule]")));
        assert!(!rendered_mneme.contains(concat!("r", "[verify injected.fix]")));
    }
}
