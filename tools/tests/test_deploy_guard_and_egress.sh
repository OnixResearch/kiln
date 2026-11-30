#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
DEPLOY_GUARD_NIX="$REPO_ROOT/nix/modules/deploy-guard.nix"
BUILD_EGRESS_NIX="$REPO_ROOT/nix/modules/build-egress.nix"
ALERTS_YML="$REPO_ROOT/nix/monitoring/kiln-alerts.yml"
CLAN_SERVICE_NIX="$REPO_ROOT/nix/clan-services/kiln/default.nix"

TMP_ROOT="$(mktemp -d)"
trap 'rm -rf "$TMP_ROOT"' EXIT

EXTRACT_DIR="$TMP_ROOT/scripts"
BIN_DIR="$TMP_ROOT/bin"
STATE_DIR="$TMP_ROOT/guard-state"
IPT_STATE="$TMP_ROOT/ipt-state"
mkdir -p "$EXTRACT_DIR" "$BIN_DIR" "$STATE_DIR" "$IPT_STATE"

# Extract exact script bodies from Nix modules using Python (preserving exact code).
python3 - "$DEPLOY_GUARD_NIX" "$BUILD_EGRESS_NIX" "$EXTRACT_DIR" <<'PY'
import pathlib, re, sys

deploy_nix = pathlib.Path(sys.argv[1]).read_text(encoding="utf-8")
egress_nix = pathlib.Path(sys.argv[2]).read_text(encoding="utf-8")
out_dir = pathlib.Path(sys.argv[3])

def extract_all(text: str) -> None:
    pat = re.compile(
        r"# === BEGIN SCRIPT: ([A-Za-z0-9_-]+) ===\n(.*?)# === END SCRIPT: \1 ===",
        re.DOTALL,
    )
    for m in pat.finditer(text):
        name, body = m.group(1), m.group(2)
        lines = body.splitlines()
        # Dedent common leading spaces from Nix indented multiline string
        non_empty = [ln for ln in lines if ln.strip()]
        indent = min(len(ln) - len(ln.lstrip(" ")) for ln in non_empty) if non_empty else 0
        dedented = "\n".join(ln[indent:] if len(ln) >= indent else ln for ln in lines)
        # Unescape Nix '' string escapes
        unescaped = dedented.replace("''${", "${").replace("'''", "''")
        target = out_dir / name
        target.write_text("#!/usr/bin/env bash\n" + unescaped + "\n", encoding="utf-8")
        target.chmod(0o755)

extract_all(deploy_nix)
extract_all(egress_nix)
PY

for s in kiln-deploy-guard-arm kiln-deploy-guard-confirm kiln-deploy-guard-revert kiln-nixbld-egress; do
  if [ ! -x "$EXTRACT_DIR/$s" ]; then
    echo "FAIL: missing extracted script $s" >&2
    exit 1
  fi
  bash -n "$EXTRACT_DIR/$s"
done
echo "PASS: extracted and syntax-checked all 4 shell scripts"

# Create fake system stubs for rootless testing
FAKE_LOG="$TMP_ROOT/calls.log"
FAKE_CURL_DIR="$TMP_ROOT/curl"
FAKE_SYSTEMD_MARKER="$TMP_ROOT/systemd-active"
FAKE_SYS_PROFILE="$TMP_ROOT/system-profile"
FAKE_CURRENT_SYS="$TMP_ROOT/current-system"
PREV_GEN="$TMP_ROOT/gen-prev"
NEW_GEN="$TMP_ROOT/gen-new"
mkdir -p "$FAKE_CURL_DIR" "$FAKE_SYSTEMD_MARKER" "$PREV_GEN/bin" "$NEW_GEN/bin"
ln -s "$PREV_GEN" "$FAKE_CURRENT_SYS"
ln -s "$PREV_GEN" "$FAKE_SYS_PROFILE"

cat > "$PREV_GEN/bin/switch-to-configuration" <<EOF
#!/usr/bin/env bash
set -euo pipefail
printf 'switch-to-configuration %s REVERTING=%s\n' "\$1" "\${KILN_DEPLOY_GUARD_REVERTING:-0}" >> "$FAKE_LOG"
ln -sfn "$PREV_GEN" "$FAKE_CURRENT_SYS"
EOF
chmod +x "$PREV_GEN/bin/switch-to-configuration"

