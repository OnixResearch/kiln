//! Dispatcher struct, lifecycle initialization, and bounded tick loop.

pub(crate) mod converge;
mod init;
pub(crate) mod occupancy;
pub(crate) mod sessions;
pub(crate) mod sweep;

/// What one tick did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TickReport {
    pub free_slots: u32,
    pub planned: Vec<kiln_fleet_core::FleetEffect>,
    pub performed: Vec<kiln_fleet_core::FleetEffect>,
}

/// Bounded queue of deferred items collected during one dispatch tick.
#[derive(Debug, Default)]
pub(crate) struct DeferredQueue {
    items: Vec<crate::controls::DeferredItem>,
}

impl DeferredQueue {
    pub(crate) fn new() -> Self {
        Self { items: Vec::new() }
    }

    pub(crate) fn push(&mut self, item: crate::controls::DeferredItem) {
        self.items.push(item);
    }

    pub(crate) fn into_vec(self) -> Vec<crate::controls::DeferredItem> {
        self.items
    }
}

/// The dispatch thread's state. It owns its own store connection.
#[derive(Debug)]
pub struct Dispatcher {
    pub(crate) service: std::sync::Arc<crate::api::Service>,
    pub(crate) store: kiln_implementer::Implementer,
    pub(crate) herdr: Option<kiln_adapter_herdr::HerdrClient>,
    pub(crate) capturer: Option<crate::capture::Capturer>,
    pub(crate) pressure_sampler: crate::telemetry::PressureSampler,
    pub(crate) last_deferred: Vec<(String, String)>,
    pub(crate) reconciler: crate::reconcile_exec::ReconcileExecutor,
    pub(crate) last_cairn_import_ms: Option<u64>,
}

impl Dispatcher {
    /// Load the inventory when dispatch is enabled and open the store.
    ///
    /// # Errors
    /// Returns an inventory, store or cross-configuration diagnostic.
    pub fn new(service: std::sync::Arc<crate::api::Service>) -> Result<Self, String> {
        let config = std::sync::Arc::clone(&service.config);
        let (herdr, capturer) = if config.dispatch.enabled {
            init::load_herdr_and_capturer(&config)?
        } else {
            (None, None)
        };
        let store = service.store.open_coordinator()?;
        if let Some(client) = &herdr {
            service.set_herdr(client.clone());
        }
        let reconciler = crate::reconcile_exec::ReconcileExecutor::new_dry_run(&config.machine);
        Ok(Self {
            store,
            service,
            herdr,
            capturer,
            pressure_sampler: crate::telemetry::PressureSampler::default(),
            last_deferred: Vec::new(),
            reconciler,
            last_cairn_import_ms: None,
        })
    }

    /// Replace the reconciliation [`crate::reconcile_exec::DeployDriver`] (defaults to dry-run).
    pub fn set_reconcile_driver(
        &mut self,
        driver: std::sync::Arc<dyn crate::reconcile_exec::DeployDriver>,
    ) {
        self.reconciler.set_driver(driver);
    }

    /// Enable or disable live host `/proc` and SSH resource pressure sampling.
    /// Enabled by default in production; hermetic dispatch tests disable it so
    /// builder machine load cannot make deterministic tests flaky.
    pub fn set_pressure_sampling_enabled(&mut self, is_enabled: bool) {
        self.pressure_sampler.set_enabled(is_enabled);
    }

    /// Tick on the configured cadence up to [`super::helpers::constants::MAX_DISPATCH_TICKS`].
    pub fn run(mut self) {
        for _ in 0..super::helpers::constants::MAX_DISPATCH_TICKS {
            let now_ms = (self.service.clock)();
            match self.tick(now_ms) {
                Ok(report) if !report.performed.is_empty() => {
                    self.service.notify_watch();
                    crate::log::info(
                        "dispatch.tick",
                        super::helpers::format::bounded_tick_log_fields(
                            report.free_slots,
                            &report.performed,
                        ),
                    );
                }
                Ok(_) => {}
                Err(error) => crate::log::warn(
                    "dispatch.tick_failed",
                    serde_json::json!({ "error": super::helpers::format::bounded_reason(&error) }),
                ),
            }
            let tick_ms = self
                .service
                .live_policy_snapshot()
                .tick_ms
                .unwrap_or(self.service.config.policy.tick_ms);
            std::thread::sleep(std::time::Duration::from_millis(tick_ms));
        }
    }

