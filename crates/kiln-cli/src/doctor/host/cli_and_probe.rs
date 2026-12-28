//! CLI argument parsing, claims URL resolution, and SSH probe script generation.

use super::types::{DEFAULT_CLAIMS_URL, HOST_USAGE, HostArgs, SECTION_END, SECTION_HEADER};
use crate::doctor::{Action, Error};
use onix_kiln_cli::ops_tools::common::normalize_kiln_endpoint_url;

/// Parse arguments after `kiln doctor host`.
pub(crate) fn parse_host_args(arguments: impl Iterator<Item = String>) -> Result<Action, Error> {
    let args: Vec<String> = arguments.collect();
    if args.len() == 1
        && args
            .first()
            .is_some_and(|arg| matches!(arg.as_str(), "--help" | "-h" | "help"))
    {
        return Ok(Action::HostHelp);
    }
    if args.is_empty() {
        return Err(Error::Usage(HOST_USAGE.to_owned()));
    }

    let mut host: Option<String> = None;
    let mut is_json = false;
    let mut claims_url: Option<String> = None;
    let mut user: Option<String> = None;

    let mut iter = args.into_iter();
    while let Some(token) = iter.next() {
        match token.as_str() {
            "--json" => {
                if is_json {
                    return Err(Error::Usage(HOST_USAGE.to_owned()));
                }
                is_json = true;
            }
            "--claims-url" => {
                if claims_url.is_some() {
                    return Err(Error::Usage(HOST_USAGE.to_owned()));
                }
                let value = iter
                    .next()
                    .filter(|val| {
                        !val.is_empty()
                            && !val.starts_with("--")
                            && (val.starts_with("http://") || val.starts_with("https://"))
                    })
                    .ok_or_else(|| Error::Usage(HOST_USAGE.to_owned()))?;
                claims_url = Some(normalize_claims_url(&value));
            }
            "--user" => {
                if user.is_some() {
                    return Err(Error::Usage(HOST_USAGE.to_owned()));
                }
                let value = iter
                    .next()
                    .filter(|val| is_safe_user_token(val))
                    .ok_or_else(|| Error::Usage(HOST_USAGE.to_owned()))?;
                user = Some(value);
            }
            "--help" | "-h" => return Err(Error::Usage(HOST_USAGE.to_owned())),
            flag if flag.starts_with('-') => {
                return Err(Error::Usage(HOST_USAGE.to_owned()));
            }
            positional => {
                if host.is_some() || !is_safe_host_token(positional) {
                    return Err(Error::Usage(HOST_USAGE.to_owned()));
                }
                host = Some(positional.to_owned());
            }
        }
    }

    let Some(host) = host else {
        return Err(Error::Usage(HOST_USAGE.to_owned()));
    };

    Ok(Action::Host(HostArgs {
        host,
        is_json,
        claims_url,
        user,
    }))
}

fn is_safe_host_token(token: &str) -> bool {
    !token.starts_with('-')
        && kiln_types::is_valid_ascii_identifier_with_extra(token, usize::MAX, b".-_@:")
}

fn is_safe_user_token(token: &str) -> bool {
    !token.starts_with('-') && kiln_types::is_valid_safe_id(token, usize::MAX)
}

/// Normalize a Kiln base URL or `/v1/claims` URL to always point to `/v1/claims`.
#[must_use]
pub(crate) fn normalize_claims_url(raw: &str) -> String {
    normalize_kiln_endpoint_url(raw, "/v1/claims")
}

