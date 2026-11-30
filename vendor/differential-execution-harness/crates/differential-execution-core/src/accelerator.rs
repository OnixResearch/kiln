//! Pure one-dimensional accelerator launch and transfer-state policy.

// r[impl onix.differential_harness.gpu_launch]
/// Explicit one-dimensional launch geometry.
#[derive(Clone, Copy, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
pub struct LaunchGeometry {
    /// Workgroups on the x axis.
    pub workgroups_x: u32,
    /// Threads per workgroup on the x axis.
    pub threads_x: u32,
    /// Elements that require one disjoint write each.
    pub element_count: u32,
}

/// Admitted disjoint-write launch plan.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DisjointWritePlan {
    /// Total planned writes.
    pub write_count: u32,
}

/// One work item coordinate under an admitted plan.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WorkItemCoordinate {
    /// Workgroup index on the x axis.
    pub workgroup_x: u32,
    /// Thread index within the workgroup.
    pub thread_x: u32,
    /// Threads per workgroup on the x axis.
    pub threads_x: u32,
}

/// Launch admission failure.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LaunchAdmissionError {
    /// Workgroup count is zero.
    ZeroWorkgroups,
    /// Thread count is zero.
    ZeroThreads,
    /// Element count is zero.
    ZeroElements,
    /// Launch multiplication overflows.
    GeometryOverflow,
    /// Planned writes do not exactly cover the selected elements.
    CoverageMismatch {
        /// Planned work item count.
        planned: u32,
        /// Required element count.
        required: u32,
    },
}

/// Admits exact one-write-per-element launch geometry.
pub const fn admit_disjoint_write_launch(
    geometry: LaunchGeometry,
) -> Result<DisjointWritePlan, LaunchAdmissionError> {
    if geometry.workgroups_x == 0 {
        return Err(LaunchAdmissionError::ZeroWorkgroups);
    }
    if geometry.threads_x == 0 {
        return Err(LaunchAdmissionError::ZeroThreads);
    }
    if geometry.element_count == 0 {
        return Err(LaunchAdmissionError::ZeroElements);
    }
    let Some(write_count) = geometry.workgroups_x.checked_mul(geometry.threads_x) else {
        return Err(LaunchAdmissionError::GeometryOverflow);
    };
    if write_count != geometry.element_count {
        return Err(LaunchAdmissionError::CoverageMismatch {
            planned: write_count,
            required: geometry.element_count,
        });
    }
    debug_assert!(write_count == geometry.element_count);
    Ok(DisjointWritePlan { write_count })
}

/// Computes one admitted linear write index.
pub const fn linear_write_index(
    plan: DisjointWritePlan,
    coordinate: WorkItemCoordinate,
) -> Result<u32, LaunchIndexError> {
    if coordinate.threads_x == 0 {
        return Err(LaunchIndexError::ZeroThreads);
    }
    if coordinate.thread_x >= coordinate.threads_x {
        return Err(LaunchIndexError::ThreadOutOfRange);
    }
    let Some(group_base) = coordinate.workgroup_x.checked_mul(coordinate.threads_x) else {
        return Err(LaunchIndexError::IndexOverflow);
    };
    let Some(index) = group_base.checked_add(coordinate.thread_x) else {
        return Err(LaunchIndexError::IndexOverflow);
    };
    if index >= plan.write_count {
        return Err(LaunchIndexError::WriteOutOfRange);
    }
    debug_assert!(index < plan.write_count);
    Ok(index)
}

/// Linear index calculation failure.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LaunchIndexError {
    /// Thread count is zero.
    ZeroThreads,
    /// Thread index is outside its workgroup.
    ThreadOutOfRange,
    /// Index arithmetic overflows.
    IndexOverflow,
    /// The resulting write is outside the admitted plan.
    WriteOutOfRange,
}

/// Host and device transfer state.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Copy, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
pub enum TransferState {
    /// The host owns the current bytes.
    HostOwned,
    /// The device has received the admitted input bytes.
    DeviceResident,
    /// The admitted kernel launch completed.
    KernelCompleted,
    /// The host observed the returned bytes.
    HostObserved,
}

/// Requested transfer or launch transition.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Copy, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
pub enum TransferAction {
    /// Copy admitted input bytes to the device.
    Upload,
    /// Execute the admitted kernel launch.
    Launch,
    /// Copy admitted output bytes to the host.
    Download,
}

/// Invalid transfer-state transition.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransferTransitionError {
    /// State before the denied action.
    pub state: TransferState,
    /// Denied action.
    pub action: TransferAction,
}

/// Applies one exact transfer-state transition.
pub const fn transition_transfer(
    state: TransferState,
    action: TransferAction,
) -> Result<TransferState, TransferTransitionError> {
    match (state, action) {
        (TransferState::HostOwned, TransferAction::Upload) => Ok(TransferState::DeviceResident),
        (TransferState::DeviceResident, TransferAction::Launch) => {
            Ok(TransferState::KernelCompleted)
        }
        (TransferState::KernelCompleted, TransferAction::Download) => {
            Ok(TransferState::HostObserved)
        }
        (TransferState::HostOwned, TransferAction::Launch)
        | (TransferState::HostOwned, TransferAction::Download)
        | (TransferState::DeviceResident, TransferAction::Upload)
        | (TransferState::DeviceResident, TransferAction::Download)
        | (TransferState::KernelCompleted, TransferAction::Upload)
        | (TransferState::KernelCompleted, TransferAction::Launch)
        | (TransferState::HostObserved, TransferAction::Upload)
        | (TransferState::HostObserved, TransferAction::Launch)
        | (TransferState::HostObserved, TransferAction::Download) => {
            Err(TransferTransitionError { state, action })
        }
    }
}
