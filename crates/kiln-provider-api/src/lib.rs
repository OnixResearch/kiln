#![cfg_attr(
    not(test),
    deny(
        clippy::wildcard_enum_match_arm,
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation
    )
)]

mod defaults;
mod engine;
mod event_store_admission;
mod fusion;
mod overlay;
mod runtime_helpers;
mod sink;
mod spi;

pub use crate::engine::*;
pub use crate::event_store_admission::*;
pub use crate::runtime_helpers::*;
pub use crate::sink::*;

pub mod change_review {
    pub use crate::spi::actions::*;
    pub use crate::spi::patch::*;
}

pub mod inventory {
    pub use crate::spi::catalog::*;
}

pub mod issue_tracker {
    pub use crate::spi::guard::*;
    pub use crate::spi::tickets::*;
}

pub mod messaging {
    pub use crate::spi::chat::*;
    pub use crate::spi::relay::*;
}

pub mod semantic_merge {
    pub use crate::fusion::*;
}

pub mod workspace_branch {
    pub use crate::overlay::*;
}
