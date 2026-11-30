//! Pure bounded observability admission and outcome decisions.
//!
//! The core receives all time, entropy, cardinality, queue, and exporter facts
//! as explicit values. It performs no I/O and grants no product authority.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod admit;
pub mod buffer;
pub mod evidence;
pub mod export;
pub mod hysteresis;
pub mod model;
pub mod policy;
mod projection;
pub mod select;
pub mod series;