cat > "$NEW_GEN/bin/switch-to-configuration" <<EOF
#!/usr/bin/env bash
set -euo pipefail
printf 'new-switch-to-configuration %s\n' "\$1" >> "$FAKE_LOG"
EOF
chmod +x "$NEW_GEN/bin/switch-to-configuration"

cat > "$BIN_DIR/systemctl" <<EOF
#!/usr/bin/env bash
set -euo pipefail
printf 'systemctl %s\n' "\$*" >> "$FAKE_LOG"
case "\${1:-}" in
  is-system-running)
    printf '%s\n' "\${FAKE_SYS_RUNNING:-running}"
    if [ "\${FAKE_SYS_RUNNING:-running}" = "running" ]; then
      exit 0
    fi
    exit 1
    ;;
  --failed)
    if [ -n "\${FAKE_FAILED_UNITS:-}" ]; then
      printf '%b' "\$FAKE_FAILED_UNITS"
    fi
    exit 0
    ;;
  is-active)
    unit="\${2:-}"
    if [ "\$unit" = "\${FAKE_FAIL_UNIT:-}" ]; then
      echo "failed"
      exit 3
    fi
    echo "active"
    exit 0
    ;;
  stop|reset-failed)
    exit 0
    ;;
  *)
    exit 0
    ;;
esac
EOF
chmod +x "$BIN_DIR/systemctl"

cat > "$BIN_DIR/systemd-run" <<EOF
#!/usr/bin/env bash
set -euo pipefail
printf 'systemd-run %s\n' "\$*" >> "$FAKE_LOG"
EOF
chmod +x "$BIN_DIR/systemd-run"

cat > "$BIN_DIR/nix-env" <<EOF
#!/usr/bin/env bash
set -euo pipefail
printf 'nix-env %s\n' "\$*" >> "$FAKE_LOG"
if [ "\${1:-}" = "-p" ] && [ "\${3:-}" = "--set" ]; then
  ln -sfn "\$4" "\$2"
fi
EOF
chmod +x "$BIN_DIR/nix-env"

cat > "$BIN_DIR/curl" <<EOF
#!/usr/bin/env bash
set -euo pipefail
printf 'curl %s\n' "\$*" >> "$FAKE_LOG"
payload=""
url=""
while [ "\$#" -gt 0 ]; do
  case "\$1" in
    -d) payload="\$2"; shift 2 ;;
    -H|-m|-X) shift 2 ;;
    -*) shift ;;
    *) url="\$1"; shift ;;
  esac
done
idx=\$(ls -1 "$FAKE_CURL_DIR" | wc -l | tr -d ' ')
printf '%s\n%s\n' "\$url" "\$payload" > "$FAKE_CURL_DIR/req-\$idx.txt"
EOF
chmod +x "$BIN_DIR/curl"

# Fake iptables and ip6tables tracking chain + OUTPUT jump state
make_iptables_stub() {
  local name="$1"
  cat > "$BIN_DIR/$name" <<EOF
#!/usr/bin/env bash
set -euo pipefail
printf '%s %s\n' "$name" "\$*" >> "$FAKE_LOG"
# Strip leading -w
if [ "\${1:-}" = "-w" ]; then shift; fi
op="\${1:-}"
chain="\${2:-}"
case "\$op" in
  -N)
    if [ -f "$IPT_STATE/${name}_\${chain}.chain" ]; then exit 1; fi
    : > "$IPT_STATE/${name}_\${chain}.chain"
    ;;
  -F)
    [ -f "$IPT_STATE/${name}_\${chain}.chain" ] || exit 1
    : > "$IPT_STATE/${name}_\${chain}.rules"
    ;;
  -X)
    [ -f "$IPT_STATE/${name}_\${chain}.chain" ] || exit 1
    rm -f "$IPT_STATE/${name}_\${chain}.chain" "$IPT_STATE/${name}_\${chain}.rules"
    ;;
  -A)
    printf '%s\n' "\$*" >> "$IPT_STATE/${name}_\${chain}.rules"
    ;;
  -C)
    # Check jump rule in OUTPUT
    shift # -C
    spec="\$*"
    grep -Fxq "\$spec" "$IPT_STATE/${name}_OUTPUT.jumps" 2>/dev/null
    ;;
  -I)
    # -I OUTPUT 1 <rest>
    shift # -I
    tbl="\$1"; shift
    pos="\$1"; shift
    spec="\$tbl \$*"
    printf '%s\n' "\$spec" >> "$IPT_STATE/${name}_OUTPUT.jumps"
    ;;
  -D)
    shift # -D
    spec="\$*"
    if [ -f "$IPT_STATE/${name}_OUTPUT.jumps" ]; then
      grep -Fxv "\$spec" "$IPT_STATE/${name}_OUTPUT.jumps" > "$IPT_STATE/${name}_OUTPUT.jumps.tmp" || true
      mv "$IPT_STATE/${name}_OUTPUT.jumps.tmp" "$IPT_STATE/${name}_OUTPUT.jumps"
    fi
    ;;