/// Resolve the effective claims URL from explicit CLI override, env vars, or default.
#[must_use]
pub(crate) fn resolve_claims_url(
    cli_override: Option<&str>,
    env_claims_url: Option<&str>,
    env_fleet_server: Option<&str>,
    env_fleet_url: Option<&str>,
) -> String {
    for candidate in [
        cli_override,
        env_claims_url,
        env_fleet_server,
        env_fleet_url,
    ]
    .into_iter()
    .flatten()
    {
        let trimmed = candidate.trim();
        if !trimmed.is_empty()
            && (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
        {
            return normalize_claims_url(trimmed);
        }
    }
    DEFAULT_CLAIMS_URL.to_owned()
}

/// Build the single POSIX `sh` probe script executed over SSH (or locally).
///
/// The script never exits early on missing tools (`rex`, `jq`, `coredumpctl`)
/// and never logs secret command lines/environment variables from OSC 7577
/// `program_resume_records`.
#[must_use]
pub(crate) fn build_ssh_probe_script(user_override: Option<&str>) -> String {
    let user_lit = user_override.unwrap_or("");
    format!(
        r#"#!/bin/sh
set +e
PATH="$PATH:/run/current-system/sw/bin:/usr/local/bin:/usr/bin:/bin"
export PATH

REQ_USER='{user_lit}'
CUR_UID=$(id -u 2>/dev/null || echo 0)
TARGET_USER=""
TARGET_UID=""

if [ -n "$REQ_USER" ]; then
  case "$REQ_USER" in
    *[!0-9]*)
      TARGET_USER="$REQ_USER"
      TARGET_UID=$(id -u "$REQ_USER" 2>/dev/null || true)
      ;;
    *)
      TARGET_UID="$REQ_USER"
      TARGET_USER=$(id -nu "$REQ_USER" 2>/dev/null || echo "$REQ_USER")
      ;;
  esac
elif [ "$CUR_UID" -ne 0 ]; then
  TARGET_UID="$CUR_UID"
  TARGET_USER=$(id -un 2>/dev/null || echo "$CUR_UID")
else
  for d in /run/user/*; do
    [ -d "$d" ] || continue
    cand="${{d##*/}}"
    case "$cand" in
      ''|*[!0-9]*) continue ;;
    esac
    if [ "$cand" -ge 1000 ]; then
      if [ -S "$d/rex/server.sock" ]; then
        TARGET_UID="$cand"
        break
      fi
      if [ -z "$TARGET_UID" ] && [ -S "$d/bus" ]; then
        TARGET_UID="$cand"
      fi
    fi
  done
  if [ -n "$TARGET_UID" ]; then
    TARGET_USER=$(id -nu "$TARGET_UID" 2>/dev/null || echo "$TARGET_UID")
  fi
fi

run_user_systemctl() {{
  if [ -z "$TARGET_UID" ]; then
    return 1
  fi
  if [ "$CUR_UID" = "$TARGET_UID" ]; then
    XDG_RUNTIME_DIR="/run/user/$TARGET_UID" \
    DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/$TARGET_UID/bus" \
      systemctl --user "$@"
  elif [ -n "$TARGET_USER" ] && [ "$CUR_UID" -eq 0 ]; then
    systemctl -M "${{TARGET_USER}}@.host" --user "$@"
  else
    XDG_RUNTIME_DIR="/run/user/$TARGET_UID" \
    DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/$TARGET_UID/bus" \
      systemctl --user "$@"
  fi
}}

run_as_target_user() {{
  if [ -z "$TARGET_UID" ]; then
    return 1
  fi
  if [ "$CUR_UID" = "$TARGET_UID" ]; then
    XDG_RUNTIME_DIR="/run/user/$TARGET_UID" "$@"
  elif [ "$CUR_UID" -eq 0 ] && [ -n "$TARGET_USER" ] && command -v runuser >/dev/null 2>&1; then
    runuser -u "$TARGET_USER" -- env XDG_RUNTIME_DIR="/run/user/$TARGET_UID" PATH="$PATH" "$@"
  elif [ "$CUR_UID" -eq 0 ] && [ -n "$TARGET_USER" ]; then
    su -s /bin/sh "$TARGET_USER" -c 'XDG_RUNTIME_DIR="/run/user/'"$TARGET_UID"'" exec "$@"' -- sh "$@"
  else
    XDG_RUNTIME_DIR="/run/user/$TARGET_UID" "$@"
  fi
}}

printf '%s\n' '{SECTION_HEADER}'

printf '%s\n' '---META---'
HOST_NAME=$(hostname 2>/dev/null || cat /proc/sys/kernel/hostname 2>/dev/null || true)
NOW_ISO=$(date -u +%Y-%m-%dT%H:%M:%SZ 2>/dev/null || true)
printf 'hostname=%s\n' "$HOST_NAME"
printf 'target_user=%s\n' "$TARGET_USER"
printf 'target_uid=%s\n' "$TARGET_UID"
printf 'timestamp=%s\n' "$NOW_ISO"

printf '%s\n' '---CURRENT_SYSTEM---'
readlink -f /run/current-system 2>/dev/null || true

