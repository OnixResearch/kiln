//! Thin standard-library ports and bounded in-memory adapters.
//!
//! Consumers retain clocks, credentials, exporter configuration, product
//! meaning, health policy, evidence authority, and persistence.

#![forbid(unsafe_code)]

mod adapter;
mod ports;
mod release;

pub use adapter::{InMemoryQueue, InMemorySink, NoopSink};
pub use ports::{
    ClockError, ClockPort, ExporterPort, QueueError, QueuePort, QueueWriteObservation, SinkError,
    SinkObservation, SinkPort,
};
pub use release::{BoundaryProbe, DeferredStore, RejectedValue, StoreError, TrimObservation};