esac
EOF
  chmod +x "$BIN_DIR/$name"
}
make_iptables_stub iptables
make_iptables_stub ip6tables

export PATH="$BIN_DIR:$PATH"
export KILN_DEPLOY_GUARD_STATE_DIR="$STATE_DIR"
export KILN_SYSTEM_PROFILE="$FAKE_SYS_PROFILE"
export KILN_CURRENT_SYSTEM="$FAKE_CURRENT_SYS"
export KILN_SYSTEMD_RUN_MARKER_DIR="$FAKE_SYSTEMD_MARKER"
export KILN_DEPLOY_GUARD_TIMEOUT=180
export KILN_DEPLOY_GUARD_HOST="aspen3"
export KILN_DEPLOY_GUARD_FLEET_URL="http://127.0.0.1:8095"
export KILN_DEPLOY_GUARD_CHECKS="systemd-system-running,herdr-kiln.service"
export KILN_DEPLOY_GUARD_REVERT_BIN="$EXTRACT_DIR/kiln-deploy-guard-revert"
export KILN_DEPLOY_GUARD_WAIT_RETRIES=0

# --- Test 1: deploy-guard arm positive ---
: > "$FAKE_LOG"
"$EXTRACT_DIR/kiln-deploy-guard-arm" "$NEW_GEN" >/dev/null
[ -f "$STATE_DIR/state.json" ]
[ "$(jq -r '.status' "$STATE_DIR/state.json")" = "armed" ]
[ "$(jq -r '.prev_gen' "$STATE_DIR/state.json")" = "$PREV_GEN" ]
[ "$(jq -r '.target_gen' "$STATE_DIR/state.json")" = "$NEW_GEN" ]
grep -q "systemd-run --quiet --on-active=180s --unit=kiln-deploy-guard-revert.timer" "$FAKE_LOG"
echo "PASS: deploy-guard-arm snapshots state and arms transient systemd timer"

# --- Test 2: deploy-guard arm negative (invalid timeout) ---
if KILN_DEPLOY_GUARD_TIMEOUT=0 "$EXTRACT_DIR/kiln-deploy-guard-arm" "$NEW_GEN" >/dev/null 2>&1; then
  echo "FAIL: arm should reject timeout=0" >&2
  exit 1
fi
echo "PASS: deploy-guard-arm rejects invalid timeout"

# --- Test 3: deploy-guard confirm negative (degraded systemd keeps timer armed!) ---
: > "$FAKE_LOG"
if FAKE_SYS_RUNNING="degraded" "$EXTRACT_DIR/kiln-deploy-guard-confirm" >/dev/null 2>&1; then
  echo "FAIL: confirm should fail when systemd is degraded with no baseline failures" >&2
  exit 1
fi
[ -f "$STATE_DIR/state.json" ]
if grep -q "systemctl stop kiln-deploy-guard-revert.timer" "$FAKE_LOG"; then
  echo "FAIL: confirm must NOT stop timer when health check fails" >&2
  exit 1
fi
echo "PASS: deploy-guard-confirm fails closed and preserves armed timer on degraded host"

# --- Test 4: deploy-guard confirm negative (unit check fails) ---
if FAKE_SYS_RUNNING="running" FAKE_FAIL_UNIT="herdr-kiln.service" "$EXTRACT_DIR/kiln-deploy-guard-confirm" >/dev/null 2>&1; then
  echo "FAIL: confirm should fail when required unit is not active" >&2
  exit 1
fi
[ -f "$STATE_DIR/state.json" ]
echo "PASS: deploy-guard-confirm fails when required systemd unit is inactive"

