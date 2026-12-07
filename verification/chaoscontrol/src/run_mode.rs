//! Entry-point mode selection for `kiln-chaos-guest`.
//!
//! The binary is dual-mode (KVM PID-1 guest loop vs. offline campaign CLI) plus
//! two diagnostic modes that always terminate. Selection is a pure function so
//! the precedence rules are unit tested without entering the infinite guest
//! loop: an explicit `--campaign` beats `is_in_vm()`/PID 1, and diagnostic
//! flags never fall through to the guest loop.

/// Flag selecting the deliberate-violation fail-closed gate.
pub const NEGATIVE_FAULT_FLAG: &str = "--negative-fault-check";
/// Flag selecting the `/dev/kvm` + guest readiness diagnostic.
pub const KVM_PREFLIGHT_FLAG: &str = "--kvm-preflight";
/// Flag explicitly selecting the offline campaign.
pub const CAMPAIGN_FLAG: &str = "--campaign";

/// What the binary should do for one invocation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RunMode {
    /// Run the continuous deterministic loop as a ChaosControl KVM guest.
    KvmGuest,
    /// Run the offline multi-seed campaign (default outside a VM).
    Campaign,
    /// Inject deliberate invariant violations and require a fail-closed verdict.
    NegativeFaultCheck,
    /// Report `/dev/kvm`, VM and vCPU readiness as JSON, then exit.
    KvmPreflight,
}

/// Choose the run mode from the CLI arguments (without argv[0]) and the
/// environment facts. Diagnostic modes take no other arguments and cannot be
/// combined with each other or with `--campaign`.
///
/// # Errors
///
/// Returns a message when diagnostic flags are combined with other arguments.
pub fn select_run_mode(args: &[String], pid1: bool, in_vm: bool) -> Result<RunMode, String> {
    let has = |flag: &str| args.iter().any(|arg| arg == flag);
    let negative = has(NEGATIVE_FAULT_FLAG);
    let preflight = has(KVM_PREFLIGHT_FLAG);
    let campaign = has(CAMPAIGN_FLAG);

    if negative || preflight {
        if negative && preflight {
            return Err(format!(
                "{NEGATIVE_FAULT_FLAG} and {KVM_PREFLIGHT_FLAG} are mutually exclusive"
            ));
        }
        let flag = if negative {
            NEGATIVE_FAULT_FLAG
        } else {
            KVM_PREFLIGHT_FLAG
        };
        if args.len() != 1 {
            return Err(format!("{flag} accepts no other arguments"));
        }
        return Ok(if negative {
            RunMode::NegativeFaultCheck
        } else {
            RunMode::KvmPreflight
        });
    }
    if !campaign && (pid1 || in_vm) {
        return Ok(RunMode::KvmGuest);
    }
    Ok(RunMode::Campaign)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|arg| (*arg).to_owned()).collect()
    }

    #[test]
    fn explicit_campaign_beats_vm_and_pid1() {
        for (pid1, in_vm) in [(true, false), (false, true), (true, true)] {
            assert_eq!(
                select_run_mode(&args(&["--campaign", "--seeds", "2"]), pid1, in_vm),
                Ok(RunMode::Campaign)
            );
        }
    }

    #[test]
    fn vm_or_pid1_without_campaign_selects_the_guest_loop() {
        assert_eq!(select_run_mode(&[], true, false), Ok(RunMode::KvmGuest));
        assert_eq!(select_run_mode(&[], false, true), Ok(RunMode::KvmGuest));
        assert_eq!(select_run_mode(&[], false, false), Ok(RunMode::Campaign));
    }

    #[test]
    fn diagnostic_modes_never_fall_through_to_the_guest_loop() {
        assert_eq!(
            select_run_mode(&args(&[KVM_PREFLIGHT_FLAG]), true, true),
            Ok(RunMode::KvmPreflight)
        );
        assert_eq!(
            select_run_mode(&args(&[NEGATIVE_FAULT_FLAG]), true, true),
            Ok(RunMode::NegativeFaultCheck)
        );
    }

    #[test]
    fn diagnostic_modes_reject_mixed_arguments() {
        for mixed in [
            args(&[KVM_PREFLIGHT_FLAG, NEGATIVE_FAULT_FLAG]),
            args(&[KVM_PREFLIGHT_FLAG, CAMPAIGN_FLAG]),
            args(&[NEGATIVE_FAULT_FLAG, "--seeds", "3"]),
        ] {
            assert!(select_run_mode(&mixed, false, false).is_err(), "{mixed:?}");
        }
    }
}
