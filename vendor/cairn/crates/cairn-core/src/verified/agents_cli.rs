//! Pure AGENTS-CLI 0.1 embedded guidance registry, admission, lookup, and diagnostics.
//!
//! No filesystem, environment, clock, process, or network access occurs here.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::evidence::{blake3_hex, canonical_json_hash};

pub const AGENTS_CLI_POLICY_SCHEMA_V1: &str = "cairn.agents-cli.policy.v1";
pub const AGENTS_CLI_CONVENTION_V1: &str = "agents-cli/0.1";
pub const AGENTS_CLI_PAGE_SCHEMA_V1: &str = "cairn.agents.page.v1";
pub const AGENTS_CLI_USAGE_LINE: &str =
    "cairn agents: usage: cairn agents [topic] [--format markdown|json]";
pub const INDEX_PAGE_NAME: &str = "index";

const MAX_TOPICS_CEILING: usize = 32;
const MIN_ORIENTATION_BYTES_FLOOR: usize = 1024;
const MAX_ORIENTATION_BYTES_CEILING: usize = 16384;
const MIN_PAGE_BYTES_FLOOR: usize = 1024;
const MAX_PAGE_BYTES_CEILING: usize = 16384;
const MIN_SUMMARY_BYTES_FLOOR: usize = 16;
const MAX_SUMMARY_BYTES_CEILING: usize = 256;
const MAX_SEES_ALSO_CEILING: usize = 8;
const MAX_EXAMPLES_CEILING: usize = 16;
const MIN_ECHO_BYTES_FLOOR: usize = 16;
const MAX_ECHO_BYTES_CEILING: usize = 256;
const MAX_TARGETS_CEILING: usize = 32;
const MIN_TARGET_BYTES_FLOOR: usize = 1024;
const MAX_TARGET_BYTES_CEILING: usize = 1_048_576;

const EXPECTED_NON_CLAIMS: [&str; 5] = [
    "Embedded pages convey operator judgment and command conventions; they grant no authority.",
    "Printing or reading a page does not show that an agent followed it.",
    "Pages do not satisfy or replace gates, readiness, reviews, evidence, sync, archive, or release checks.",
    "Pages describe the CLI version that embeds them, not project policy or installed workflows.",
    "A passing example oracle covers Cairn's maintained fixture, not another repository.",
];

