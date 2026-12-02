//! Canonical URI string formatting, query projection, and pane header titles.

use alloc::string::ToString;

impl super::BufferUri {
    /// Format this buffer as its canonical `kiln://` URI string.
    #[must_use]
    pub fn to_uri_string(&self) -> alloc::string::String {
        match self {
            Self::Triage => "kiln://triage".to_string(),
            Self::Fleet => "kiln://fleet".to_string(),
            Self::Claims => "kiln://claims".to_string(),
            Self::Attempts => "kiln://attempts".to_string(),
            Self::Runs => "kiln://runs".to_string(),
            Self::Repos => "kiln://repos".to_string(),
            Self::CairnIndex { repo } => {
                if repo.is_empty() {
                    "kiln://cairn".to_string()
                } else {
                    alloc::format!("kiln://cairn/{repo}")
                }
            }
            Self::Queue { repo } => {
                if repo.is_empty() {
                    "kiln://queue".to_string()
                } else {
                    alloc::format!("kiln://queue/{repo}")
                }
            }
            Self::SwarmBoard { board } => alloc::format!("kiln://swarm/{board}"),
            Self::HerdrPane { machine, pane_id } => {
                alloc::format!("kiln://pane/{machine}/{pane_id}")
            }
            Self::Attempt { id } => alloc::format!("kiln://attempt/{id}"),
            Self::Claim { id, fence } => alloc::format!("kiln://claim/{id}@{fence}"),
            Self::CairnChange { repo, change } => {
                alloc::format!("kiln://cairn-change/{repo}/{change}")
            }
            Self::JjChange {
                repo,
                change_id,
                rev,
            } => alloc::format!("kiln://jj/{repo}/{change_id}@{rev}"),
            Self::CiRun { id } => alloc::format!("kiln://run/{id}"),
            Self::Decision { id } => alloc::format!("kiln://decision/{id}"),
            Self::Machine { name } => alloc::format!("kiln://machine/{name}"),
        }
    }

    /// Project perspective + buffer to a browser-safe query string (preserving `<a href>` deep links).
    #[must_use]
    pub fn to_query_string(&self, perspective: super::Perspective) -> alloc::string::String {
        alloc::format!("p={}&buf={}", perspective.slug(), self.to_uri_string())
    }

    /// Short human-readable title for the 26–28px pane header.
    #[must_use]
    pub fn header_title(&self) -> alloc::string::String {
        match self {
            Self::Triage => "ESCALATIONS & TRIAGE".to_string(),
            Self::Fleet => "FLEET PULSE".to_string(),
            Self::Claims => "ACTIVE CLAIM FENCES".to_string(),
            Self::Attempts => "AGENT ATTEMPTS".to_string(),
            Self::Runs => "CI RUNS".to_string(),
            Self::Repos => "REPOSITORIES".to_string(),
            Self::CairnIndex { repo } => {
                if repo.is_empty() {
                    "CAIRN SPECS".to_string()
                } else {
                    alloc::format!("CAIRN: {repo}")
                }
            }
            Self::Queue { repo } => {
                if repo.is_empty() {
                    "REVIEW & MERGE QUEUE".to_string()
                } else {
                    alloc::format!("QUEUE: {repo}")
                }
            }
            Self::SwarmBoard { board } => alloc::format!("SWARM: {board}"),
            Self::HerdrPane { machine, pane_id } => alloc::format!("HERDR: {machine} ({pane_id})"),
            Self::Attempt { id } => alloc::format!("ATTEMPT: {}", super::short_id(id)),
            Self::Claim { id, fence } => {
                alloc::format!("CLAIM: {} #{fence}", super::short_id(id))
            }
            Self::CairnChange { change, .. } => alloc::format!("CAIRN: {change}"),
            Self::JjChange { change_id, .. } => alloc::format!("DIFF: jj:{change_id}"),
            Self::CiRun { id } => alloc::format!("RUN: {}", super::short_id(id)),
            Self::Decision { id } => alloc::format!("DECISION: {}", super::short_id(id)),
            Self::Machine { name } => alloc::format!("MACHINE: {name}"),
        }
    }
}
