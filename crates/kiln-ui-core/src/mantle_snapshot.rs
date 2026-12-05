//! Pure `no_std + alloc` Mantle Executor status telemetry projection (`kiln.mantle-status.v1`).
//!
//! Shared across `kiln-ui-core`, `kiln cockpit` (`kiln-cli`), and SSR cockpit views
//! (`kiln-web-service`) so `GET /api/mantle/status` decoding and compact formatting
//! live in one deterministic core module.

/// Canonical wire schema identifier for `GET /api/mantle/status`.
pub const MANTLE_STATUS_SCHEMA_V1: &str = "kiln.mantle-status.v1";

/// Whole-percentage scale factor for cache hit-rate computation.
const PERCENT_SCALE: u128 = 100;

/// One builder node in the Mantle builder pool.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MantleBuilderNode {
    #[serde(default = "crate::defaults::empty_string")]
    pub host: alloc::string::String,
    #[serde(default = "crate::defaults::empty_string")]
    pub address: alloc::string::String,
    #[serde(default = "crate::defaults::empty_string")]
    pub role: alloc::string::String,
    #[serde(default = "crate::defaults::false_flag")]
    pub online: bool,
}

/// Summary of the most recent Mantle build execution observed by Kiln.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MantleLastBuildSummary {
    #[serde(default = "crate::defaults::empty_string")]
    pub plan: alloc::string::String,
    #[serde(default = "crate::defaults::empty_string")]
    pub outcome: alloc::string::String,
    #[serde(default = "crate::defaults::empty_string")]
    pub cache: alloc::string::String,
    #[serde(default = "crate::defaults::empty_string")]
    pub receipt_identity: alloc::string::String,
    #[serde(default = "crate::defaults::empty_string")]
    pub nar_sha256: alloc::string::String,
    #[serde(default = "crate::defaults::zero_u64")]
    pub nar_size: u64,
    #[serde(default = "crate::defaults::zero_u64")]
    pub observed_at_ms: u64,
}

/// Read-only projection of `GET /api/mantle/status` (`kiln.mantle-status.v1`).
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MantleStatusSnapshot {
    #[serde(default = "crate::defaults::empty_string")]
    pub schema: alloc::string::String,
    #[serde(default = "crate::defaults::false_flag")]
    pub available: bool,
    #[serde(default = "crate::defaults::false_flag")]
    pub doctor_ok: bool,
    #[serde(default = "crate::defaults::empty_string")]
    pub mantle_bin: alloc::string::String,
    #[serde(default = "crate::defaults::empty_string")]
    pub bwrap_bin: alloc::string::String,
    #[serde(default = "crate::defaults::empty_string")]
    pub store_dir: alloc::string::String,
    #[serde(default = "crate::defaults::empty_string")]
    pub state_dir: alloc::string::String,
    #[serde(default = "crate::defaults::empty_string")]
    pub rust_cache_socket: alloc::string::String,
    #[serde(default = "crate::defaults::false_flag")]
    pub rust_cache_online: bool,
    #[serde(default = "crate::defaults::empty_vec")]
    pub builder_pool: alloc::vec::Vec<MantleBuilderNode>,
    #[serde(default = "crate::defaults::empty_vec")]
    pub enrolled_projects: alloc::vec::Vec<alloc::string::String>,
    #[serde(default = "crate::defaults::zero_u64")]
    pub cache_hits: u64,
    #[serde(default = "crate::defaults::zero_u64")]
    pub cache_misses: u64,
    #[serde(default = "crate::defaults::none")]
    pub last_build: Option<MantleLastBuildSummary>,
}

impl MantleStatusSnapshot {
    /// Returns `true` when Mantle is available and `mantle doctor` passes.
    #[must_use]
    pub const fn is_healthy(&self) -> bool {
        self.available && self.doctor_ok
    }

