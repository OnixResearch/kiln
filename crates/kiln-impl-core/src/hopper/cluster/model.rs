//! Data structures and bounds for swarm news claim coordination.

pub const MAX_REPOSITORY_BYTES: usize = 128;
pub const MAX_SCOPE_BYTES: usize = 128;
pub const MAX_SUBJECT_BYTES: usize = 256;
pub const MAX_BODY_BYTES: usize = 2048;
pub const MAX_MESSAGE_ID_BYTES: usize = 256;
pub const MAX_REFERENCES: usize = 16;
pub const STALE_CLAIM_MS: u64 = 24 * 60 * 60 * 1000;
pub const MAX_TOKEN_RUN: usize = 32;
/// Characters of a holder session id rendered in a fleet signature line.
pub const SIGNATURE_SESSION_CHARS: usize = 12;

/// Parsed claim scope shared by `CLAIM` and `RELEASE` subjects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimScope {
    pub repository: alloc::string::String,
    pub scope: alloc::string::String,
}

/// Recognized claim article kinds. Everything else is untrusted noise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimArticle {
    Claim(ClaimScope),
    Release(ClaimScope),
    Other,
}

/// One observed article, reduced to the fields the overlap rule uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArticleView {
    pub message_id: alloc::string::String,
    pub from: alloc::string::String,
    pub subject: alloc::string::String,
    pub date_unix_ms: u64,
    pub references: alloc::vec::Vec<alloc::string::String>,
}

/// One attempt as a swarm mirror reconcile pass sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptSnapshot {
    pub identity: alloc::string::String,
    pub fence: u64,
    pub terminal: bool,
    pub repository: alloc::string::String,
    pub scope: alloc::string::String,
    pub base_revision: alloc::string::String,
    pub lease_minutes: u32,
}

/// Overlap decision for a prospective claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverlapDecision {
    Allowed,
    Deferred {
        message_id: alloc::string::String,
        author: alloc::string::String,
        age_ms: u64,
    },
}

/// Facts that may appear in a claim body. Nothing else is rendered.
#[derive(Debug, Clone)]
pub struct ClaimBodyFacts<'a> {
    pub scope: &'a ClaimScope,
    pub work: &'a str,
    pub attempt: &'a str,
    pub base_revision: &'a str,
    pub lease_minutes: u32,
    pub host: &'a str,
}

/// Who signs a fleet article: the coordinating Kiln and the claim holder.
#[derive(Debug, Clone, Copy)]
pub struct FleetSignature<'a> {
    pub coordinator: &'a str,
    pub tool: &'a str,
    pub host: &'a str,
    pub session: &'a str,
}

/// Facts a fleet claim body may carry. Nothing else is rendered.
#[derive(Debug, Clone, Copy)]
pub struct FleetClaimBodyFacts<'a> {
    pub target: &'a str,
    pub path: &'a str,
    pub purpose: &'a str,
    pub fence: u64,
    pub lease_minutes: u64,
    pub signature: FleetSignature<'a>,
}

/// Facts a fleet release body may carry. Nothing else is rendered.
#[derive(Debug, Clone, Copy)]
pub struct FleetReleaseBodyFacts<'a> {
    pub target: &'a str,
    pub path: &'a str,
    pub reason: &'a str,
    pub fence: u64,
    pub signature: FleetSignature<'a>,
}