printf '%s\n' '---GENERATIONS---'
for link in /nix/var/nix/profiles/system-*-link; do
  [ -L "$link" ] || continue
  base="${{link##*/}}"
  num="${{base#system-}}"
  num="${{num%-link}}"
  ts=$(stat -c '%y' "$link" 2>/dev/null | awk '{{print $1 "T" substr($2,1,8) $3}}')
  target=$(readlink -f "$link" 2>/dev/null || true)
  printf '%s\t%s\t%s\n' "$num" "$ts" "$target"
done

printf '%s\n' '---SWITCH_UNITS---'
switch_units=$(systemctl list-units --all --no-legend --no-pager 'clan-switch-*' 'onix-deploy-switch-*' 2>/dev/null | awk '{{print $1}}')
if [ -n "$switch_units" ]; then
  systemctl show --no-pager -p Id,LoadState,ActiveState,SubState,Result,ExecMainStatus,StateChangeTimestamp $switch_units 2>/dev/null | awk -F= '
    /^Id=/{{id=substr($0,4)}}
    /^LoadState=/{{ls=substr($0,11)}}
    /^ActiveState=/{{as=substr($0,13)}}
    /^SubState=/{{ss=substr($0,10)}}
    /^Result=/{{r=substr($0,8)}}
    /^ExecMainStatus=/{{ems=substr($0,16)}}
    /^StateChangeTimestamp=/{{sct=substr($0,22)}}
    /^$/{{if(id!="") printf "%s\t%s\t%s\t%s\t%s\t%s\t%s\n", id, ls, as, ss, r, ems, sct; id=""; ls=""; as=""; ss=""; r=""; ems=""; sct=""}}
    END{{if(id!="") printf "%s\t%s\t%s\t%s\t%s\t%s\t%s\n", id, ls, as, ss, r, ems, sct}}
  '
fi

printf '%s\n' '---SWITCH_JOURNAL---'
if command -v timeout >/dev/null 2>&1; then
  timeout 3 journalctl --no-pager -r --since "7 days ago" _PID=1 -g '(clan-switch|onix-deploy-switch)-' -n 20 -o short-iso 2>/dev/null || true
else
  journalctl --no-pager -r --since "7 days ago" _PID=1 -g '(clan-switch|onix-deploy-switch)-' -n 20 -o short-iso 2>/dev/null || true
fi

printf '%s\n' '---SWITCH_RECEIPTS---'
for rc in /run/onix-deploy/*.rc; do
  [ -f "$rc" ] || continue
  base="${{rc##*/}}"
  ts=$(stat -c '%y' "$rc" 2>/dev/null | awk '{{print $1 "T" substr($2,1,8) $3}}')
  val=$(tr -d '\r\n' < "$rc" 2>/dev/null || true)
  printf '%s\t%s\t%s\n' "$base" "$ts" "$val"
done

printf '%s\n' '---SYSTEM_ENABLED_INACTIVE---'
sys_enabled=$(systemctl list-unit-files --state=enabled,enabled-runtime --no-legend --no-pager '*.service' '*.timer' 2>/dev/null | awk '$1 !~ /@\./ {{print $1}}')
if [ -n "$sys_enabled" ]; then
  systemctl show --no-pager -p Id,UnitFileState,ActiveState,SubState,Type,Result,NRestarts $sys_enabled 2>/dev/null | awk -F= '
    /^Id=/{{id=substr($0,4)}}
    /^UnitFileState=/{{ufs=substr($0,15)}}
    /^ActiveState=/{{as=substr($0,13)}}
    /^SubState=/{{ss=substr($0,10)}}
    /^Type=/{{t=substr($0,6)}}
    /^Result=/{{r=substr($0,8)}}
    /^NRestarts=/{{nr=substr($0,11)}}
    /^$/{{if(id!="" && as!="active") printf "%s\t%s\t%s\t%s\t%s\t%s\t%s\n", id, ufs, as, ss, t, r, nr; id=""; ufs=""; as=""; ss=""; t=""; r=""; nr=""}}
    END{{if(id!="" && as!="active") printf "%s\t%s\t%s\t%s\t%s\t%s\t%s\n", id, ufs, as, ss, t, r, nr}}
  '
fi