    /// Returns the whole-percentage cache hit rate (`0..=100`), or `None` when
    /// no cache lookups (`cache_hits + cache_misses == 0`) have been recorded.
    #[must_use]
    pub fn cache_hit_rate_pct(&self) -> Option<u8> {
        let hits = u128::from(self.cache_hits);
        let misses = u128::from(self.cache_misses);
        let total = hits.saturating_add(misses);
        if total == 0 {
            return None;
        }
        let pct = hits
            .saturating_mul(PERCENT_SCALE)
            .checked_div(total)
            .unwrap_or(0)
            .min(PERCENT_SCALE);
        u8::try_from(pct).ok()
    }

    /// Returns the count of online builders in [`Self::builder_pool`].
    #[must_use]
    pub fn online_builder_count(&self) -> usize {
        self.builder_pool.iter().filter(|node| node.online).count()
    }

    /// Formats a compact, single-line NASA-1975 status indicator for TUI headers and summaries.
    ///
    /// Example: `MANTLE OK | 2/2 BUILDERS | HIT 100% (1/1)`
    #[must_use]
    pub fn format_compact_status(&self) -> alloc::string::String {
        let state = if !self.available {
            "MANTLE OFFLINE"
        } else if self.doctor_ok {
            "MANTLE OK"
        } else {
            "MANTLE DEGRADED"
        };
        let online = self.online_builder_count();
        let total_builders = self.builder_pool.len();
        let cache = match self.cache_hit_rate_pct() {
            Some(pct) => {
                let total_lookups = self.cache_hits.saturating_add(self.cache_misses);
                alloc::format!("HIT {pct}% ({}/{total_lookups})", self.cache_hits)
            }
            None => alloc::string::String::from("HIT --"),
        };
        alloc::format!("{state} | {online}/{total_builders} BUILDERS | {cache}")
    }
}

fn str_field(obj: &crate::doc::JsonValue, key: &str) -> alloc::string::String {
    obj.get(key)
        .and_then(crate::doc::JsonValue::as_str)
        .map(alloc::string::String::from)
        .unwrap_or_default()
}

fn bool_field(obj: &crate::doc::JsonValue, key: &str) -> bool {
    obj.get(key)
        .and_then(crate::doc::JsonValue::as_bool)
        .unwrap_or(false)
}

fn u64_field(obj: &crate::doc::JsonValue, key: &str) -> u64 {
    obj.get(key)
        .and_then(crate::doc::JsonValue::as_u64)
        .unwrap_or(0)
}

fn parse_builder_node(val: &crate::doc::JsonValue) -> Option<MantleBuilderNode> {
    val.as_object()?;
    Some(MantleBuilderNode {
        host: str_field(val, "host"),
        address: str_field(val, "address"),
        role: str_field(val, "role"),
        online: bool_field(val, "online"),
    })
}

fn parse_last_build(val: &crate::doc::JsonValue) -> Option<MantleLastBuildSummary> {
    val.as_object()?;
    Some(MantleLastBuildSummary {
        plan: str_field(val, "plan"),
        outcome: str_field(val, "outcome"),
        cache: str_field(val, "cache"),
        receipt_identity: str_field(val, "receipt_identity"),
        nar_sha256: str_field(val, "nar_sha256"),
        nar_size: u64_field(val, "nar_size"),
        observed_at_ms: u64_field(val, "observed_at_ms"),
    })
}

