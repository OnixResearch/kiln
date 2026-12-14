//! Role-segregated provider traits and the default fail-closed provider.

/// Admission, placement grant, and source fencing operations for guest moves.
pub trait GuestMoveAdmission {
    fn check_available(&self) -> Result<(), String>;

    fn resolve_source(
        &self,
        store: &mut kiln_implementer::Implementer,
        request: &kiln_fleet_core::guest_move::GuestMoveRequest,
        now_ms: u64,
    ) -> Result<kiln_fleet_core::guest_move::GuestMoveSource, String>;

    fn admit_destination(
        &self,
        service: &crate::api::Service,
        destination: &str,
        profile: &kiln_fleet_core::guest_move::GuestCompatibilityProfile,
    ) -> Result<kiln_fleet_core::guest_move::DestinationAdmission, String>;

    fn grant_destination_placement(
        &mut self,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
    ) -> Result<
        super::wire::ProviderStepReply<kiln_fleet_core::guest_move::DestinationPlacementGrant>,
        String,
    >;

    fn fence_source_resources(
        &mut self,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        grant: &kiln_fleet_core::guest_move::DestinationPlacementGrant,
    ) -> Result<super::wire::ProviderStepReply<kiln_types::ContentId>, String>;
}

/// Source pause, checkpoint capture, transfer, and destination restore operations.
pub trait GuestMoveSnapshot {
    fn pause_source(
        &mut self,
        effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
    ) -> Result<super::wire::ProviderStepReply<kiln_types::ContentId>, String>;

    fn capture_checkpoint(
        &mut self,
        effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
    ) -> Result<super::wire::ProviderStepReply<kiln_types::ContentId>, String>;

    fn transfer_checkpoint(
        &mut self,
        effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        checkpoint: &kiln_types::ContentId,
    ) -> Result<super::wire::ProviderStepReply<kiln_types::ContentId>, String>;

    fn restore_destination(
        &mut self,
        effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        grant: &kiln_fleet_core::guest_move::DestinationPlacementGrant,
    ) -> Result<super::wire::ProviderStepReply<kiln_types::ContentId>, String>;
}

/// Session reconnect, source retirement, reconciliation, and source rollback operations.
pub trait GuestMoveCutover {
    fn reconnect_restored_guest(
        &mut self,
        effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        grant: &kiln_fleet_core::guest_move::DestinationPlacementGrant,
    ) -> Result<
        super::wire::ProviderStepReply<kiln_fleet_core::guest_move::ReconnectConfirmation>,
        String,
    >;

    fn retire_source(
        &mut self,
        effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        grant: &kiln_fleet_core::guest_move::DestinationPlacementGrant,
        reconnect: &kiln_fleet_core::guest_move::ReconnectConfirmation,
    ) -> Result<super::wire::ProviderStepReply<kiln_types::ContentId>, String>;

    fn reconcile_native_step(
        &self,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        step: kiln_fleet_core::guest_move::GuestMoveStepKind,
    ) -> Result<kiln_fleet_core::guest_move::GuestMoveReconcileObservation, String>;

    /// Roll back a paused source guest (e.g. `PUT /api/v1/vm.resume`) after a
    /// confirmed post-pause failure and before destination restore succeeds.
    /// Never called on `LostReply` (`Uncertain`) to avoid split-brain.
    fn rollback_source(
        &mut self,
        _plan: &kiln_fleet_core::guest_move::GuestMovePlan,
    ) -> Result<super::wire::ProviderStepReply<kiln_types::ContentId>, String> {
        Ok(super::wire::ProviderStepReply::Failed {
            cause: "guest_move_rollback_unsupported: provider does not implement source rollback"
                .into(),
        })
    }
}

/// Port implemented by a qualified Aspen+Lattice+Cloud Hypervisor runtime
/// composition. The default implementation fails closed before any effect.
pub trait GuestMoveProvider: GuestMoveAdmission + GuestMoveSnapshot + GuestMoveCutover {}

impl<T: GuestMoveAdmission + GuestMoveSnapshot + GuestMoveCutover> GuestMoveProvider for T {}

#[derive(Clone, Debug, Default)]
pub struct UnavailableGuestMoveProvider;

impl UnavailableGuestMoveProvider {
    fn unavailable_error() -> String {
        "fleet_placement_unavailable: guest_move_unsupported: Aspen fence-guest-placement-ownership (Aspen #15) and Lattice reconnect-restored-guest-sessions are unavailable; failing closed before any effect".into()
    }
}

