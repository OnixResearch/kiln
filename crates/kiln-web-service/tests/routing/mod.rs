pub mod cases;
pub mod events;
pub mod mock;
pub mod registry;
pub mod setup;
pub mod tls;

pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub const WEBHOOK_SECRET: &[u8] = b"live-routing-webhook-secret";
pub const TOKEN_LENGTH: usize = 64;