# --- Test 5: deploy-guard confirm positive ---
ln -sfn "$NEW_GEN" "$FAKE_CURRENT_SYS"
: > "$FAKE_LOG"
rm -f "$FAKE_CURL_DIR"/req-*.txt
FAKE_SYS_RUNNING="running" "$EXTRACT_DIR/kiln-deploy-guard-confirm" >/dev/null
[ ! -f "$STATE_DIR/state.json" ]
grep -q "systemctl stop kiln-deploy-guard-revert.timer" "$FAKE_LOG"
req_file="$(ls -1 "$FAKE_CURL_DIR"/req-*.txt | head -n1)"
grep -q "http://127.0.0.1:8095/v1/machines/aspen3/status" "$req_file"
payload_json="$(tail -n +2 "$req_file")"
[ "$(printf '%s' "$payload_json" | jq -r '.conditions[] | select(.kind=="ready") | .status')" = "true" ]
[ "$(printf '%s' "$payload_json" | jq -r '.conditions[] | select(.kind=="smoke_passed") | .status')" = "true" ]
[ "$(printf '%s' "$payload_json" | jq -r '.conditions[] | select(.kind=="degraded") | .status')" = "false" ]
echo "PASS: deploy-guard-confirm disarms timer, clears marker, and posts SmokePassed/Ready=true"

# --- Test 6: deploy-guard confirm positive with pre-existing baseline failed unit ---
ln -sfn "$PREV_GEN" "$FAKE_CURRENT_SYS"
FAKE_SYS_RUNNING="degraded" FAKE_FAILED_UNITS="preexisting.service loaded failed failed\n" \
  "$EXTRACT_DIR/kiln-deploy-guard-arm" "$NEW_GEN" >/dev/null
[ "$(jq -r '.baseline_failed_units[0]' "$STATE_DIR/state.json")" = "preexisting.service" ]
FAKE_SYS_RUNNING="degraded" FAKE_FAILED_UNITS="preexisting.service loaded failed failed\n" \
  "$EXTRACT_DIR/kiln-deploy-guard-confirm" >/dev/null
[ ! -f "$STATE_DIR/state.json" ]
echo "PASS: deploy-guard-confirm tolerates pre-existing baseline failed units"

# --- Test 7: deploy-guard revert positive ---
ln -sfn "$PREV_GEN" "$FAKE_CURRENT_SYS"
"$EXTRACT_DIR/kiln-deploy-guard-arm" "$NEW_GEN" >/dev/null
ln -sfn "$NEW_GEN" "$FAKE_CURRENT_SYS"
: > "$FAKE_LOG"
rm -f "$FAKE_CURL_DIR"/req-*.txt
"$EXTRACT_DIR/kiln-deploy-guard-revert" >/dev/null
[ ! -f "$STATE_DIR/state.json" ]
[ -f "$STATE_DIR/last-reverted.json" ]
[ "$(jq -r '.status' "$STATE_DIR/last-reverted.json")" = "reverted" ]
[ "$(readlink -f "$FAKE_CURRENT_SYS")" = "$PREV_GEN" ]
[ "$(readlink -f "$FAKE_SYS_PROFILE")" = "$PREV_GEN" ]
grep -q "switch-to-configuration switch REVERTING=1" "$FAKE_LOG"
req_rev="$(ls -1 "$FAKE_CURL_DIR"/req-*.txt | head -n1)"
rev_json="$(tail -n +2 "$req_rev")"
[ "$(printf '%s' "$rev_json" | jq -r '.conditions[] | select(.kind=="degraded") | .status')" = "true" ]
[ "$(printf '%s' "$rev_json" | jq -r '.conditions[] | select(.kind=="smoke_passed") | .status')" = "false" ]
echo "PASS: deploy-guard-revert switches back to prev_gen with REVERTING=1 and posts Degraded"

# --- Test 8: deploy-guard revert negative (missing prev_gen) ---
if "$EXTRACT_DIR/kiln-deploy-guard-revert" --prev-gen "$TMP_ROOT/nonexistent" >/dev/null 2>&1; then
  echo "FAIL: revert should fail when prev_gen does not exist" >&2
  exit 1
fi
echo "PASS: deploy-guard-revert fails cleanly when prev_gen is missing"

