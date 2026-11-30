{ config, lib, pkgs, ... }:

let
  cfg = config.services.kiln.buildEgress;
  allowDnsCsv = lib.concatStringsSep "," cfg.allowDnsServers;
  extraV4Csv = lib.concatStringsSep "," cfg.extraBlockedCidrsV4;
  extraV6Csv = lib.concatStringsSep "," cfg.extraBlockedCidrsV6;

  egressTool = pkgs.writeShellApplication {
    name = "kiln-nixbld-egress";
    runtimeInputs = [
      pkgs.coreutils
      pkgs.iptables
    ];
    text = ''
      # KILN_CONFIG_DEFAULTS_BEGIN
      : "''${KILN_NIXBLD_GROUP:=${cfg.nixbldGroup}}"
      : "''${KILN_ALLOW_DNS_SERVERS:=${allowDnsCsv}}"
      : "''${KILN_EXTRA_BLOCKED_CIDRS_V4:=${extraV4Csv}}"
      : "''${KILN_EXTRA_BLOCKED_CIDRS_V6:=${extraV6Csv}}"
      # KILN_CONFIG_DEFAULTS_END
      # === BEGIN SCRIPT: kiln-nixbld-egress ===
      set -euo pipefail

      ACTION="''${1:-}"
      CHAIN="''${KILN_EGRESS_CHAIN:-KILN_NIXBLD_EGRESS}"
      NIXBLD_GROUP="''${KILN_NIXBLD_GROUP:-nixbld}"
      ALLOW_DNS_RAW="''${KILN_ALLOW_DNS_SERVERS:-}"
      EXTRA_V4_RAW="''${KILN_EXTRA_BLOCKED_CIDRS_V4:-}"
      EXTRA_V6_RAW="''${KILN_EXTRA_BLOCKED_CIDRS_V6:-}"
      IPTABLES_BIN="''${KILN_IPTABLES_BIN:-iptables}"
      IP6TABLES_BIN="''${KILN_IP6TABLES_BIN:-ip6tables}"

      DEFAULT_BLOCKED_V4="127.0.0.0/8,10.0.0.0/8,172.16.0.0/12,192.168.0.0/16,169.254.0.0/16,100.64.0.0/10"
      DEFAULT_BLOCKED_V6="::1/128,fe80::/10,fc00::/7,fd7a:115c:a1e0::/48"

      split_csv() {
        raw="$1"
        old_ifs="$IFS"
        IFS=','
        for item in $raw; do
          case "$item" in
            "") ;;
            *) printf '%s\n' "$item" ;;
          esac
        done
        IFS="$old_ifs"
      }

      ensure_jump_rule() {
        ipt="$1"
        if ! "$ipt" -w -C OUTPUT -m owner --gid-owner "$NIXBLD_GROUP" -j "$CHAIN" 2>/dev/null; then
          "$ipt" -w -I OUTPUT 1 -m owner --gid-owner "$NIXBLD_GROUP" -j "$CHAIN"
        fi
      }

      remove_jump_rules() {
        ipt="$1"
        while "$ipt" -w -C OUTPUT -m owner --gid-owner "$NIXBLD_GROUP" -j "$CHAIN" 2>/dev/null; do
          "$ipt" -w -D OUTPUT -m owner --gid-owner "$NIXBLD_GROUP" -j "$CHAIN"
        done
      }

      apply_v4() {
        "$IPTABLES_BIN" -w -N "$CHAIN" 2>/dev/null || true
        "$IPTABLES_BIN" -w -F "$CHAIN"

        "$IPTABLES_BIN" -w -A "$CHAIN" -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT

        for dns in $(split_csv "$ALLOW_DNS_RAW"); do
          case "$dns" in
            *:*) ;;
            *)
              "$IPTABLES_BIN" -w -A "$CHAIN" -p udp -d "$dns" --dport 53 -j ACCEPT
              "$IPTABLES_BIN" -w -A "$CHAIN" -p tcp -d "$dns" --dport 53 -j ACCEPT
              ;;
          esac
        done

        for cidr in $(split_csv "$DEFAULT_BLOCKED_V4") $(split_csv "$EXTRA_V4_RAW"); do
          "$IPTABLES_BIN" -w -A "$CHAIN" -d "$cidr" -j REJECT --reject-with icmp-port-unreachable
        done

        # Allow remaining public internet egress for Fixed-Output Derivations.
        "$IPTABLES_BIN" -w -A "$CHAIN" -j ACCEPT

        ensure_jump_rule "$IPTABLES_BIN"
      }

      apply_v6() {
        "$IP6TABLES_BIN" -w -N "$CHAIN" 2>/dev/null || true
        "$IP6TABLES_BIN" -w -F "$CHAIN"

        "$IP6TABLES_BIN" -w -A "$CHAIN" -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT

        for dns in $(split_csv "$ALLOW_DNS_RAW"); do
          case "$dns" in
            *:*)
              "$IP6TABLES_BIN" -w -A "$CHAIN" -p udp -d "$dns" --dport 53 -j ACCEPT
              "$IP6TABLES_BIN" -w -A "$CHAIN" -p tcp -d "$dns" --dport 53 -j ACCEPT
              ;;
            *) ;;
          esac
        done

        for cidr in $(split_csv "$DEFAULT_BLOCKED_V6") $(split_csv "$EXTRA_V6_RAW"); do
          "$IP6TABLES_BIN" -w -A "$CHAIN" -d "$cidr" -j REJECT --reject-with icmp6-port-unreachable
        done

        # Allow remaining public internet egress for Fixed-Output Derivations.
        "$IP6TABLES_BIN" -w -A "$CHAIN" -j ACCEPT

        ensure_jump_rule "$IP6TABLES_BIN"
      }

      teardown_family() {
        ipt="$1"
        remove_jump_rules "$ipt"
        "$ipt" -w -F "$CHAIN" 2>/dev/null || true
        "$ipt" -w -X "$CHAIN" 2>/dev/null || true
      }

      case "$ACTION" in
        apply)
          apply_v4
          apply_v6
          ;;
        teardown)
          teardown_family "$IPTABLES_BIN"
          teardown_family "$IP6TABLES_BIN"
          ;;
        *)
          echo "usage: kiln-nixbld-egress <apply|teardown>" >&2
          exit 2
          ;;
      esac
      # === END SCRIPT: kiln-nixbld-egress ===
    '';
  };
