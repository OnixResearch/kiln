pub mod chunks;
pub mod client;
pub mod env;
pub mod stub;
pub mod synth;

pub type TestResult<T = ()> = Result<T, String>;

pub fn err(error: impl std::fmt::Debug) -> String {
    format!("{error:?}")
}