macro_rules! fail_closed_methods {
    () => {};
    (fn $name:ident ( &self $(, $arg:ident : $ty:ty)* $(,)? ) -> $ret:ty; $($rest:tt)*) => {
        fn $name(&self $(, $arg: $ty)*) -> $ret {
            Err(Self::unavailable_error())
        }
        fail_closed_methods! { $($rest)* }
    };
    (fn $name:ident ( &mut self $(, $arg:ident : $ty:ty)* $(,)? ) -> $ret:ty; $($rest:tt)*) => {
        fn $name(&mut self $(, $arg: $ty)*) -> $ret {
            Err(Self::unavailable_error())
        }
        fail_closed_methods! { $($rest)* }
    };
}

impl GuestMoveAdmission for UnavailableGuestMoveProvider {
    fail_closed_methods! {
        fn check_available(&self) -> Result<(), String>;
        fn resolve_source(
            &self,
            _store: &mut kiln_implementer::Implementer,
            _request: &kiln_fleet_core::guest_move::GuestMoveRequest,
            _now_ms: u64,
        ) -> Result<kiln_fleet_core::guest_move::GuestMoveSource, String>;
        fn admit_destination(
            &self,
            _service: &crate::api::Service,
            _destination: &str,
            _profile: &kiln_fleet_core::guest_move::GuestCompatibilityProfile,
        ) -> Result<kiln_fleet_core::guest_move::DestinationAdmission, String>;
        fn grant_destination_placement(
            &mut self,
            _plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        ) -> Result<
            super::wire::ProviderStepReply<kiln_fleet_core::guest_move::DestinationPlacementGrant>,
            String,
        >;
        fn fence_source_resources(
            &mut self,
            _plan: &kiln_fleet_core::guest_move::GuestMovePlan,
            _grant: &kiln_fleet_core::guest_move::DestinationPlacementGrant,
        ) -> Result<super::wire::ProviderStepReply<kiln_types::ContentId>, String>;
    }
}

impl GuestMoveSnapshot for UnavailableGuestMoveProvider {
    fail_closed_methods! {
        fn pause_source(
            &mut self,
            _effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
            _plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        ) -> Result<super::wire::ProviderStepReply<kiln_types::ContentId>, String>;
        fn capture_checkpoint(
            &mut self,
            _effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
            _plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        ) -> Result<super::wire::ProviderStepReply<kiln_types::ContentId>, String>;
        fn transfer_checkpoint(
            &mut self,
            _effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
            _plan: &kiln_fleet_core::guest_move::GuestMovePlan,
            _checkpoint: &kiln_types::ContentId,
        ) -> Result<super::wire::ProviderStepReply<kiln_types::ContentId>, String>;
        fn restore_destination(
            &mut self,
            _effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
            _plan: &kiln_fleet_core::guest_move::GuestMovePlan,
            _grant: &kiln_fleet_core::guest_move::DestinationPlacementGrant,
        ) -> Result<super::wire::ProviderStepReply<kiln_types::ContentId>, String>;
    }
}

impl GuestMoveCutover for UnavailableGuestMoveProvider {
    fail_closed_methods! {
        fn reconnect_restored_guest(
            &mut self,
            _effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
            _plan: &kiln_fleet_core::guest_move::GuestMovePlan,
            _grant: &kiln_fleet_core::guest_move::DestinationPlacementGrant,
        ) -> Result<
            super::wire::ProviderStepReply<kiln_fleet_core::guest_move::ReconnectConfirmation>,
            String,
        >;
        fn retire_source(
            &mut self,
            _effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
            _plan: &kiln_fleet_core::guest_move::GuestMovePlan,
            _grant: &kiln_fleet_core::guest_move::DestinationPlacementGrant,
            _reconnect: &kiln_fleet_core::guest_move::ReconnectConfirmation,
        ) -> Result<super::wire::ProviderStepReply<kiln_types::ContentId>, String>;
        fn reconcile_native_step(
            &self,
            _plan: &kiln_fleet_core::guest_move::GuestMovePlan,
            _step: kiln_fleet_core::guest_move::GuestMoveStepKind,
        ) -> Result<kiln_fleet_core::guest_move::GuestMoveReconcileObservation, String>;
        fn rollback_source(
            &mut self,
            _plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        ) -> Result<super::wire::ProviderStepReply<kiln_types::ContentId>, String>;
    }
}
