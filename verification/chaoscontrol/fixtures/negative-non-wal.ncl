# Negative Nickel fixture: omitting microvm-worker coverage and disabling WAL
# journal mode must be rejected by vmm-contract.ncl.
let Contract = import "../vmm-contract.ncl" in
let Base = import "../vmm-runner.ncl" in
(Base & {
  guest = {
    storage = {
      journal_mode | force = "DELETE",
    },
  },
}) | Contract.KvmGuestRunnerConfig