/// Compile-time embedded AGENTS-CLI guidance pages.
pub const EMBEDDED_PAGES: &[(&str, &str)] = &[
    ("index.md", include_str!("../../agents/pages/index.md")),
    (
        "concepts.md",
        include_str!("../../agents/pages/concepts.md"),
    ),
    (
        "conventions.md",
        include_str!("../../agents/pages/conventions.md"),
    ),
    ("gate.md", include_str!("../../agents/pages/gate.md")),
    (
        "machine-mode.md",
        include_str!("../../agents/pages/machine-mode.md"),
    ),
    ("observe.md", include_str!("../../agents/pages/observe.md")),
    (
        "pitfalls.md",
        include_str!("../../agents/pages/pitfalls.md"),
    ),
    (
        "readiness.md",
        include_str!("../../agents/pages/readiness.md"),
    ),
    (
        "traceability.md",
        include_str!("../../agents/pages/traceability.md"),
    ),
    (
        "workflows.md",
        include_str!("../../agents/pages/workflows.md"),
    ),
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentsCliBounds {
    pub max_topics: usize,
    pub max_orientation_bytes: usize,
    pub max_page_bytes: usize,
    pub max_summary_bytes: usize,
    pub max_sees_also: usize,
    pub max_examples_per_page: usize,
    pub max_echo_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentsCliPointerPolicy {
    pub line: String,
    pub marker: String,
    pub candidates: Vec<String>,
    pub max_targets: usize,
    pub max_target_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentsCliPolicy {
    pub schema: String,
    pub convention: String,
    pub required_topics: Vec<String>,
    pub required_orientation_sections: Vec<String>,
    pub bounds: AgentsCliBounds,
    pub pointer: AgentsCliPointerPolicy,
    pub non_claims: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentsCliIssue {
    pub page: String,
    pub rule: String,
    pub message: String,
}

impl AgentsCliIssue {
    fn new(page: impl Into<String>, rule: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            page: page.into(),
            rule: rule.into(),
            message: message.into(),
        }
    }
}

impl AgentsCliPolicy {
    pub fn bundled() -> Result<Self, AgentsCliIssue> {
        let policy: Self = serde_json::from_str(include_str!(
            "../../../../cairn-policy/generated/agents-cli.json"
        ))
        .map_err(|err| {
            AgentsCliIssue::new(
                "policy",
                "policy.json",
                format!("failed to parse bundled agents-cli policy: {err}"),
            )
        })?;
        policy.admit()?;
        Ok(policy)
    }

    pub fn policy_hash(&self) -> String {
        let value = serde_json::to_value(self).unwrap_or(serde_json::Value::Null);
        canonical_json_hash(&value)
    }

    pub fn admit(&self) -> Result<(), AgentsCliIssue> {
        if self.schema != AGENTS_CLI_POLICY_SCHEMA_V1 {
            return Err(AgentsCliIssue::new(
                "policy",
                "policy.schema",
                format!("unsupported agents-cli policy schema: {}", self.schema),
            ));
        }
        if self.convention != AGENTS_CLI_CONVENTION_V1 {
            return Err(AgentsCliIssue::new(
                "policy",
                "policy.convention",
                format!("unsupported agents-cli convention: {}", self.convention),
            ));
        }
        if !self
            .non_claims
            .iter()
            .map(String::as_str)
            .eq(EXPECTED_NON_CLAIMS)
        {
            return Err(AgentsCliIssue::new(
                "policy",
                "policy.non_claims",
                "agents-cli policy non_claims do not match required contract",
            ));
        }
        let b = &self.bounds;
        if !(1..=MAX_TOPICS_CEILING).contains(&b.max_topics)
            || !(MIN_ORIENTATION_BYTES_FLOOR..=MAX_ORIENTATION_BYTES_CEILING)
                .contains(&b.max_orientation_bytes)
            || !(MIN_PAGE_BYTES_FLOOR..=MAX_PAGE_BYTES_CEILING).contains(&b.max_page_bytes)
            || !(MIN_SUMMARY_BYTES_FLOOR..=MAX_SUMMARY_BYTES_CEILING).contains(&b.max_summary_bytes)
            || b.max_sees_also > MAX_SEES_ALSO_CEILING
            || !(1..=MAX_EXAMPLES_CEILING).contains(&b.max_examples_per_page)
            || !(MIN_ECHO_BYTES_FLOOR..=MAX_ECHO_BYTES_CEILING).contains(&b.max_echo_bytes)
        {
            return Err(AgentsCliIssue::new(
                "policy",
                "policy.bounds",
                "agents-cli policy bounds lie outside implementation ceilings",
            ));
        }
        if self.pointer.line.is_empty()
            || self.pointer.marker.is_empty()
            || !self.pointer.line.contains(&self.pointer.marker)
            || !(1..=MAX_TARGETS_CEILING).contains(&self.pointer.max_targets)
            || !(MIN_TARGET_BYTES_FLOOR..=MAX_TARGET_BYTES_CEILING)
                .contains(&self.pointer.max_target_bytes)
        {
            return Err(AgentsCliIssue::new(
                "policy",
                "policy.pointer",
                "agents-cli policy pointer configuration is invalid",
            ));
        }
        for candidate in &self.pointer.candidates {
            if !super::agents_cli_pointer::is_safe_pointer_target_path(candidate) {
                return Err(AgentsCliIssue::new(
                    "policy",
                    "policy.pointer.candidates",
                    format!("unsafe pointer candidate path: {candidate}"),
                ));
            }
        }
        for topic in &self.required_topics {
            if !is_valid_topic_name(topic) || topic == INDEX_PAGE_NAME {
                return Err(AgentsCliIssue::new(
                    "policy",
                    "policy.required_topics",
                    format!("invalid required topic name: {topic}"),
                ));
            }
        }
        if self.required_orientation_sections.is_empty()
            || self
                .required_orientation_sections
                .iter()
                .any(String::is_empty)
        {
            return Err(AgentsCliIssue::new(
                "policy",
                "policy.required_orientation_sections",
                "required_orientation_sections must contain non-empty headings",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentsTopicEntry {
    pub name: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedPage {
    pub name: String,
    pub summary: String,
    pub sees_also: Vec<String>,
    pub since: String,
    pub markdown: String,
    pub page_blake3: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedRegistry {
    pub policy: AgentsCliPolicy,
    pub cli_version: String,
    pub orientation: AdmittedPage,
    pub topics: BTreeMap<String, AdmittedPage>,
    pub topic_index: Vec<AgentsTopicEntry>,
    pub registry_blake3: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentsPageValue {
    pub schema: String,
    pub convention: String,
    pub cli_version: String,
    pub topic: String,
    pub summary: String,
    pub since: String,
    pub sees_also: Vec<String>,
    pub topics: Vec<AgentsTopicEntry>,
    pub markdown: String,
    pub page_blake3: String,
    pub registry_blake3: String,
    pub non_claims: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentsTopicListValue {
    pub schema: String,
    pub convention: String,
    pub cli_version: String,
    pub topics: Vec<AgentsTopicEntry>,
    pub registry_blake3: String,
    pub non_claims: Vec<String>,
}

/// Admits the bundled policy and embedded compile-time pages for `cli_version`.
pub fn admit_embedded_registry(cli_version: &str) -> Result<AdmittedRegistry, Vec<AgentsCliIssue>> {
    let policy = AgentsCliPolicy::bundled().map_err(|issue| vec![issue])?;
    admit_registry(&policy, EMBEDDED_PAGES, cli_version)
}

/// Purely validates frontmatter, bounds, uniqueness, required topics/sections,
/// `sees_also` graph, `since` versions, and derives deterministic identities.
pub fn admit_registry(
    policy: &AgentsCliPolicy,
    sources: &[(&str, &str)],
    cli_version: &str,
) -> Result<AdmittedRegistry, Vec<AgentsCliIssue>> {
    if let Err(issue) = policy.admit() {
        return Err(vec![issue]);
    }
    let cli_semver = parse_semver(cli_version).ok_or_else(|| {
        vec![AgentsCliIssue::new(
            "cli",
            "cli_version",
            format!("invalid CLI semver: {cli_version}"),
        )]
    })?;

    let mut issues = Vec::new();
    let mut parsed_pages = BTreeMap::<String, ParsedFrontmatterPage>::new();

    for &(source_label, raw_text) in sources {
        if let Some(bad) = find_forbidden_control_char(raw_text) {
            issues.push(AgentsCliIssue::new(
                source_label,
                "encoding.control_char",
                format!("forbidden control byte U+{:04X}", u32::from(bad)),
            ));
            continue;
        }
        let parsed = match parse_closed_frontmatter(source_label, raw_text) {
            Ok(parsed) => parsed,
            Err(issue) => {
                issues.push(issue);
                continue;
            }
        };
        if !is_valid_topic_name(&parsed.name) {
            issues.push(AgentsCliIssue::new(
                source_label,
                "frontmatter.name",
                format!("invalid page name '{}'", parsed.name),
            ));
            continue;
        }
        if parsed_pages.contains_key(&parsed.name) {
            issues.push(AgentsCliIssue::new(
                source_label,
                "registry.duplicate_name",
                format!("duplicate page name '{}'", parsed.name),
            ));
            continue;
        }
        if parsed.summary.is_empty() || parsed.summary.len() > policy.bounds.max_summary_bytes {
            issues.push(AgentsCliIssue::new(
                &parsed.name,
                "bounds.max_summary_bytes",
                format!(
                    "summary length {} must be in 1..={}",
                    parsed.summary.len(),
                    policy.bounds.max_summary_bytes
                ),
            ));
        }
        if parsed.sees_also.len() > policy.bounds.max_sees_also {
            issues.push(AgentsCliIssue::new(
                &parsed.name,
                "bounds.max_sees_also",
                format!(
                    "sees_also count {} exceeds {}",
                    parsed.sees_also.len(),
                    policy.bounds.max_sees_also
                ),
            ));
        }
        let mut seen_refs = BTreeSet::new();
        for target in &parsed.sees_also {
            if !is_valid_topic_name(target) || target == INDEX_PAGE_NAME {
                issues.push(AgentsCliIssue::new(
                    &parsed.name,
                    "frontmatter.sees_also",
                    format!("invalid sees_also target '{target}'"),
                ));
            } else if target == &parsed.name {
                issues.push(AgentsCliIssue::new(
                    &parsed.name,
                    "frontmatter.sees_also_self",
                    format!("page '{}' cannot list itself in sees_also", parsed.name),
                ));
            } else if !seen_refs.insert(target.as_str()) {
                issues.push(AgentsCliIssue::new(
                    &parsed.name,
                    "frontmatter.sees_also_duplicate",
                    format!("duplicate sees_also target '{target}'"),
                ));
            }
        }
        match parse_semver(&parsed.since) {
            Some(since_semver) if since_semver <= cli_semver => {}
            Some(_) => issues.push(AgentsCliIssue::new(
                &parsed.name,
                "frontmatter.since_future",
                format!(
                    "page since {} is later than CLI version {cli_version}",
                    parsed.since
                ),
            )),
            None => issues.push(AgentsCliIssue::new(
                &parsed.name,
                "frontmatter.since",
                format!("invalid semver '{}' in since", parsed.since),
            )),
        }
        parsed_pages.insert(parsed.name.clone(), parsed);
    }

    let topic_names: BTreeSet<String> = parsed_pages
        .keys()
        .filter(|name| name.as_str() != INDEX_PAGE_NAME)
        .cloned()
        .collect();

    if topic_names.len() > policy.bounds.max_topics {
        issues.push(AgentsCliIssue::new(
            "registry",
            "bounds.max_topics",
            format!(
                "topic count {} exceeds max_topics {}",
                topic_names.len(),
                policy.bounds.max_topics
            ),
        ));
    }

    if !parsed_pages.contains_key(INDEX_PAGE_NAME) {
        issues.push(AgentsCliIssue::new(
            INDEX_PAGE_NAME,
            "registry.missing_index",
            "orientation page 'index' is missing",
        ));
    }

    for required in &policy.required_topics {
        if !topic_names.contains(required) {
            issues.push(AgentsCliIssue::new(
                required,
                "registry.missing_required_topic",
                format!("missing required topic '{required}'"),
            ));
        }
    }

    for page in parsed_pages.values() {
        for target in &page.sees_also {
            if !topic_names.contains(target) {
                issues.push(AgentsCliIssue::new(
                    &page.name,
                    "registry.dangling_sees_also",
                    format!("dangling sees_also target '{target}'"),
                ));
            }
        }
        if page.name != INDEX_PAGE_NAME && page.body.len() > policy.bounds.max_page_bytes {
            issues.push(AgentsCliIssue::new(
                &page.name,
                "bounds.max_page_bytes",
                format!(
                    "page body is {} bytes, exceeding max_page_bytes {}",
                    page.body.len(),
                    policy.bounds.max_page_bytes
                ),
            ));
        }
    }

    if let Some(index_page) = parsed_pages.get(INDEX_PAGE_NAME) {
        for heading in &policy.required_orientation_sections {
            if !body_has_heading(&index_page.body, heading) {
                issues.push(AgentsCliIssue::new(
                    INDEX_PAGE_NAME,
                    "orientation.missing_section",
                    format!("orientation page is missing required section '{heading}'"),
                ));
            }
        }
    }

    if !issues.is_empty() {
        return Err(issues);
    }

    let topic_index: Vec<AgentsTopicEntry> = parsed_pages
        .values()
        .filter(|page| page.name != INDEX_PAGE_NAME)
        .map(|page| AgentsTopicEntry {
            name: page.name.clone(),
            summary: page.summary.clone(),
        })
        .collect();

    let Some(index_raw) = parsed_pages.remove(INDEX_PAGE_NAME) else {
        return Err(vec![AgentsCliIssue::new(
            INDEX_PAGE_NAME,
            "pages.missing_index",
            "missing required orientation index page",
        )]);
    };
    let rendered_orientation = render_orientation_body(&index_raw.body, &topic_index);
    if rendered_orientation.len() > policy.bounds.max_orientation_bytes {
        return Err(vec![AgentsCliIssue::new(
            INDEX_PAGE_NAME,
            "bounds.max_orientation_bytes",
            format!(
                "rendered orientation is {} bytes, exceeding max_orientation_bytes {}",
                rendered_orientation.len(),
                policy.bounds.max_orientation_bytes
            ),
        )]);
    }

    let orientation = AdmittedPage {
        name: index_raw.name,
        summary: index_raw.summary,
        sees_also: index_raw.sees_also,
        since: index_raw.since,
        page_blake3: blake3_hex(rendered_orientation.as_bytes()),
        markdown: rendered_orientation,
    };

    let mut topics = BTreeMap::new();
    for (name, parsed) in parsed_pages {
        let normalized = normalize_trailing_newline(&parsed.body);
        let page_blake3 = blake3_hex(normalized.as_bytes());
        topics.insert(
            name,
            AdmittedPage {
                name: parsed.name,
                summary: parsed.summary,
                sees_also: parsed.sees_also,
                since: parsed.since,
                markdown: normalized,
                page_blake3,
            },
        );
    }

    let registry_blake3 = compute_registry_blake3(&orientation, &topics);
    Ok(AdmittedRegistry {
        policy: policy.clone(),
        cli_version: cli_version.to_string(),
        orientation,
        topics,
        topic_index,
        registry_blake3,
    })
}

impl AdmittedRegistry {
    #[must_use]
    pub fn topic_names(&self) -> Vec<&str> {
        self.topics.keys().map(String::as_str).collect()
    }

    #[must_use]
    pub fn page_value(&self, page: &AdmittedPage) -> AgentsPageValue {
        AgentsPageValue {
            schema: AGENTS_CLI_PAGE_SCHEMA_V1.to_string(),
            convention: self.policy.convention.clone(),
            cli_version: self.cli_version.clone(),
            topic: page.name.clone(),
            summary: page.summary.clone(),
            since: page.since.clone(),
            sees_also: page.sees_also.clone(),
            topics: self.topic_index.clone(),
            markdown: page.markdown.clone(),
            page_blake3: page.page_blake3.clone(),
            registry_blake3: self.registry_blake3.clone(),
            non_claims: self.policy.non_claims.clone(),
        }
    }

    #[must_use]
    pub fn topic_list_value(&self) -> AgentsTopicListValue {
        AgentsTopicListValue {
            schema: AGENTS_CLI_PAGE_SCHEMA_V1.to_string(),
            convention: self.policy.convention.clone(),
            cli_version: self.cli_version.clone(),
            topics: self.topic_index.clone(),
            registry_blake3: self.registry_blake3.clone(),
            non_claims: self.policy.non_claims.clone(),
        }
    }

    #[must_use]
    pub fn topic_list_markdown(&self) -> String {
        render_topic_index_section(&self.topic_index)
    }

    /// Resolves bare `cairn agents` (`None`) or `cairn agents <topic>` (`Some`).
    /// Unknown topics return the exact AGENTS-CLI 0.1 stderr diagnostic line.
    pub fn resolve_page(&self, topic: Option<&str>) -> Result<AgentsPageValue, String> {
        match topic {
            None => Ok(self.page_value(&self.orientation)),
            Some(name) => match self.topics.get(name) {
                Some(page) => Ok(self.page_value(page)),
                None => Err(format_unknown_topic_line(
                    name,
                    &self.topic_names(),
                    self.policy.bounds.max_echo_bytes,
                )),
            },
        }
    }
}

/// Formats the exact AGENTS-CLI 0.1 unknown-topic stderr line with bounded ASCII echo.
#[must_use]
pub fn format_unknown_topic_line(
    unknown: &str,
    available_topics: &[&str],
    max_echo_bytes: usize,
) -> String {
    let echoed = sanitize_and_bound_echo(unknown, max_echo_bytes);
    let available = available_topics.join(", ");
    format!("cairn agents: no such topic '{echoed}'. Available: {available}")
}

#[must_use]
pub fn sanitize_and_bound_echo(raw: &str, max_echo_bytes: usize) -> String {
    let sanitized: String = raw
        .bytes()
        .map(|byte| {
            if (0x20..=0x7e).contains(&byte) {
                char::from(byte)
            } else {
                '?'
            }
        })
        .collect();
    if sanitized.len() <= max_echo_bytes {
        return sanitized;
    }
    format!(
        "{}...(truncated, {} bytes)",
        &sanitized[..max_echo_bytes],
        sanitized.len()
    )
}

#[derive(Debug, Clone)]
struct ParsedFrontmatterPage {
    name: String,
    summary: String,
    sees_also: Vec<String>,
    since: String,
    body: String,
}

fn parse_closed_frontmatter(
    source_label: &str,
    raw: &str,
) -> Result<ParsedFrontmatterPage, AgentsCliIssue> {
    let mut lines = raw.split_inclusive('\n');
    let Some(first) = lines.next() else {
        return Err(AgentsCliIssue::new(
            source_label,
            "frontmatter.empty",
            "page is empty",
        ));
    };
    if trim_newline(first) != "---" {
        return Err(AgentsCliIssue::new(
            source_label,
            "frontmatter.opener",
            "page must begin with '---'",
        ));
    }

    let name = expect_key(&mut lines, source_label, "name")?;
    let summary = expect_key(&mut lines, source_label, "summary")?;
    let sees_also_raw = expect_key(&mut lines, source_label, "sees_also")?;
    let since = expect_key(&mut lines, source_label, "since")?;

    let Some(closer) = lines.next() else {
        return Err(AgentsCliIssue::new(
            source_label,
            "frontmatter.closer",
            "missing closing '---' delimiter",
        ));
    };
    if trim_newline(closer) != "---" {
        return Err(AgentsCliIssue::new(
            source_label,
            "frontmatter.closer",
            "frontmatter must contain exactly name, summary, sees_also, since in order",
        ));
    }

    let sees_also = if sees_also_raw.is_empty() {
        Vec::new()
    } else {
        sees_also_raw
            .split(',')
            .map(|item| item.trim().to_string())
            .collect()
    };

    let body_raw: String = lines.collect();
    let body = normalize_trailing_newline(body_raw.trim_start_matches('\n'));
    Ok(ParsedFrontmatterPage {
        name,
        summary,
        sees_also,
        since,
        body,
    })
}

fn expect_key<'a>(
    lines: &mut impl Iterator<Item = &'a str>,
    source_label: &str,
    expected_key: &str,
) -> Result<String, AgentsCliIssue> {
    let Some(line) = lines.next() else {
        return Err(AgentsCliIssue::new(
            source_label,
            "frontmatter.missing_key",
            format!("missing frontmatter key '{expected_key}'"),
        ));
    };
    let line = trim_newline(line);
    let prefix = format!("{expected_key}:");
    let Some(rest) = line.strip_prefix(&prefix) else {
        return Err(AgentsCliIssue::new(
            source_label,
            "frontmatter.key_order",
            format!("expected frontmatter key '{expected_key}:'"),
        ));
    };
    Ok(rest.trim().to_string())
}

fn trim_newline(line: &str) -> &str {
    line.strip_suffix('\n').unwrap_or(line)
}

fn normalize_trailing_newline(text: &str) -> String {
    let trimmed = text.trim_end_matches('\n');
    if trimmed.is_empty() {
        "\n".to_string()
    } else {
        format!("{trimmed}\n")
    }
}

fn render_orientation_body(base_body: &str, topics: &[AgentsTopicEntry]) -> String {
    let mut out = normalize_trailing_newline(base_body);
    out.push('\n');
    out.push_str(&render_topic_index_section(topics));
    out
}

fn render_topic_index_section(topics: &[AgentsTopicEntry]) -> String {
    let mut out = String::from("## Topics\n\n");
    for topic in topics {
        out.push_str(&format!(
            "- `cairn agents {}` — {}\n",
            topic.name, topic.summary
        ));
    }
    out
}

fn compute_registry_blake3(
    orientation: &AdmittedPage,
    topics: &BTreeMap<String, AdmittedPage>,
) -> String {
    let mut entries = Vec::with_capacity(topics.len() + 1);
    entries.push(serde_json::json!([
        orientation.name,
        orientation.page_blake3
    ]));
    for page in topics.values() {
        entries.push(serde_json::json!([page.name, page.page_blake3]));
    }
    canonical_json_hash(&serde_json::Value::Array(entries))
}

fn body_has_heading(body: &str, heading: &str) -> bool {
    body.lines().any(|line| {
        let trimmed = line.trim();
        let after_hashes = trimmed.trim_start_matches('#');
        after_hashes.len() < trimmed.len()
            && after_hashes.starts_with(' ')
            && after_hashes.trim() == heading
    })
}

fn find_forbidden_control_char(text: &str) -> Option<char> {
    text.chars()
        .find(|&ch| ch != '\n' && (ch.is_control() || ch == '\r'))
}

#[must_use]
pub fn is_valid_topic_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    (1..=32).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
}

fn parse_semver(version: &str) -> Option<(u64, u64, u64)> {
    let mut parts = version.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verified::agents_cli_pointer::{
        build_pointer_plan, planned_append_content, validate_named_pointer_targets,
        verify_pointer_recheck, PointerObservedKind, PointerSelection, PointerTargetObservation,
        PointerTargetState,
    };

    #[test]
    fn embedded_registry_admits_cleanly_and_is_deterministic() {
        let version = env!("CARGO_PKG_VERSION");
        let first = admit_embedded_registry(version).expect("embedded registry should admit");
        let second = admit_embedded_registry(version).expect("second admission should match");
        assert_eq!(first.registry_blake3, second.registry_blake3);
        assert_eq!(first.topic_index, second.topic_index);
        let sorted_names: Vec<&str> = first.topics.keys().map(String::as_str).collect();
        let mut expected = sorted_names.clone();
        expected.sort_unstable();
        assert_eq!(sorted_names, expected);

        let orientation = first.resolve_page(None).expect("orientation resolves");
        assert_eq!(orientation.topic, "index");
        assert!(orientation.markdown.contains("## Topics"));
        assert!(orientation.markdown.contains("## When not to use Cairn"));
        assert!(orientation.markdown.len() <= first.policy.bounds.max_orientation_bytes);
        assert_eq!(orientation.cli_version, version);
        assert_eq!(orientation.non_claims.len(), 5);

        let readiness = first
            .resolve_page(Some("readiness"))
            .expect("readiness resolves");
        assert_eq!(readiness.topic, "readiness");
        assert!(!readiness.markdown.starts_with("---"));
    }

    #[test]
    fn unknown_topic_contract_bounds_echo_and_sanitizes_non_printable() {
        let reg = admit_embedded_registry(env!("CARGO_PKG_VERSION")).expect("admit");
        let err = reg.resolve_page(Some("nosuch")).unwrap_err();
        assert_eq!(
            err,
            "cairn agents: no such topic 'nosuch'. Available: concepts, conventions, gate, machine-mode, observe, pitfalls, readiness, traceability, workflows"
        );
        // `index` is reserved and not a topic.
        assert!(reg.resolve_page(Some("index")).is_err());

        let long_hostile = format!("bad\n\x1b{}", "x".repeat(120));
        let err = reg.resolve_page(Some(&long_hostile)).unwrap_err();
        assert!(err.contains("bad??"));
        assert!(err.contains("...(truncated, 125 bytes)"));
        assert!(!err.contains('\n'));
        assert!(!err.contains('\x1b'));
    }

    #[test]
    fn registry_rejects_missing_extra_duplicate_dangling_future_control_and_oversize() {
        let policy = AgentsCliPolicy::bundled().expect("policy");
        let version = env!("CARGO_PKG_VERSION");

        // Missing key
        let mut bad = EMBEDDED_PAGES.to_vec();
        bad[1] = (
            "concepts.md",
            "---\nname: concepts\nsummary: s\n---\nbody\n",
        );
        let issues = admit_registry(&policy, &bad, version).unwrap_err();
        assert!(issues.iter().any(|i| i.rule == "frontmatter.key_order"));

        // Duplicate name
        let mut dup = EMBEDDED_PAGES.to_vec();
        dup.push((
            "dup.md",
            "---\nname: concepts\nsummary: duplicate\nsees_also: gate\nsince: 0.2.1\n---\nbody\n",
        ));
        let issues = admit_registry(&policy, &dup, version).unwrap_err();
        assert!(issues.iter().any(|i| i.rule == "registry.duplicate_name"));

        // Dangling sees_also
        let mut dangling = EMBEDDED_PAGES.to_vec();
        dangling[1] = (
            "concepts.md",
            "---\nname: concepts\nsummary: s\nsees_also: nonexistent\nsince: 0.2.1\n---\nbody\n",
        );
        let issues = admit_registry(&policy, &dangling, version).unwrap_err();
        assert!(issues
            .iter()
            .any(|i| i.rule == "registry.dangling_sees_also"));

        // Future since
        let mut future = EMBEDDED_PAGES.to_vec();
        future[1] = (
            "concepts.md",
            "---\nname: concepts\nsummary: s\nsees_also: gate\nsince: 99.0.0\n---\nbody\n",
        );
        let issues = admit_registry(&policy, &future, version).unwrap_err();
        assert!(issues.iter().any(|i| i.rule == "frontmatter.since_future"));

        // Control character
        let mut ctrl = EMBEDDED_PAGES.to_vec();
        ctrl[1] = (
            "concepts.md",
            "---\nname: concepts\nsummary: s\nsees_also: gate\nsince: 0.2.1\n---\nbad\x07body\n",
        );
        let issues = admit_registry(&policy, &ctrl, version).unwrap_err();
        assert!(issues.iter().any(|i| i.rule == "encoding.control_char"));

        // Oversized page
        let mut big = EMBEDDED_PAGES.to_vec();
        let huge_body = format!(
            "---\nname: concepts\nsummary: s\nsees_also: gate\nsince: 0.2.1\n---\n{}\n",
            "a".repeat(7000)
        );
        big[1] = ("concepts.md", &huge_body);
        let issues = admit_registry(&policy, &big, version).unwrap_err();
        assert!(issues.iter().any(|i| i.rule == "bounds.max_page_bytes"));

        // Missing required topic
        let without_gate: Vec<_> = EMBEDDED_PAGES
            .iter()
            .copied()
            .filter(|(name, _)| *name != "gate.md")
            .collect();
        let issues = admit_registry(&policy, &without_gate, version).unwrap_err();
        assert!(issues
            .iter()
            .any(|i| i.rule == "registry.missing_required_topic" && i.page == "gate"));

        // Orientation bound cannot truncate or drop mandatory section
        let mut tight = policy.clone();
        tight.bounds.max_orientation_bytes = 1024;
        let issues = admit_registry(&tight, EMBEDDED_PAGES, version).unwrap_err();
        assert!(issues
            .iter()
            .any(|i| i.rule == "bounds.max_orientation_bytes"));
    }

    #[test]
    fn policy_rejects_out_of_ceiling_bounds_and_tampered_non_claims() {
        let mut policy = AgentsCliPolicy::bundled().expect("policy");
        policy.bounds.max_page_bytes = 999_999;
        assert!(policy.admit().is_err());

        let mut policy = AgentsCliPolicy::bundled().expect("policy");
        policy.non_claims.pop();
        assert!(policy.admit().is_err());
    }

    #[test]
    fn pointer_planning_handles_candidate_and_named_states_and_drift() {
        let policy = AgentsCliPolicy::bundled().expect("policy");
        let policy_hash = policy.policy_hash();
        let observations = vec![
            PointerTargetObservation {
                path: "AGENTS.md".to_string(),
                selection: PointerSelection::Candidate,
                observed: PointerObservedKind::Regular("# Agents".to_string()),
            },
            PointerTargetObservation {
                path: "CLAUDE.md".to_string(),
                selection: PointerSelection::Candidate,
                observed: PointerObservedKind::Symlink,
            },
            PointerTargetObservation {
                path: "GEMINI.md".to_string(),
                selection: PointerSelection::Candidate,
                observed: PointerObservedKind::Absent,
            },
        ];
        let plan = build_pointer_plan(
            &policy.pointer,
            &policy_hash,
            &policy.non_claims,
            &observations,
        );
        assert!(plan.blockers.is_empty());
        assert_eq!(plan.effects, 1);
        assert_eq!(plan.targets[0].state, PointerTargetState::Append);
        assert_eq!(plan.targets[1].state, PointerTargetState::Symlink);
        assert_eq!(plan.targets[2].state, PointerTargetState::Absent);

        let (appended, count) = planned_append_content("# Agents", &policy.pointer.line);
        assert!(appended.starts_with(b"# Agents\n"));
        assert_eq!(count, policy.pointer.line.len() + 2);

        // Named symlink blocks the plan.
        let named_obs = vec![PointerTargetObservation {
            path: "CLAUDE.md".to_string(),
            selection: PointerSelection::Named,
            observed: PointerObservedKind::Symlink,
        }];
        let named_plan = build_pointer_plan(
            &policy.pointer,
            &policy_hash,
            &policy.non_claims,
            &named_obs,
        );
        assert!(!named_plan.blockers.is_empty());

        // Drift detection catches changed bytes.
        let mut drifted = observations;
        drifted[0].observed = PointerObservedKind::Regular("# Modified".to_string());
        let drifted_plan =
            build_pointer_plan(&policy.pointer, &policy_hash, &policy.non_claims, &drifted);
        assert!(verify_pointer_recheck(&plan.plan_hash, &drifted_plan).is_err());

        // Unsafe named paths rejected before read.
        for bad in ["/etc/passwd", "../AGENTS.md", "~/.agents", "*.md"] {
            assert!(
                validate_named_pointer_targets(&[bad.to_string()], policy.pointer.max_targets)
                    .is_err()
            );
        }
    }
}
