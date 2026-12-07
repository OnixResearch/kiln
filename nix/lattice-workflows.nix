# Lattice verification wave orchestration checks and runners (zero Python/POSIX).
# r[impl kiln.build.modular_flake_cache]
{
  root,
  nixpkgs,
}:
let
  waveGateWorkflow = root + "/workflows/kiln-wave-gate.ncl";
  factoryLoopWorkflow = root + "/workflows/kiln-factory-loop.ncl";
  verify100xWorkflow = root + "/workflows/kiln-100x-verify.ncl";
  distributedAspenWorkflow = root + "/workflows/kiln-distributed-aspen.ncl";
  workflowScriptsDir = root + "/workflows/scripts";

  # Pure Nushell verifier for Lattice Nickel workflows and their Nushell scripts
  verifyWorkflowsScriptFor =
    pkgs:
    pkgs.writeText "verify-lattice-workflows.nu" ''
      def verify-workflow [
        workflow_path: string
        expected_name: string
        out_json: string
      ] {
        ^${pkgs.nickel}/bin/nickel typecheck $workflow_path
        let exported = (^${pkgs.nickel}/bin/nickel export --format json $workflow_path)
        $exported | save --force $out_json
        let doc = ($exported | from json)

        let actual_name = ($doc.meta?.name? | default "")
        if $actual_name != $expected_name {
          error make { msg: $"workflow ($workflow_path) meta.name = '($actual_name)', expected '($expected_name)'" }
        }
        let nodes = ($doc.nodes? | default [])
        let edges = ($doc.edges? | default [])
        let configs = ($doc.configs? | default [])
        if ($nodes | is-empty) or ($edges | is-empty) or ($configs | is-empty) {
          error make { msg: $"workflow ($expected_name) must define non-empty nodes, edges, and configs" }
        }
        print $"PASS: ($expected_name) \(nodes=($nodes | length), edges=($edges | length), configs=($configs | length)\)"
      }

      def main [out_dir: string] {
        mkdir $out_dir
        verify-workflow "${waveGateWorkflow}" "kiln-wave-gate" ($out_dir | path join "kiln-wave-gate.json")
        verify-workflow "${factoryLoopWorkflow}" "kiln-factory-loop" ($out_dir | path join "kiln-factory-loop.json")
        verify-workflow "${verify100xWorkflow}" "kiln-100x-verify" ($out_dir | path join "kiln-100x-verify.json")
        verify-workflow "${distributedAspenWorkflow}" "kiln-distributed-aspen" ($out_dir | path join "kiln-distributed-aspen.json")

        let required_scripts = [
          "wave-gate-bundle.nu"
          "wave-gate-astra.nu"
          "wave-gate-verdict.nu"
          "factory-loop.nu"
          "verify-100x-preflight.nu"
          "verify-100x-conformance.nu"
          "verify-100x-diff-parity.nu"
          "verify-100x-chaoscontrol.nu"
          "verify-100x-benchmarks.nu"
          "verify-100x-verdict.nu"
          "distributed-aspen-discover.nu"
          "distributed-aspen-plan.nu"
          "distributed-aspen-realize.nu"
          "distributed-aspen-verdict.nu"
        ]
        for script_name in $required_scripts {
          let script_path = ("${workflowScriptsDir}" | path join $script_name)
          if not ($script_path | path exists) {
            error make { msg: $"missing required Lattice workflow script: ($script_path)" }
          }
          nu-check $script_path
          print $"PASS: nu-check ($script_name)"
        }
      }
    '';

  waveWorkflowsCheckFor =
    system:
    let
      pkgs = import nixpkgs { inherit system; };
      verifyScript = verifyWorkflowsScriptFor pkgs;
    in
    pkgs.runCommand "kiln-lattice-wave-workflows"
      {
        nativeBuildInputs = [
          pkgs.nickel
          pkgs.nushell
        ];
        meta.description = "Validate Lattice wave-gate and factory-loop Nickel workflows and Nushell scripts";
      }
      ''
        ${pkgs.nushell}/bin/nu ${verifyScript} "$out"
      '';

  mkWorkflowRunnerFor =
    system:
    {
      name,
      workflowFile,
      storeWorkflow,
      description,
    }:
    let
      pkgs = import nixpkgs { inherit system; };
      nuScript = pkgs.writeText "${name}.nu" ''
        #!${pkgs.nushell}/bin/nu

        def resolve-workflow []: nothing -> string {
          let local_path = ($env.PWD | path join "workflows" "${workflowFile}")
          if ($local_path | path exists) {
            $local_path
          } else {
            "${storeWorkflow}"
          }
        }

        def main [--check] {
          let wf = (resolve-workflow)
          if $check {
            ^${pkgs.nickel}/bin/nickel typecheck $wf
            let exported = (^${pkgs.nickel}/bin/nickel export --format json $wf | from json)
            print $"OK: ($exported.meta.name) \(($wf)\)"
            return
          }
          let lattice_bin = (which lattice | get -o 0.path | default "")
          if ($lattice_bin | is-empty) {
            error make { msg: "lattice binary not found on PATH; pass --check to validate the workflow offline" }
          }
          ^$lattice_bin import $wf
          ^$lattice_bin authority inspect "${name}"
          ^$lattice_bin run --allow-local-effects "${name}"
        }
      '';
    in
    pkgs.runCommand name
      {
        meta = {
          inherit description;
          mainProgram = name;
        };
      }
      ''
        install -Dm755 ${nuScript} "$out/bin/${name}"
      '';

  waveGatePackageFor =
    system:
    mkWorkflowRunnerFor system {
      name = "kiln-wave-gate";
      workflowFile = "kiln-wave-gate.ncl";
      storeWorkflow = waveGateWorkflow;
      description = "Run or validate the Lattice 3-node kiln-wave-gate verification workflow";
    };

  factoryLoopPackageFor =
    system:
    mkWorkflowRunnerFor system {
      name = "kiln-factory-loop";
      workflowFile = "kiln-factory-loop.ncl";
      storeWorkflow = factoryLoopWorkflow;
      description = "Run or validate the Lattice 14-node kiln-factory-loop autonomous factory workflow";
    };

  verify100xPackageFor =
    system:
    mkWorkflowRunnerFor system {
      name = "kiln-100x-verify";
      workflowFile = "kiln-100x-verify.ncl";
      storeWorkflow = verify100xWorkflow;
      description = "Run or validate the Lattice 7-node kiln-100x-verify parallel verification and benchmark workflow";
    };

  distributedAspenPackageFor =
    system:
    mkWorkflowRunnerFor system {
      name = "kiln-distributed-aspen";
      workflowFile = "kiln-distributed-aspen.ncl";
      storeWorkflow = distributedAspenWorkflow;
      description = "Run or validate the Lattice 4-node kiln-distributed-aspen elastic autoscaling and multi-host placement workflow";
    };
in
{
  inherit
    waveWorkflowsCheckFor
    waveGatePackageFor
    factoryLoopPackageFor
    verify100xPackageFor
    distributedAspenPackageFor
    ;
}
