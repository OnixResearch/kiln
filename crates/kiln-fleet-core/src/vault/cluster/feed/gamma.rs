use alloc::string::ToString;

const MAX_BOARD_POST_KINDS: usize = 8;

/// One node in the replayable mention graph.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MentionGraphNode {
    pub member: alloc::string::String,
    pub role: super::super::model::SwarmRole,
    pub state: alloc::string::String,
    pub post_count: u64,
    pub mentions_in: u64,
    pub mentions_out: u64,
}

/// One weighted directed edge `from -> to` in the replayable mention graph.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MentionEdge {
    pub from: alloc::string::String,
    pub to: alloc::string::String,
    pub weight: u64,
    pub last_seq: u64,
    pub kinds: alloc::vec::Vec<super::BoardPostKind>,
}

/// Deterministic directed weighted mention graph up to `up_to_seq`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MentionGraph {
    pub up_to_seq: u64,
    pub head_seq: u64,
    pub nodes: alloc::vec::Vec<MentionGraphNode>,
    pub edges: alloc::vec::Vec<MentionEdge>,
}

// r[impl kiln.fleet.swarm.model.scenario.mention_graph]
/// Deterministically compute directed weighted edges from board posts with
/// `seq <= up_to_seq` (or all posts when `up_to_seq` is `None`).
#[must_use]
pub fn mention_graph(run: &super::super::model::SwarmRun, up_to_seq: Option<u64>) -> MentionGraph {
    let head_seq = run.board.head_seq();
    let cutoff = up_to_seq.map_or(head_seq, |limit| limit.min(head_seq));

    let mut post_counts: alloc::collections::BTreeMap<alloc::string::String, u64> =
        alloc::collections::BTreeMap::new();
    let mut mentions_in: alloc::collections::BTreeMap<alloc::string::String, u64> =
        alloc::collections::BTreeMap::new();
    let mut mentions_out: alloc::collections::BTreeMap<alloc::string::String, u64> =
        alloc::collections::BTreeMap::new();
    let mut edge_acc: alloc::collections::BTreeMap<
        (alloc::string::String, alloc::string::String),
        (u64, u64, alloc::vec::Vec<super::BoardPostKind>),
    > = alloc::collections::BTreeMap::new();

    for post in run.board.posts.iter().filter(|post| post.seq <= cutoff) {
        let post_count = post_counts.entry(post.sender.clone()).or_insert(0);
        *post_count = post_count.saturating_add(1);
        let targets = resolve_targets(run, &post.sender, &post.mentions);
        for target in targets {
            let out_count = mentions_out.entry(post.sender.clone()).or_insert(0);
            *out_count = out_count.saturating_add(1);
            let in_count = mentions_in.entry(target.clone()).or_insert(0);
            *in_count = in_count.saturating_add(1);
            let entry = edge_acc
                .entry((post.sender.clone(), target))
                .or_insert_with(|| (0, 0, alloc::vec::Vec::with_capacity(MAX_BOARD_POST_KINDS)));
            entry.0 = entry.0.saturating_add(1);
            entry.1 = entry.1.max(post.seq);
            if !entry.2.contains(&post.kind) && entry.2.len() < MAX_BOARD_POST_KINDS {
                entry.2.push(post.kind);
                entry.2.sort();
            }
        }
    }

    let nodes = run
        .members
        .values()
        .map(|member| MentionGraphNode {
            member: member.name.clone(),
            role: member.role,
            state: member.state.label().to_string(),
            post_count: post_counts.get(&member.name).copied().unwrap_or(0),
            mentions_in: mentions_in.get(&member.name).copied().unwrap_or(0),
            mentions_out: mentions_out.get(&member.name).copied().unwrap_or(0),
        })
        .collect();

    let edges = edge_acc
        .into_iter()
        .map(|((from, to), (weight, last_seq, kinds))| MentionEdge {
            from,
            to,
            weight,
            last_seq,
            kinds,
        })
        .collect();

    MentionGraph {
        up_to_seq: cutoff,
        head_seq,
        nodes,
        edges,
    }
}

fn role_targets(
    run: &super::super::model::SwarmRun,
    sender: &str,
    role: super::super::model::SwarmRole,
) -> alloc::vec::Vec<alloc::string::String> {
    let mut found = alloc::vec::Vec::with_capacity(run.members.len().max(1));
    for member in run.members.values() {
        if member.role == role && member.name != sender {
            found.push(member.name.clone());
        }
    }
    if found.is_empty() {
        found.push(alloc::format!("@{}", role.as_str()));
    }
    found
}

fn all_targets(
    run: &super::super::model::SwarmRun,
    sender: &str,
) -> alloc::vec::Vec<alloc::string::String> {
    let mut found = alloc::vec::Vec::with_capacity(run.members.len().max(1));
    for member in run.members.values() {
        if member.name != sender {
            found.push(member.name.clone());
        }
    }
    if found.is_empty() {
        found.push("@all".to_string());
    }
    found
}

fn resolve_targets(
    run: &super::super::model::SwarmRun,
    sender: &str,
    mentions: &[super::MentionTarget],
) -> alloc::vec::Vec<alloc::string::String> {
    let max_targets = mentions.len().saturating_add(run.members.len());
    let mut resolved = alloc::vec::Vec::with_capacity(max_targets);
    for mention in mentions {
        let candidates = match mention {
            super::MentionTarget::Member(name) if name != sender => alloc::vec![name.clone()],
            super::MentionTarget::Member(_) => alloc::vec::Vec::new(),
            super::MentionTarget::Role(role) => role_targets(run, sender, *role),
            super::MentionTarget::All => all_targets(run, sender),
        };
        for target in candidates {
            if resolved.len() < max_targets && !resolved.contains(&target) {
                resolved.push(target);
            }
        }
    }
    resolved.sort();
    resolved
}
