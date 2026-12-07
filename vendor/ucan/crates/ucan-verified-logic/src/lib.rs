//! Narrow UCAN and Web-of-Trust slice of Trellis `verified-logic`
//! (revision `1f03111b92cc36aade07359c96773e086908c95f`, `MPL-2.0`).
//!
//! Contains strictly the 40-module transitive closure required by `ucan`.

pub mod scope;
pub mod serialize_inj;
pub mod token_timestamp;
pub mod ucan_ability;
pub mod ucan_backend_transcript;
pub mod ucan_capability_merge;
pub mod ucan_caveat;
pub mod ucan_caveat_evaluation;
pub mod ucan_caveat_preservation;
pub mod ucan_chain;
pub mod ucan_cid;
pub mod ucan_claims_presence;
pub mod ucan_delegation_depth;
pub mod ucan_did;
pub mod ucan_header;
pub mod ucan_invocation;
pub mod ucan_parsed_capability_shape;
pub mod ucan_parsed_caveat_payload;
pub mod ucan_parsed_caveat_shape;
pub mod ucan_parsed_did_claim;
pub mod ucan_proof_reference;
pub mod ucan_proof_reference_collection;
pub mod ucan_proof_reference_list_shape;
pub mod ucan_proof_store_result;
pub mod ucan_proof_traversal;
pub mod ucan_replay_admission;
pub mod ucan_revocation;
pub mod ucan_revocation_check;
pub mod ucan_signature;
pub mod ucan_temporal;
pub mod ucan_temporal_order;
pub mod ucan_token;
pub mod ucan_verification_stage;
pub mod web_of_trust_attestation;
pub mod web_of_trust_chain;
pub mod web_of_trust_policy;
pub mod web_of_trust_principal;
pub mod web_of_trust_resolution;
pub mod web_of_trust_revocation;
pub mod web_of_trust_ucan_authorizer;
