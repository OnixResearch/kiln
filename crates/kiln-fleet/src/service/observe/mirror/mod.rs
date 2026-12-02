//! Read-only Herdr Core generation 1 observation over its plain JSON-RPC socket.

mod link;
pub(crate) mod session;
pub(crate) mod summary;
mod wire;

#[cfg(test)]
mod tests;
