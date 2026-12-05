mod adapter;
mod mapping;
mod profile;
mod realize;
mod runtime;
pub mod wire;

pub use adapter::MantleAdapter;
pub use profile::*;
pub use realize::*;
pub use runtime::{BoundedMantleRuntime, MantleProcessOutput, MantleRuntime, ProcessInvocation};

#[cfg(test)]
mod fault_tests;
#[cfg(test)]
mod tests;
