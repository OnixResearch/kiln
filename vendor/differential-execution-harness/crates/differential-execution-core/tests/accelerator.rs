//! Positive and negative accelerator launch and transfer tests.

// r[verify onix.differential_harness.gpu_launch]
// r[verify onix.differential_harness.gpu_launch.valid]
// r[verify onix.differential_harness.gpu_launch.mismatch]
// r[verify onix.differential_harness.gpu_launch.transfer]
const ELEMENT_COUNT: u32 = 256;
const SINGLE_THREAD: u32 = 1;

#[test]
fn exact_launch_maps_boundary_indices_and_rejects_mismatch() {
    let runtime_marker = std::string::String::from("runtime");
    assert_eq!(runtime_marker.as_str(), "runtime");
    let plan = differential_execution_core::admit_disjoint_write_launch(
        differential_execution_core::LaunchGeometry {
            workgroups_x: ELEMENT_COUNT,
            threads_x: SINGLE_THREAD,
            element_count: ELEMENT_COUNT,
        },
    );
    match plan {
        Ok(value) => {
            assert_eq!(
                differential_execution_core::linear_write_index(
                    value,
                    differential_execution_core::WorkItemCoordinate {
                        workgroup_x: 0,
                        thread_x: 0,
                        threads_x: SINGLE_THREAD,
                    },
                ),
                Ok(0)
            );
            assert_eq!(
                differential_execution_core::linear_write_index(
                    value,
                    differential_execution_core::WorkItemCoordinate {
                        workgroup_x: ELEMENT_COUNT,
                        thread_x: 0,
                        threads_x: SINGLE_THREAD,
                    },
                ),
                Err(differential_execution_core::LaunchIndexError::WriteOutOfRange)
            );
        }
        Err(error) => assert_eq!(Some(error), None),
    }
    let planned_writes = ELEMENT_COUNT.checked_sub(SINGLE_THREAD);
    match planned_writes {
        Some(planned_writes) => assert_eq!(
            differential_execution_core::admit_disjoint_write_launch(
                differential_execution_core::LaunchGeometry {
                    workgroups_x: planned_writes,
                    threads_x: SINGLE_THREAD,
                    element_count: ELEMENT_COUNT,
                },
            ),
            Err(
                differential_execution_core::LaunchAdmissionError::CoverageMismatch {
                    planned: planned_writes,
                    required: ELEMENT_COUNT,
                },
            )
        ),
        None => assert_eq!(Some(SINGLE_THREAD), None),
    }
}

#[test]
fn transfer_state_accepts_only_exact_order() {
    assert_eq!(
        differential_execution_core::transition_transfer(
            differential_execution_core::TransferState::HostOwned,
            differential_execution_core::TransferAction::Upload,
        ),
        Ok(differential_execution_core::TransferState::DeviceResident)
    );
    assert_eq!(
        differential_execution_core::transition_transfer(
            differential_execution_core::TransferState::HostOwned,
            differential_execution_core::TransferAction::Download,
        ),
        Err(differential_execution_core::TransferTransitionError {
            state: differential_execution_core::TransferState::HostOwned,
            action: differential_execution_core::TransferAction::Download,
        })
    );
}
