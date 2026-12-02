#![cfg(unix)]
//! Exit codes of the `kiln-fleet` binary: 0 with JSON on stdout, 1 for
//! refusals and HTTP errors with JSON on stderr, 2 for usage.

mod fixture;
mod four;
mod one;
mod parta;
mod three;
mod two;
