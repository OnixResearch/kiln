#![cfg(unix)]
#![forbid(unsafe_code)]
//! Positive and negative integration tests for the WAL-backed pooled `Store`
//! and async HTTP/1.1 + HTTP/2 `kiln-fleet` server (`BlockingPool` + `WatchHub`).

mod fixture;
mod parta;
mod partb;
mod wire;
