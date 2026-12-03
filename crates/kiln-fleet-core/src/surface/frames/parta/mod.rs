//! Bounded parse-don't-validate newtypes and default constants for Fleet wire frames.

mod alpha;
mod beta;
mod delta;
mod epsilon;
mod gamma;
mod slurm_id;

pub use alpha::{
    AttemptBudget, DEFAULT_OPERATOR_ATTEMPT_BUDGET, DEFAULT_OPERATOR_WORK_PRIORITY,
    HC_CONNECTION_ALL_ID, WorkPriority,
};
pub use beta::{CairnChangeId, RepoSlug};
pub use delta::{HexIdentity, TenantId};
pub use epsilon::HcConnectionId;
pub use gamma::{MachineLabel, PaneHandle};
pub use slurm_id::SlurmJobId;

const _: () = {
    assert!(WorkPriority::MIN == 1);
    assert!(WorkPriority::MAX == 255);
    assert!(WorkPriority::default_operator().get() == DEFAULT_OPERATOR_WORK_PRIORITY);
    assert!(AttemptBudget::MIN == 1);
    assert!(AttemptBudget::MAX == 10);
    assert!(AttemptBudget::default_operator().get() == DEFAULT_OPERATOR_ATTEMPT_BUDGET);
    assert!(RepoSlug::MAX_BYTES == 128);
    assert!(CairnChangeId::MAX_BYTES == 96);
    assert!(PaneHandle::MAX_BYTES == 128);
    assert!(MachineLabel::MAX_BYTES == 63);
    assert!(HexIdentity::LEN == 64);
    assert!(TenantId::MAX_BYTES == 96);
    assert!(HcConnectionId::MAX_BYTES == 64);
    assert!(SlurmJobId::MAX_BYTES == 128);
};