printf '%s\n' '---USER_ENABLED_INACTIVE---'
usr_enabled=$(run_user_systemctl list-unit-files --state=enabled,enabled-runtime --no-legend --no-pager '*.service' '*.timer' 2>/dev/null | awk '$1 !~ /@\./ {{print $1}}')
if [ -n "$usr_enabled" ]; then
  run_user_systemctl show --no-pager -p Id,UnitFileState,ActiveState,SubState,Type,Result,NRestarts $usr_enabled 2>/dev/null | awk -F= '
    /^Id=/{{id=substr($0,4)}}
    /^UnitFileState=/{{ufs=substr($0,15)}}
    /^ActiveState=/{{as=substr($0,13)}}
    /^SubState=/{{ss=substr($0,10)}}
    /^Type=/{{t=substr($0,6)}}
    /^Result=/{{r=substr($0,8)}}
    /^NRestarts=/{{nr=substr($0,11)}}
    /^$/{{if(id!="" && as!="active") printf "%s\t%s\t%s\t%s\t%s\t%s\t%s\n", id, ufs, as, ss, t, r, nr; id=""; ufs=""; as=""; ss=""; t=""; r=""; nr=""}}
    END{{if(id!="" && as!="active") printf "%s\t%s\t%s\t%s\t%s\t%s\t%s\n", id, ufs, as, ss, t, r, nr}}
  '
fi

printf '%s\n' '---CRASHING_SYSTEM_UNITS---'
sys_loaded=$(systemctl list-units --all --no-legend --no-pager --type=service 2>/dev/null | awk '{{gsub(/^●[[:space:]]*/, ""); if($1 ~ /\.service$/) print $1}}')
if [ -n "$sys_loaded" ]; then
  systemctl show --no-pager -p Id,ActiveState,SubState,Result,NRestarts,ExecMainStatus $sys_loaded 2>/dev/null | awk -F= '
    /^Id=/{{id=substr($0,4)}}
    /^ActiveState=/{{as=substr($0,13)}}
    /^SubState=/{{ss=substr($0,10)}}
    /^Result=/{{r=substr($0,8)}}
    /^NRestarts=/{{nr=substr($0,11)+0}}
    /^ExecMainStatus=/{{ems=substr($0,16)}}
    /^$/{{if(id!="" && (as=="failed" || as=="activating" || ss=="auto-restart" || nr>=3)) printf "%s\t%s\t%s\t%s\t%d\t%s\n", id, as, ss, r, nr, ems; id=""; as=""; ss=""; r=""; nr=0; ems=""}}
    END{{if(id!="" && (as=="failed" || as=="activating" || ss=="auto-restart" || nr>=3)) printf "%s\t%s\t%s\t%s\t%d\t%s\n", id, as, ss, r, nr, ems}}
  '
fi

printf '%s\n' '---CRASHING_USER_UNITS---'
usr_loaded=$(run_user_systemctl list-units --all --no-legend --no-pager --type=service 2>/dev/null | awk '{{gsub(/^●[[:space:]]*/, ""); if($1 ~ /\.service$/) print $1}}')
if [ -n "$usr_loaded" ]; then
  run_user_systemctl show --no-pager -p Id,ActiveState,SubState,Result,NRestarts,ExecMainStatus $usr_loaded 2>/dev/null | awk -F= '
    /^Id=/{{id=substr($0,4)}}
    /^ActiveState=/{{as=substr($0,13)}}
    /^SubState=/{{ss=substr($0,10)}}
    /^Result=/{{r=substr($0,8)}}
    /^NRestarts=/{{nr=substr($0,11)+0}}
    /^ExecMainStatus=/{{ems=substr($0,16)}}
    /^$/{{if(id!="" && (as=="failed" || as=="activating" || ss=="auto-restart" || nr>=3)) printf "%s\t%s\t%s\t%s\t%d\t%s\n", id, as, ss, r, nr, ems; id=""; as=""; ss=""; r=""; nr=0; ems=""}}
    END{{if(id!="" && (as=="failed" || as=="activating" || ss=="auto-restart" || nr>=3)) printf "%s\t%s\t%s\t%s\t%d\t%s\n", id, as, ss, r, nr, ems}}
  '
fi

printf '%s\n' '---COREDUMPS---'
if command -v coredumpctl >/dev/null 2>&1; then
  coredumpctl list --since "1 hour ago" --json=short --no-pager 2>/dev/null \
    || coredumpctl list --since "1 hour ago" --no-legend --no-pager 2>/dev/null \
    || true
fi