/// Parses a `GET /api/mantle/status` JSON payload using the bounded `no_std` JSON parser.
///
/// Returns `None` if `raw` is malformed or not a JSON object.
#[must_use]
pub fn parse_mantle_status_json(raw: &str) -> Option<MantleStatusSnapshot> {
    let root = crate::doc::parse_json(raw).ok()?;
    root.as_object()?;
    let builder_pool = root
        .get("builder_pool")
        .and_then(crate::doc::JsonValue::as_array)
        .map(|items| items.iter().filter_map(parse_builder_node).collect())
        .unwrap_or_default();
    let enrolled_projects = root
        .get("enrolled_projects")
        .and_then(crate::doc::JsonValue::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(crate::doc::JsonValue::as_str)
                .map(alloc::string::String::from)
                .collect()
        })
        .unwrap_or_default();
    let last_build = root.get("last_build").and_then(parse_last_build);
    Some(MantleStatusSnapshot {
        schema: str_field(&root, "schema"),
        available: bool_field(&root, "available"),
        doctor_ok: bool_field(&root, "doctor_ok"),
        mantle_bin: str_field(&root, "mantle_bin"),
        bwrap_bin: str_field(&root, "bwrap_bin"),
        store_dir: str_field(&root, "store_dir"),
        state_dir: str_field(&root, "state_dir"),
        rust_cache_socket: str_field(&root, "rust_cache_socket"),
        rust_cache_online: bool_field(&root, "rust_cache_online"),
        builder_pool,
        enrolled_projects,
        cache_hits: u64_field(&root, "cache_hits"),
        cache_misses: u64_field(&root, "cache_misses"),
        last_build,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_snapshot() -> MantleStatusSnapshot {
        MantleStatusSnapshot {
            schema: alloc::string::String::from(MANTLE_STATUS_SCHEMA_V1),
            available: true,
            doctor_ok: true,
            mantle_bin: alloc::string::String::from("/run/current-system/sw/bin/mantle"),
            bwrap_bin: alloc::string::String::from("/run/current-system/sw/bin/bwrap"),
            store_dir: alloc::string::String::from("/var/lib/kiln-mantle/store"),
            state_dir: alloc::string::String::from("/var/lib/kiln-mantle/state"),
            rust_cache_socket: alloc::string::String::from("/run/mantle-rust-cache/daemon.sock"),
            rust_cache_online: true,
            builder_pool: alloc::vec![
                MantleBuilderNode {
                    host: alloc::string::String::from("britton-desktop"),
                    address: alloc::string::String::from("100.110.43.11"),
                    role: alloc::string::String::from("coordinator+builder"),
                    online: true,
                },
                MantleBuilderNode {
                    host: alloc::string::String::from("aspen3"),
                    address: alloc::string::String::from("100.110.43.12"),
                    role: alloc::string::String::from("builder"),
                    online: true,
                },
            ],
            enrolled_projects: alloc::vec![
                alloc::string::String::from("kiln"),
                alloc::string::String::from("bounded-exec"),
                alloc::string::String::from("cap-root"),
            ],
            cache_hits: 1,
            cache_misses: 0,
            last_build: Some(MantleLastBuildSummary {
                plan: alloc::string::String::from("config/mantle-canary.ncl"),
                outcome: alloc::string::String::from("success"),
                cache: alloc::string::String::from("local_hit"),
                receipt_identity: alloc::string::String::from("b3:abcdef0123456789"),
                nar_sha256: alloc::string::String::from("dc1e7234567890ab"),
                nar_size: 136,
                observed_at_ms: 1_700_000_000_000,
            }),
        }
    }

    #[test]
    fn serde_roundtrip_preserves_full_contract() {
        let snap = sample_snapshot();
        assert_eq!(
            crate::admin::decode::serde_roundtrip(&snap),
            Ok(snap.clone())
        );
        assert!(snap.is_healthy());
        assert_eq!(snap.online_builder_count(), 2);
        assert_eq!(snap.cache_hit_rate_pct(), Some(100));
        assert_eq!(
            snap.format_compact_status(),
            "MANTLE OK | 2/2 BUILDERS | HIT 100% (1/1)"
        );
    }

    #[test]
    fn cache_hit_rate_edge_cases_and_overflow_safety() {
        let mut snap = MantleStatusSnapshot::default();
        assert_eq!(snap.cache_hit_rate_pct(), None);

        snap.cache_hits = 1;
        snap.cache_misses = 1;
        assert_eq!(snap.cache_hit_rate_pct(), Some(50));

        snap.cache_hits = 0;
        snap.cache_misses = 5;
        assert_eq!(snap.cache_hit_rate_pct(), Some(0));

        snap.cache_hits = u64::MAX;
        snap.cache_misses = u64::MAX;
        assert_eq!(snap.cache_hit_rate_pct(), Some(50));

        snap.cache_hits = u64::MAX;
        snap.cache_misses = 0;
        assert_eq!(snap.cache_hit_rate_pct(), Some(100));
    }

    #[test]
    fn offline_and_degraded_compact_formatting() {
        let offline = MantleStatusSnapshot {
            available: false,
            doctor_ok: false,
            ..MantleStatusSnapshot::default()
        };
        assert!(!offline.is_healthy());
        assert_eq!(
            offline.format_compact_status(),
            "MANTLE OFFLINE | 0/0 BUILDERS | HIT --"
        );

        let degraded = MantleStatusSnapshot {
            available: true,
            doctor_ok: false,
            builder_pool: alloc::vec![
                MantleBuilderNode {
                    host: alloc::string::String::from("britton-desktop"),
                    address: alloc::string::String::from("100.110.43.11"),
                    role: alloc::string::String::from("coordinator+builder"),
                    online: true,
                },
                MantleBuilderNode {
                    host: alloc::string::String::from("aspen3"),
                    address: alloc::string::String::from("100.110.43.12"),
                    role: alloc::string::String::from("builder"),
                    online: false,
                },
            ],
            cache_hits: 3,
            cache_misses: 1,
            ..MantleStatusSnapshot::default()
        };
        assert!(!degraded.is_healthy());
        assert_eq!(degraded.online_builder_count(), 1);
        assert_eq!(
            degraded.format_compact_status(),
            "MANTLE DEGRADED | 1/2 BUILDERS | HIT 75% (3/4)"
        );
    }

    #[test]
    fn parse_mantle_status_json_matches_wire_contract() {
        let raw = r#"{
            "schema": "kiln.mantle-status.v1",
            "available": true,
            "doctor_ok": true,
            "mantle_bin": "/run/current-system/sw/bin/mantle",
            "bwrap_bin": "/run/current-system/sw/bin/bwrap",
            "store_dir": "/var/lib/kiln-mantle/store",
            "state_dir": "/var/lib/kiln-mantle/state",
            "rust_cache_socket": "/run/mantle-rust-cache/daemon.sock",
            "rust_cache_online": false,
            "builder_pool": [
                { "host": "britton-desktop", "address": "100.110.43.11", "role": "coordinator+builder", "online": true }
            ],
            "enrolled_projects": ["kiln", "bounded-exec", "cap-root"],
            "cache_hits": 2,
            "cache_misses": 2,
            "last_build": {
                "plan": "config/mantle-canary.ncl",
                "outcome": "success",
                "cache": "local_hit",
                "receipt_identity": "b3:1234",
                "nar_sha256": "dc1e7234",
                "nar_size": 136,
                "observed_at_ms": 42
            }
        }"#;
        let parsed = parse_mantle_status_json(raw);
        assert!(parsed.is_some());
        let snap = parsed.unwrap_or_default();
        assert_eq!(snap.schema, MANTLE_STATUS_SCHEMA_V1);
        assert!(snap.is_healthy());
        assert!(!snap.rust_cache_online);
        assert_eq!(snap.builder_pool.len(), 1);
        assert_eq!(snap.enrolled_projects.len(), 3);
        assert_eq!(snap.cache_hit_rate_pct(), Some(50));
        assert_eq!(
            snap.last_build.as_ref().map(|b| b.nar_size),
            Some(136)
        );
        assert_eq!(parse_mantle_status_json("{bad"), None);
        assert_eq!(parse_mantle_status_json("[]"), None);
    }
}
