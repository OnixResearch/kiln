/// Embedded trusted namespace bootstrap (pure POSIX sh). It executes before
/// chroot, mounts only reviewed read-only runtime roots and customer source,
/// validates cwd containment, clears all env, then sets no_new_privs and drops
/// every capability via setpriv before exec. The isolated PID-namespace init
/// dies with its parent.
pub(super) const NAMESPACE_INIT: &str = r#"
set -eu
jq="$1"
payload="$2"
root=$("$jq" -r '.root' "$payload")
workspace=$("$jq" -r '.workspace' "$payload")
mount=$("$jq" -r '.mount' "$payload")
setpriv=$("$jq" -r '.setpriv' "$payload")
chroot=$("$jq" -r '.chroot' "$payload")
mkdir=$("$jq" -r '.mkdir' "$payload")
ln=$("$jq" -r '.ln' "$payload")
env_bin=$("$jq" -r '.env_bin' "$payload")
shell=$("$jq" -r '.shell' "$payload")
cwd=$("$jq" -r '.cwd' "$payload")
bash_mode=$("$jq" -r 'if .bash then "1" else "0" end' "$payload")
run_raw=$("$jq" -j '.run + "x"' "$payload")
run=${run_raw%x}
roots_raw=$("$jq" -r '.runtime_roots[]' "$payload")
env_args=$("$jq" -r '[.env | to_entries[] | if (.key | test("^[A-Za-z_][A-Za-z0-9_]*$")) then @sh "\(.key)=\(.value)" else error("invalid env key") end] | join(" ")' "$payload")
case "$cwd" in
  /*|..|../*|*/..|*/../*)
    printf 'working directory escapes source\n' >&2
    exit 1
    ;;
esac
"$mount" --make-rprivate / </dev/null >/dev/null
"$mount" -t tmpfs -o mode=0700,size=32m tmpfs "$root" </dev/null >/dev/null
IFS='
'
for source in $roots_raw; do
  [ -n "$source" ] || continue
  target="$root$source"
  "$mkdir" -p "$target"
  "$mount" --rbind "$source" "$target" </dev/null >/dev/null
  "$mount" -o remount,bind,ro "$target" </dev/null >/dev/null
done
unset IFS
"$mkdir" -p "$root/work" "$root/proc" "$root/dev" "$root/tmp" "$root/bin"
"$mount" --bind "$workspace" "$root/work" </dev/null >/dev/null
"$mount" -t proc -o nosuid,nodev,noexec proc "$root/proc" </dev/null >/dev/null
for name in null zero random urandom; do
  : > "$root/dev/$name"
  "$mount" --bind "/dev/$name" "$root/dev/$name" </dev/null >/dev/null
done
if [ ! -e "$root/bin/sh" ] && [ ! -L "$root/bin/sh" ]; then
  "$ln" -s "$shell" "$root/bin/sh"
fi
inner='set -eu
cwd="$1"; setpriv="$2"; env_bin="$3"; shell="$4"; bash_mode="$5"; run="$6"; env_args="$7"
if [ -n "$cwd" ] && [ "$cwd" != "." ]; then
  cd -- "/work/$cwd"
else
  cd -- /work
fi
real_pwd=$(pwd -P)
case "$real_pwd" in
  /work|/work/*) ;;
  *) printf "working directory escapes source\n" >&2; exit 1 ;;
esac
shell_dir=${shell%/*}
set -- "$env_bin" -i "PATH=${shell_dir}:/bin" "HOME=/tmp" "TMPDIR=/tmp" "LANG=C.UTF-8"
if [ -n "$env_args" ]; then
  eval "set -- \"\$@\" $env_args"
fi
if [ "$bash_mode" = "1" ]; then
  set -- "$@" "$shell" --noprofile --norc -e -o pipefail -c "$run"
else
  set -- "$@" "$shell" -e -c "$run"
fi
exec "$setpriv" --no-new-privs --bounding-set -all --inh-caps -all --ambient-caps -all -- "$@"'
exec "$chroot" "$root" "$shell" -e -c "$inner" kiln-namespace-inner "$cwd" "$setpriv" "$env_bin" "$shell" "$bash_mode" "$run" "$env_args"
"#;

/// Reference guest /init payload for an operator-built initramfs (pure POSIX sh).
/// Requires POSIX /bin/sh, /bin/jq, /bin/mount, /bin/mkdir, /bin/stty, /bin/head,
/// /bin/wc, /bin/rm, /bin/env, and /bin/poweroff in that image, plus kernel
/// virtio-9p/virtio-pci/serial/fw_cfg-sysfs support. Customer workspace uses 9p
/// mapped-xattr so successful writes persist across steps; no other host path
/// enters the guest. Optional raw filesystem root image is mounted read-only
/// at /runtime. The image is separately hash admitted.
/// Guest logs/results are observations, never trusted billing/cleanup evidence.
pub const QEMU_GUEST_INIT: &str = r#"#!/bin/sh
set -eu
/bin/mkdir -p /proc /sys /dev /work /runtime /tmp
/bin/mount -t proc proc /proc
/bin/mount -t devtmpfs devtmpfs /dev
exec </dev/ttyS0 >/dev/ttyS0 2>&1
/bin/stty -F /dev/ttyS0 raw -echo
/bin/mount -t sysfs sysfs /sys
/bin/mount -t 9p -o trans=virtio,version=9p2000.L kilnsource /work
if [ -e /dev/vda ]; then
  /bin/mount -o ro /dev/vda /runtime
fi
code=125
req_tmp=/tmp/.kiln-guest-request.json
run_guest_step() {
  /bin/head -c 1048577 /sys/firmware/qemu_fw_cfg/by_name/opt/kiln/request/raw > "$req_tmp"
  req_bytes=$(/bin/wc -c < "$req_tmp")
  if [ "$req_bytes" -gt 1048576 ]; then
    /bin/rm -f "$req_tmp"
    printf 'guest admission failed: oversized request\n'
    return 125
  fi
  schema=$(/bin/jq -r '.schema // empty' "$req_tmp") || {
    /bin/rm -f "$req_tmp"
    printf 'guest admission failed: invalid request json\n'
    return 125
  }
  if [ "$schema" != "kiln.hosted.guest.v1" ]; then
    /bin/rm -f "$req_tmp"
    printf 'guest admission failed: protocol mismatch\n'
    return 125
  fi
  cwd=$(/bin/jq -r '.cwd // ""' "$req_tmp") || {
    /bin/rm -f "$req_tmp"
    printf 'guest admission failed: missing cwd\n'
    return 125
  }
  case "$cwd" in
    /*|..|../*|*/..|*/../*)
      /bin/rm -f "$req_tmp"
      printf 'guest admission failed: cwd escapes source\n'
      return 125
      ;;
  esac
  shell=$(/bin/jq -r '.shell' "$req_tmp") || {
    /bin/rm -f "$req_tmp"
    printf 'guest admission failed: missing shell\n'
    return 125
  }
  bash_mode=$(/bin/jq -r 'if .bash then "1" else "0" end' "$req_tmp") || {
    /bin/rm -f "$req_tmp"
    printf 'guest admission failed: invalid bash flag\n'
    return 125
  }
  run_raw=$(/bin/jq -j '.run + "x"' "$req_tmp") || {
    /bin/rm -f "$req_tmp"
    printf 'guest admission failed: missing run\n'
    return 125
  }
  run=${run_raw%x}
  env_args=$(/bin/jq -r '[(.env // {}) | to_entries[] | if (.key | test("^[A-Za-z_][A-Za-z0-9_]*$")) then @sh "\(.key)=\(.value)" else error("invalid env key") end] | join(" ")' "$req_tmp") || {
    /bin/rm -f "$req_tmp"
    printf 'guest admission failed: invalid env\n'
    return 125
  }
  /bin/rm -f "$req_tmp"
  (
    if [ -n "$cwd" ] && [ "$cwd" != "." ]; then
      cd -- "/work/$cwd" || { printf 'guest admission failed: invalid cwd\n'; exit 125; }
    else
      cd -- /work || { printf 'guest admission failed: missing /work\n'; exit 125; }
    fi
    real_pwd=$(pwd -P)
    case "$real_pwd" in
      /work|/work/*) ;;
      *) printf 'guest admission failed: cwd escapes source\n'; exit 125 ;;
    esac
    set -- /bin/env -i PATH=/bin:/usr/bin HOME=/tmp TMPDIR=/tmp
    if [ -n "$env_args" ]; then
      eval "set -- \"\$@\" $env_args"
    fi
    if [ "$bash_mode" = "1" ]; then
      set -- "$@" "$shell" --noprofile --norc -e -o pipefail -c "$run"
    else
      set -- "$@" "$shell" -e -c "$run"
    fi
    exec "$@"
  )
}
set +e
run_guest_step
code=$?
set -e
printf '\nKILN_RESULT:{"schema":"kiln.hosted.guest.v1","exit_code":%s}\n' "$code"
/bin/poweroff -f
"#;