printf '%s\n' '---REX_STATUS---'
REX_ACTIVE=$(run_user_systemctl show --no-pager -p ActiveState --value rex.service 2>/dev/null || echo "unknown")
REX_SUB=$(run_user_systemctl show --no-pager -p SubState --value rex.service 2>/dev/null || echo "")
[ -n "$REX_ACTIVE" ] || REX_ACTIVE="unknown"
REX_SOCK=""
if [ -n "$TARGET_UID" ]; then
  REX_SOCK="/run/user/$TARGET_UID/rex/server.sock"
fi
SOCK_PRESENT="false"
if [ -n "$REX_SOCK" ] && [ -S "$REX_SOCK" ]; then
  SOCK_PRESENT="true"
fi
REX_BIN="false"
if command -v rex >/dev/null 2>&1; then
  REX_BIN="true"
fi
printf 'service_active=%s\n' "$REX_ACTIVE"
printf 'service_substate=%s\n' "$REX_SUB"
printf 'socket_path=%s\n' "$REX_SOCK"
printf 'socket_present=%s\n' "$SOCK_PRESENT"
printf 'rex_bin_present=%s\n' "$REX_BIN"

printf '%s\n' '---REX_BLOCKS---'
if [ "$SOCK_PRESENT" = "true" ] && [ "$REX_BIN" = "true" ]; then
  if command -v jq >/dev/null 2>&1; then
    SESSIONS_JSON=$(run_as_target_user rex api call --autostart=false --timeout 3s session.list 2>/dev/null || true)
    if [ -n "$SESSIONS_JSON" ]; then
      printf '%s\n' "$SESSIONS_JSON" | jq -r '.sessions[]? | [(.session_id // ""), (.label // "")] | @tsv' 2>/dev/null | while IFS="$(printf '\t')" read -r sid slabel; do
        [ -n "$sid" ] || continue
        printf 'SESSION\t%s\t%s\n' "$sid" "$slabel"
        BLOCKS_JSON=$(run_as_target_user rex api call --autostart=false --timeout 3s -s "$sid" session.list_blocks 2>/dev/null || true)
        [ -n "$BLOCKS_JSON" ] || continue
        printf '%s\n' "$BLOCKS_JSON" | jq -r '.blocks[]? | [(.block_id // ""), (.label // ""), (.creator_name // "")] | @tsv' 2>/dev/null | while IFS="$(printf '\t')" read -r bid blabel creator; do
          [ -n "$bid" ] || continue
          rstatus="none"
          rprog=""
          rdetail=""
          if [ "$creator" = "com.superlogical.terminal" ]; then
            REC_JSON=$(run_as_target_user rex api call --autostart=false --timeout 3s com.superlogical.terminal.program_resume_records "{{\"session_id\":\"$sid\",\"block_id\":\"$bid\",\"args\":{{}}}}" 2>/dev/null || true)
            if [ -n "$REC_JSON" ]; then
              rec_line=$(printf '%s\n' "$REC_JSON" | jq -r '
                (.records // []) as $r |
                if ($r | length) == 0 then
                  "none\t\t"
                else
                  (($r | map(select(.chosen == true)) | .[0]) // $r[0]) as $c |
                  if ($c.trusted // false) == true then
                    "trusted\t" + ($c.program // "") + "\t" + ($c.rule // "")
                  else
                    "untrusted\t" + ($c.program // "") + "\t" + ($c.untrusted_reason // "untrusted")
                  end
                end
              ' 2>/dev/null || true)
              if [ -n "$rec_line" ]; then
                rstatus=$(printf '%s' "$rec_line" | awk -F'\t' '{{print $1}}')
                rprog=$(printf '%s' "$rec_line" | awk -F'\t' '{{print $2}}')
                rdetail=$(printf '%s' "$rec_line" | awk -F'\t' '{{print $3}}')
              fi
            fi
          fi
          printf 'BLOCK\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$sid" "$slabel" "$bid" "$blabel" "$creator" "$rstatus" "$rprog" "$rdetail"
        done
      done
    else
      printf 'NOTE\trex api call session.list returned empty or failed\n'
    fi
  else
    printf 'NOTE\tjq not found on target host; skipping Rex session/block enumeration\n'
  fi
fi

printf '%s\n' '---PROCESSES---'
ps -eo pid=,uid=,comm=,args= 2>/dev/null | awk '{{
  pid=$1; uid=$2; comm=$3;
  $1=""; $2=""; $3="";
  sub(/^[[:space:]]+/, "");
  printf "%s\t%s\t%s\t%s\n", pid, uid, comm, $0;
}}'

printf '%s\n' '{SECTION_END}'
"#
    )
}