in
{
  options.services.kiln.buildEgress = {
    enable = lib.mkEnableOption "Kiln nixbld build sandbox egress firewall isolation";

    nixbldGroup = lib.mkOption {
      type = lib.types.str;
      default = "nixbld";
      description = "System group name whose build processes are confined by KILN_NIXBLD_EGRESS.";
    };

    allowDnsServers = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      description = ''
        Optional DNS resolver IPv4/IPv6 addresses allowed on UDP/TCP port 53
        before private/local CIDR blocks are rejected.
      '';
    };

    extraBlockedCidrsV4 = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      description = "Additional IPv4 CIDRs rejected for nixbld egress.";
    };

    extraBlockedCidrsV6 = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      description = "Additional IPv6 CIDRs rejected for nixbld egress.";
    };
  };

  config = lib.mkIf cfg.enable {
    environment.systemPackages = [ egressTool ];

    systemd.services.kiln-nixbld-egress = {
      description = "Kiln nixbld build sandbox egress firewall isolation";
      after = [ "network-pre.target" ];
      before = [ "nix-daemon.service" ];
      wantedBy = [ "multi-user.target" ];
      serviceConfig = {
        Type = "oneshot";
        RemainAfterExit = true;
        ExecStart = "${egressTool}/bin/kiln-nixbld-egress apply";
        ExecStop = "${egressTool}/bin/kiln-nixbld-egress teardown";
      };
    };
  };
}