    // r[impl kiln.fleet.dispatch]
    /// One tick at `now_ms`.
    ///
    /// # Errors
    /// Returns a store diagnostic that stopped the tick.
    pub fn tick(&mut self, now_ms: u64) -> Result<TickReport, String> {
        let config = std::sync::Arc::clone(&self.service.config);
        let live_policy = self.service.live_policy_snapshot();
        if self.herdr.is_some() {
            self.recover_expired(now_ms)?;
        }
        let (window, foreign) = self.read_swarm_foreign(now_ms);
        self.claim_expiry_pass(
            now_ms,
            &config.machine,
            foreign.as_deref().unwrap_or_default(),
        )?;
        self.mirror_swarm_claims(window.as_deref())?;
        if config.dispatch.cairn_auto_import {
            self.cairn_auto_import_step(now_ms);
        }
        if live_policy.autonomous_reconcile {
            self.autonomous_reconcile_step(now_ms, foreign.as_deref().unwrap_or_default());
        }
        let Some(herdr) = self.herdr.clone() else {
            self.service
                .record_tick_summary(crate::controls::summarize_tick(
                    now_ms,
                    0,
                    0_u64,
                    0_u64,
                    Vec::new(),
                ));
            return Ok(TickReport::default());
        };
        self.dispatch_herdr_tick(&herdr, &config, &live_policy, foreign.as_deref(), now_ms)
    }

    fn dispatch_herdr_tick(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        config: &crate::config::FleetConfig,
        live_policy: &kiln_fleet_core::live_policy::LivePolicyState,
        foreign: Option<&[kiln_fleet_core::ForeignClaim]>,
        now_ms: u64,
    ) -> Result<TickReport, String> {
        self.poll_active_agents(herdr, now_ms)?;
        let controls = self.service.controls_snapshot();
        let is_dispatch_paused = controls.dispatch_pause.paused;
        let snapshot = self.observe_host_load(herdr, config, live_policy, &controls, now_ms);
        let free_slots = if is_dispatch_paused {
            0
        } else {
            snapshot.raw_free_slots
        };
        let policy = config.policy.fleet();
        let planned = self.store.fleet_plan(now_ms, free_slots, &policy)?;
        let mut deferred_items = DeferredQueue::new();
        record_global_deferral(
            &mut deferred_items,
            &controls,
            &snapshot,
            is_dispatch_paused,
        );
        let performed = self.execute_planned_effects(
            herdr,
            &planned,
            is_dispatch_paused,
            &super::effects::EffectContext {
                now_ms,
                occupancy: &snapshot.dispatch_occupancy,
                foreign,
            },
            &mut deferred_items,
        );
        self.store
            .fleet_record_issued_with_policy(now_ms, free_slots, &performed, &policy)?;
        self.service
            .record_tick_summary(crate::controls::summarize_tick(
                now_ms,
                free_slots,
                planned.len(),
                performed.len(),
                deferred_items.into_vec(),
            ));
        Ok(TickReport {
            free_slots,
            planned,
            performed,
        })
    }

    fn execute_planned_effects(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        planned: &[kiln_fleet_core::FleetEffect],
        is_dispatch_paused: bool,
        context: &super::effects::EffectContext<'_>,
        deferred_items: &mut DeferredQueue,
    ) -> Vec<kiln_fleet_core::FleetEffect> {
        let mut performed = Vec::with_capacity(planned.len());
        for effect in planned {
            if is_dispatch_paused
                && matches!(
                    effect,
                    kiln_fleet_core::FleetEffect::ClaimNext
                        | kiln_fleet_core::FleetEffect::Place { .. }
                )
            {
                continue;
            }
            if self.perform(herdr, effect, context, deferred_items) {
                performed.push(effect.clone());
            }
        }
        performed
    }
}

fn record_global_deferral(
    deferred_items: &mut DeferredQueue,
    controls: &crate::controls::FleetControls,
    snapshot: &occupancy::LoadSnapshot,
    is_dispatch_paused: bool,
) {
    if is_dispatch_paused {
        let reason = controls.dispatch_pause.reason.as_deref().map_or_else(
            || "dispatch is paused".to_owned(),
            |reason| format!("dispatch is paused: {reason}"),
        );
        deferred_items.push(crate::controls::DeferredItem { work: None, reason });
    } else if snapshot.raw_free_slots == 0 && snapshot.total_unfiltered_slots > 0 {
        deferred_items.push(crate::controls::DeferredItem {
            work: None,
            reason: "all available machines are draining".to_owned(),
        });
    }
}