# --- Test 9: build-egress apply, idempotency, and teardown ---
export KILN_NIXBLD_GROUP="nixbld"
export KILN_ALLOW_DNS_SERVERS="1.1.1.1,2606:4700:4700::1111"
export KILN_EXTRA_BLOCKED_CIDRS_V4="198.51.100.0/24"
export KILN_EXTRA_BLOCKED_CIDRS_V6="2001:db8::/32"

: > "$FAKE_LOG"
"$EXTRACT_DIR/kiln-nixbld-egress" apply
# Verify required IPv4 & IPv6 blocks + DNS + final ACCEPT
for cidr in 127.0.0.0/8 10.0.0.0/8 172.16.0.0/12 192.168.0.0/16 169.254.0.0/16 100.64.0.0/10 198.51.100.0/24; do
  grep -q -- "-A KILN_NIXBLD_EGRESS -d $cidr -j REJECT" "$IPT_STATE/iptables_KILN_NIXBLD_EGRESS.rules"
done
for cidr in "::1/128" "fe80::/10" "fc00::/7" "fd7a:115c:a1e0::/48" "2001:db8::/32"; do
  grep -q -- "-A KILN_NIXBLD_EGRESS -d $cidr -j REJECT" "$IPT_STATE/ip6tables_KILN_NIXBLD_EGRESS.rules"
done
grep -q -- "-p udp -d 1.1.1.1 --dport 53 -j ACCEPT" "$IPT_STATE/iptables_KILN_NIXBLD_EGRESS.rules"
grep -q -- "-p tcp -d 2606:4700:4700::1111 --dport 53 -j ACCEPT" "$IPT_STATE/ip6tables_KILN_NIXBLD_EGRESS.rules"
[ "$(tail -n1 "$IPT_STATE/iptables_KILN_NIXBLD_EGRESS.rules")" = "-A KILN_NIXBLD_EGRESS -j ACCEPT" ]
[ "$(tail -n1 "$IPT_STATE/ip6tables_KILN_NIXBLD_EGRESS.rules")" = "-A KILN_NIXBLD_EGRESS -j ACCEPT" ]

# Idempotency check: apply a second time and verify only 1 jump rule exists
"$EXTRACT_DIR/kiln-nixbld-egress" apply
[ "$(wc -l < "$IPT_STATE/iptables_OUTPUT.jumps" | tr -d ' ')" = "1" ]
[ "$(wc -l < "$IPT_STATE/ip6tables_OUTPUT.jumps" | tr -d ' ')" = "1" ]

# Teardown check
"$EXTRACT_DIR/kiln-nixbld-egress" teardown
[ ! -f "$IPT_STATE/iptables_KILN_NIXBLD_EGRESS.chain" ]
[ ! -f "$IPT_STATE/ip6tables_KILN_NIXBLD_EGRESS.chain" ]
[ "$(wc -l < "$IPT_STATE/iptables_OUTPUT.jumps" | tr -d ' ')" = "0" ]
[ "$(wc -l < "$IPT_STATE/ip6tables_OUTPUT.jumps" | tr -d ' ')" = "0" ]

# Negative action check
if "$EXTRACT_DIR/kiln-nixbld-egress" bogus >/dev/null 2>&1; then
  echo "FAIL: kiln-nixbld-egress should reject unknown action" >&2
  exit 1
fi
echo "PASS: kiln-nixbld-egress apply, idempotency, teardown, and invalid-action checks"

# --- Test 10: Monitoring rules & Nix parse checks ---
for alert in \
  KilnFleetDown \
  KilnMachineDegraded \
  KilnMachineDriftStuck \
  KilnDeployGuardReverted \
  KilnClaimLeaseExpiringWithoutRenewal \
  KilnRemediationEscalationSpike \
  KilnBuildReuseCacheMissSpike; do
  grep -q "alert: $alert" "$ALERTS_YML"
done
echo "PASS: kiln-alerts.yml contains all 7 required alerts"

if command -v nix-instantiate >/dev/null 2>&1; then
  nix-instantiate --parse "$DEPLOY_GUARD_NIX" >/dev/null
  nix-instantiate --parse "$BUILD_EGRESS_NIX" >/dev/null
  nix-instantiate --parse "$CLAN_SERVICE_NIX" >/dev/null
  echo "PASS: nix-instantiate --parse succeeded on all 3 Nix files"
fi

echo "ALL DEPLOY-GUARD AND BUILD-EGRESS TESTS PASSED"
