# Nickel contract, fixture, Cairn policy, and OnixOS pilot checks.
{
  self,
  system,
  pkgs,
  cohorts,
  copySource,
}:
let
  inherit (cohorts) cairnPackageFor;
in
{
  onixos-pilot-preparation =
    pkgs.runCommand "kiln-onixos-pilot-preparation"
      {
        nativeBuildInputs = [
          pkgs.nushell
        ];
      }
      ''
        nu ${self}/scripts/test-onixos-ci-closure.nu
        touch "$out"
      '';

  aspen-runtime-profile =
    pkgs.runCommand "kiln-aspen-runtime-profile" { nativeBuildInputs = [ pkgs.nickel ]; }
      ''
        ${copySource}
        nickel format --check \
          config/aspen-runtime-profile.ncl \
          config/fixtures/aspen-runtime-positive.ncl \
          config/fixtures/negative-aspen-runtime-*.ncl
        nickel export config/aspen-runtime-profile.ncl >/dev/null
        nickel export config/fixtures/aspen-runtime-positive.ncl >/dev/null
        for fixture in config/fixtures/negative-aspen-runtime-*.ncl; do
          if nickel export "$fixture" >/dev/null 2>&1; then
            echo "negative Aspen runtime fixture passed: $fixture" >&2
            exit 1
          fi
        done
        touch "$out"
      '';

  semantic-merge-fixtures =
    pkgs.runCommand "kiln-semantic-merge-fixtures"
      {
        nativeBuildInputs = [
          pkgs.diffutils
          pkgs.nickel
        ];
      }
      ''
        ${copySource}
        cd fixtures/semantic-merge
        nickel format --check *.ncl
        nickel export --format json quartet.ncl > "$TMPDIR/quartet.json"
        diff -u quartet.json "$TMPDIR/quartet.json"
        for fixture in negative-*.ncl; do
          if nickel export "$fixture" >/dev/null 2>&1; then
            echo "negative semantic merge fixture passed: $fixture" >&2
            exit 1
          fi
        done
        touch "$out"
      '';

  cairn-policy =
    pkgs.runCommand "kiln-cairn-policy"
      {
        nativeBuildInputs = [
          (cairnPackageFor system)
          pkgs.jq
          pkgs.nickel
          pkgs.nushell
        ];
      }
      ''
        ${copySource}
        CAIRN_POLICY=/nonexistent/lattice-default.json nu tests/cairn-workflow-policy.nu
        nu tests/import-pinned-source-pins.nu
        touch "$out"
      '';

  nickel =
    pkgs.runCommand "kiln-nickel"
      {
        nativeBuildInputs = [
          pkgs.diffutils
          pkgs.jq
          pkgs.nickel
          pkgs.nushell
        ];
      }
      ''
        ${copySource}
        nu scripts/check-nickel-fixtures.nu
        nu tests/imessage-receiver-profile.nu
        nickel format --check \
          config/radicle-nix-provider.ncl \
          config/radicle-workflow-shell.ncl \
          config/fixtures/negative-radicle-workflow-shell-*.ncl \
          config/unikernel-preboot-seccomp.ncl \
          config/fixtures/radicle-nix-provider-positive.ncl \
          config/fixtures/negative-radicle-nix-provider-zero-user.ncl \
          config/nix-build-profile.ncl \
          config/fixtures/nix-build-positive.ncl \
          config/observation-profile.ncl \
          config/fixtures/observation-positive.ncl \
          config/fixtures/negative-observation-*.ncl \
          config/web-service.ncl \
          config/web-worker.ncl \
          config/web-cache.ncl \
          config/web-workers.ncl \
          config/web-developer.ncl \
          config/fixtures/*web-cache*.ncl \
          config/fixtures/*web-workers*.ncl \
          config/fixtures/*web-worker-*.ncl \
          config/fixtures/*web-developer*.ncl \
          config/onixresearch-projects.ncl \
          config/web-systemd.ncl \
          config/web-access.ncl \
          config/web-automation.ncl \
          config/web-cobs.ncl \
          config/web-work.ncl \
          config/fixtures/*web-work-*.ncl \
          config/web-code-review.ncl \
          config/fixtures/*web-code-review-*.ncl \
          config/web-sources.ncl \
          config/fixtures/*web-access*.ncl \
          config/fixtures/*web-automation*.ncl \
          config/fixtures/*web-cobs*.ncl \
          config/fixtures/*web-sources*.ncl \
          config/fixtures/*web-systemd*.ncl \
          deployment/*.ncl \
          deployment/fixtures/*.ncl \
          config/fixtures/*web-service*.ncl \
          config/http-observation-profile.ncl \
          config/fixtures/http-observation-positive.ncl \
          config/fixtures/negative-http-observation-*.ncl \
          config/fixtures/ucan-observation-positive.ncl \
          config/fixtures/negative-ucan-*.ncl \
          config/iroh-observation-profile.ncl \
          config/fixtures/iroh-observation-positive.ncl \
          config/fixtures/negative-iroh-observation-*.ncl \
          config/patchgate-review.ncl \
          config/patchgate-review-job.ncl \
          config/fixtures/*patchgate-review*.ncl
        nickel export config/default.ncl >/dev/null
        nickel export --format json config/unikernel-preboot-seccomp.ncl > native-preboot-policy.json
        test "$(jq -r '.policy' native-preboot-policy.json)" = "kiln.native.preboot.v1"
        test "$(jq -r '.errno' native-preboot-policy.json)" = "1"
        jq -r '.syscalls | join(" ")' native-preboot-policy.json > native-preboot-syscalls.txt
        diff -u crates/kiln-hosted/src/unikernel-preboot-syscalls.txt native-preboot-syscalls.txt
        nickel export config/hosting-profile.ncl >/dev/null
        nickel export config/cob-profiles.ncl >/dev/null
        nickel export config/git-source-profile.ncl >/dev/null
        nickel export config/pijul-source-profile.ncl >/dev/null
        nickel export config/lattice-workflow-profile.ncl >/dev/null
        nickel export config/cairn-gate-profile.ncl >/dev/null
        nickel typecheck config/patchgate-review.ncl
        nickel typecheck config/patchgate-review-job.ncl
        nickel format --check config/patchgate-review.ncl config/patchgate-review-job.ncl config/fixtures/*patchgate-review*.ncl
        nickel export config/fixtures/patchgate-review-job-positive.ncl >/dev/null
        for fixture in config/fixtures/negative-patchgate-review-job-*.ncl; do
          if nickel export "$fixture" >/dev/null 2>&1; then
            echo "negative Patchgate job fixture passed: $fixture" >&2
            exit 1
          fi
        done
        nickel format --check config/hosted-*.ncl config/fixtures/*hosted*.ncl
        for profile in config/hosted-*.ncl; do
          nickel typecheck "$profile"
        done
        nickel export config/hosted-pipeline-example.ncl >/dev/null
        nickel export config/fixtures/hosted-pipeline-triggers-positive.ncl >/dev/null
        nickel export config/fixtures/hosted-service-positive.ncl >/dev/null
        nickel export config/fixtures/hosted-service-untrusted-positive.ncl >/dev/null
        nickel export config/fixtures/hosted-client-positive.ncl >/dev/null
        nickel typecheck config/hosted-lattice-job.ncl
        nickel export config/fixtures/hosted-lattice-job-positive.ncl >/dev/null
        nickel export config/fixtures/hosted-service-lattice-positive.ncl >/dev/null
        for fixture in config/fixtures/negative-hosted-service-*.ncl; do
          if nickel export "$fixture" >/dev/null 2>&1; then
            echo "negative hosted service fixture passed: $fixture" >&2
            exit 1
          fi
        done
        for fixture in config/fixtures/negative-hosted-lattice-job-*.ncl; do
          if nickel export "$fixture" >/dev/null 2>&1; then
            echo "negative hosted Lattice job fixture passed: $fixture" >&2
            exit 1
          fi
        done
        nickel typecheck config/web-service.ncl
        nickel typecheck config/web-worker.ncl
        nickel typecheck config/web-cache.ncl
        nickel typecheck config/web-workers.ncl
        nickel typecheck config/web-developer.ncl
        for fixture in config/fixtures/web-cache-*.ncl config/fixtures/web-workers-*.ncl config/fixtures/web-worker-*.ncl config/fixtures/web-developer-*.ncl; do
          nickel export "$fixture" >/dev/null
        done
        for fixture in config/fixtures/negative-web-cache-*.ncl config/fixtures/negative-web-workers-*.ncl config/fixtures/negative-web-worker-*.ncl config/fixtures/negative-web-developer-*.ncl; do
          if nickel export "$fixture" >/dev/null 2>&1; then
            echo "negative developer-loop fixture passed: $fixture" >&2
            exit 1
          fi
        done
        nickel export config/onixresearch-projects.ncl >/dev/null
        nickel typecheck config/web-systemd.ncl
        nickel typecheck config/web-cobs.ncl
        nickel export config/fixtures/web-access-positive.ncl >/dev/null
        for fixture in config/fixtures/negative-web-access-*.ncl; do
          if nickel export "$fixture" >/dev/null 2>&1; then
            echo "negative access fixture passed: $fixture" >&2
            exit 1
          fi
        done
        nickel export config/fixtures/web-automation-positive.ncl >/dev/null
        nickel export config/fixtures/web-automation-tag-positive.ncl >/dev/null
        nickel export config/fixtures/web-automation-untrusted-positive.ncl >/dev/null
        nickel export config/fixtures/web-cobs-positive.ncl >/dev/null
        nickel typecheck config/web-work.ncl
        nickel export config/fixtures/web-work-positive.ncl >/dev/null
        for fixture in config/fixtures/negative-web-work-*.ncl; do
          if nickel export "$fixture" >/dev/null 2>&1; then
            echo "negative work fixture passed: $fixture" >&2
            exit 1
          fi
        done
        nickel typecheck config/web-code-review.ncl
        nickel export config/fixtures/web-code-review-positive.ncl >/dev/null
        nickel export config/fixtures/web-code-review-delivery-positive.ncl >/dev/null
        nickel export config/fixtures/web-code-review-intake-positive.ncl >/dev/null
        nickel export config/fixtures/web-code-review-jujutsu-positive.ncl >/dev/null
        nickel export config/fixtures/web-code-review-speculative-positive.ncl >/dev/null
        nickel export config/fixtures/web-code-review-noise-positive.ncl >/dev/null
        for fixture in config/fixtures/negative-web-code-review-*.ncl; do
          if nickel export "$fixture" >/dev/null 2>&1; then
            echo "negative code review fixture passed: $fixture" >&2
            exit 1
          fi
        done
        nickel typecheck config/web-sources.ncl
        nickel export config/fixtures/web-sources-positive.ncl >/dev/null
        for fixture in config/fixtures/negative-web-sources-*.ncl; do
          if nickel export "$fixture" >/dev/null 2>&1; then
            echo "negative source fixture passed: $fixture" >&2
            exit 1
          fi
        done
        nickel export config/fixtures/web-systemd-positive.ncl >/dev/null
        nickel export deployment/fixtures/positive.ncl >/dev/null
        for fixture in deployment/fixtures/negative-*.ncl; do
          case "$fixture" in *negative-module-*) continue ;; esac
          if nickel export "$fixture" >/dev/null 2>&1; then
            echo "negative deployment fixture passed: $fixture" >&2
            exit 1
          fi
        done
        nickel export config/fixtures/web-service-positive.ncl >/dev/null
        nickel export config/fixtures/web-service-feeds-positive.ncl >/dev/null
        nickel export config/fixtures/web-service-monorepo-positive.ncl >/dev/null
        nickel export config/fixtures/web-service-untrusted-positive.ncl >/dev/null
        nickel export config/fixtures/web-service-retry-positive.ncl >/dev/null
        nickel export config/fixtures/web-service-patchgate.ncl >/dev/null
        for fixture in config/fixtures/negative-web-service-*.ncl config/fixtures/web-service-pause-negative.ncl config/fixtures/web-service-resume-negative.ncl; do
          if nickel export "$fixture" >/dev/null 2>&1; then
            echo "negative web service fixture passed: $fixture" >&2
            exit 1
          fi
        done
        nickel export config/fixtures/patchgate-review-positive.ncl >/dev/null
        nickel export config/mantle-build-profile.ncl >/dev/null
        nickel export config/nix-eval-jobs-profile.ncl >/dev/null
        nickel export --field profile config/nix-eval-jobs-onix-profile.ncl >/dev/null
        nickel typecheck config/onixos-ci-pilot-inputs.ncl
        nickel typecheck config/onixos-ci-pilot.ncl
        nickel typecheck config/radicle-ci.ncl
        nickel typecheck config/radicle-ci-worker.ncl
        nickel export config/fixtures/radicle-ci-positive.ncl >/dev/null
        nickel format --check config/radicle-ci.ncl config/radicle-ci-worker.ncl config/fixtures/*radicle-ci*.ncl
        nickel export config/observation-profile.ncl >/dev/null
        nickel export --format json config/observation-profile.ncl > observation-profile.json
        cmp observation-profile.json fixtures/observation/profile-v1.json
        nickel export config/http-observation-profile.ncl >/dev/null
        nickel export --format json config/http-observation-profile.ncl > http-observation-profile.json
        cmp http-observation-profile.json fixtures/http-observation/profile-v1.json
        nickel export config/fixtures/ucan-observation-positive.ncl >/dev/null
        nickel export --format json config/fixtures/ucan-observation-positive.ncl > ucan-observation-profile.json
        cmp ucan-observation-profile.json fixtures/http-observation/ucan-profile-v1.json
        nickel export config/iroh-observation-profile.ncl >/dev/null
        nickel export --format json config/iroh-observation-profile.ncl > iroh-observation-profile.json
        cmp iroh-observation-profile.json fixtures/iroh-observation/profile-v1.json
        nickel export config/nix-build-profile.ncl >/dev/null
        nickel export config/radicle-workflow-shell.ncl >/dev/null
        nickel typecheck config/iroh-workflow.ncl
        nickel export config/fixtures/iroh-workflow-positive.ncl >/dev/null
        nickel format --check config/iroh-workflow.ncl config/fixtures/*iroh-workflow*.ncl
        nickel typecheck config/github-contracts.ncl
        nickel typecheck config/github-ci.ncl
        nickel typecheck config/github-job.ncl
        # r[impl kiln.implementation.nickel_config] r[verify kiln.implementation.nickel_config.scenario.export] r[verify kiln.implementation.nickel_config.scenario.reject]
        nickel typecheck config/implementer-policy.ncl
        nickel typecheck config/implementer-enrollment.ncl
        nickel export config/fixtures/implementer-policy-positive.ncl >/dev/null
        nickel export config/fixtures/implementer-enrollment-positive.ncl >/dev/null
        for fixture in config/fixtures/negative-implementer-*.ncl; do
          if nickel export "$fixture" >/dev/null 2>&1; then
            echo "negative implementer policy fixture passed: $fixture" >&2
            exit 1
          fi
        done
        # r[impl kiln.implementation.lattice_cli.scenario.config] r[verify kiln.implementation.lattice_cli.scenario.config]
        nickel typecheck config/implementation-worker.ncl
        nickel export config/fixtures/implementation-worker-positive.ncl >/dev/null
        if nickel export config/fixtures/negative-implementation-worker-transport-v1.ncl >/dev/null 2>&1; then
          echo "negative implementation worker transport fixture passed" >&2
          exit 1
        fi
        nickel typecheck config/gitea-contracts.ncl
        nickel typecheck config/gitea-ci.ncl
        nickel typecheck config/gitea-job.ncl
        nickel export --format json fixtures/gitea/service-profile.ncl >/dev/null
        nickel export --format json fixtures/gitea/job-profile.ncl >/dev/null
        nickel format --check config/gitea-contracts.ncl config/gitea-ci.ncl config/gitea-job.ncl fixtures/gitea/*.ncl
        nickel export --format json fixtures/github/service-profile.ncl >/dev/null
        nickel export --format json fixtures/github/job-profile.ncl >/dev/null
        nickel typecheck config/tangled-contracts.ncl
        nickel typecheck config/tangled-spindle.ncl
        nickel format --check config/tangled-contracts.ncl config/tangled-spindle.ncl config/fixtures/*tangled*.ncl
        nickel export --format json config/fixtures/tangled-spindle-positive.ncl > tangled-spindle-profile.json
        cmp tangled-spindle-profile.json fixtures/tangled/spindle-profile.json
        for fixture in config/fixtures/negative-tangled-*.ncl; do
          if nickel export "$fixture" >/dev/null 2>&1; then
            echo "negative Tangled fixture passed: $fixture" >&2
            exit 1
          fi
        done
        nickel export config/radicle-source-profile.ncl >/dev/null
        nickel export config/radicle-status-profile.ncl >/dev/null
        nickel export config/radicle-mutation-profile.ncl >/dev/null
        nickel export config/stack-profiles.ncl >/dev/null
        nickel export config/cdevents-profile.ncl >/dev/null
        nickel export config/opentelemetry-profile.ncl >/dev/null
        nickel export config/valence-profile.ncl >/dev/null
        nickel export config/webhook-profile.ncl >/dev/null
        nickel export config/sqlite-profile.ncl >/dev/null
        nickel export config/aspen-runtime-profile.ncl >/dev/null
        nickel export config/celld-profile.ncl >/dev/null
        nickel export config/celld-wrangler.ncl >/dev/null
        nickel export config/fixtures/celld-positive.ncl >/dev/null
        nickel export config/fixtures/aspen-runtime-positive.ncl >/dev/null
        nickel export config/fixtures/git-source-positive.ncl >/dev/null
        nickel export config/fixtures/pijul-source-positive.ncl >/dev/null
        nickel export config/fixtures/lattice-workflow-positive.ncl >/dev/null
        nickel export config/fixtures/cairn-gate-positive.ncl >/dev/null
        nickel export config/fixtures/mantle-build-positive.ncl >/dev/null
        nickel export config/fixtures/nix-eval-jobs-positive.ncl >/dev/null
        nickel export config/fixtures/observation-positive.ncl >/dev/null
        nickel export config/fixtures/http-observation-positive.ncl >/dev/null
        nickel export config/fixtures/iroh-observation-positive.ncl >/dev/null
        nickel export config/fixtures/nix-build-positive.ncl >/dev/null
        nickel export config/fixtures/radicle-workflow-positive.ncl >/dev/null
        nickel export config/fixtures/radicle-source-positive.ncl >/dev/null
        nickel export config/fixtures/radicle-status-positive.ncl >/dev/null
        nickel export config/fixtures/radicle-mutation-positive.ncl >/dev/null
        nickel export config/fixtures/radicle-nix-provider-positive.ncl >/dev/null
        nickel export config/fixtures/cairn-cob-external.ncl >/dev/null
        nickel export fixtures/radicle-source-contract/positive/receipt.ncl >/dev/null
        # r[verify kiln.radicle.canonical_source.evidence.scenario.links]
        nickel export fixtures/radicle-source-contract/positive/canonical-receipt.ncl >/dev/null
        for fixture in fixtures/radicle-source-contract/negative/*.ncl; do
          if nickel export "$fixture" >/dev/null 2>&1; then
            echo "negative Radicle source contract fixture passed: $fixture" >&2
            exit 1
          fi
        done
        nickel export fixtures/lattice/workflow-contract/70496e67c7fd4a8b05914161a8e09de2759bebc8/source.ncl >/dev/null
        nickel export fixtures/cairn/gate-contract/15f00875562025e7ea7e0d1f4af24d1a2e2ac06f/source.ncl >/dev/null
        nickel export fixtures/cairn/gate-machine/15f00875562025e7ea7e0d1f4af24d1a2e2ac06f/source.ncl >/dev/null
        nickel export fixtures/mantle/build-contract/d75158b00b080535f2ffea12430665ca3d57ea82/source.ncl >/dev/null
        nickel export evidence/publication-candidate.ncl >/dev/null
        nickel export evidence/publication-receipt.ncl >/dev/null
        nickel export evidence/release-input.ncl >/dev/null
        for fixture in config/fixtures/negative-*.ncl; do
          if nickel export "$fixture" >/dev/null 2>&1; then
            echo "negative Nickel fixture passed: $fixture" >&2
            exit 1
          fi
        done
        touch "$out"
      '';
}
