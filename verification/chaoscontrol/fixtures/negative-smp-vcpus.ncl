# Negative Nickel fixture: SMP vcpus = 2 violates ChaosControl's strict
# single-vCPU determinism contract and must be rejected by vmm-contract.ncl.
let Contract = import "../vmm-contract.ncl" in
let Base = import "../vmm-runner.ncl" in
(Base & { vmm = { vcpus | force = 2 } }) | Contract.KvmGuestRunnerConfig
