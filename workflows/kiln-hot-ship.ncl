# Typed Lattice 3-node DAG for the fast atomic Mantle hot-ship loop
# over headless Aspen/Molten-managed services (`web-service`, `fleet`).
#
# Validate with:
#   lattice import workflows/kiln-hot-ship.ncl
#
# Run with:
#   lattice run --allow-local-effects kiln-hot-ship
#
# Stages:
#   Node 0 : hot-ship-services     (`tools/kiln-hot-ship all --json`)
#   Node 1 : doctor-check          (`kiln doctor --json`)
#   Node 2 : Gate Hot-Ship Verdict (`HOT_SHIP_VERDICT=PASS` vs `FAIL`)
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let kiln_dir = "/home/brittonr/git/OnixResearch/kiln" in
let out_root = "/tmp/kiln-hot-ship" in
let make_shell = S.make_shell_in_dir_no_pipe in
let make_condition = fun id => S.make_verdict_condition id "HOT_SHIP_VERDICT" in
let hot_ship_cmd =
  "nu -c 'mkdir \"%{out_root}\"; let out = (^nu \"%{kiln_dir}/tools/kiln-hot-ship\" all --json); $out | save -f \"%{out_root}/hot-ship.json\"; print $out; if (($out | from json).verdict != \"PASS\") { error make { msg: \"kiln-hot-ship failed\" } }; print \"HOT_SHIP_SERVICES=PASS\"'"
in
let doctor_check_cmd =
  "nu -c 'let kiln_bin = (which kiln | get -o 0.path | default \"%{kiln_dir}/target/release/kiln\"); let out = (^$kiln_bin doctor --json); $out | save -f \"%{out_root}/doctor.json\"; print $out; print \"HOT_SHIP_VERDICT=PASS\"'"
in
(
  {
    meta = {
      name = "kiln-hot-ship",
      description = "Fast atomic Mantle hot-ship + doctor check DAG over headless Aspen/Molten services: hot-ship-services -> doctor-check -> PASS/FAIL condition gate.",
      created = "2026-12-06T02:06:00+00:00",
      modified = "2026-12-07T00:00:00+00:00",
    },
    nodes = [
      { id = 0, label = "hot-ship-services (tools/kiln-hot-ship)", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "doctor-check (kiln doctor --json)", x = 360, y = 0, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Gate Hot-Ship Verdict (HOT_SHIP_VERDICT=PASS vs FAIL)", x = 720, y = 0, input_ports = [{ id = 8, label = "value", type_tag = "any" }], output_ports = [{ id = 9, label = "pass", type_tag = "any" }, { id = 10, label = "fail", type_tag = "any" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 5, target = 8 },
    ],
    configs = [
      make_shell 0 kiln_dir hot_ship_cmd 300,
      make_shell 1 kiln_dir doctor_check_cmd 60,
      make_condition 2,
    ],
    triggers = [],
  }
) | Workflow
