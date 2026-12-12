#!/usr/bin/env bash
# Real Linux kernel NAT traversal lab using ip netns + nftables + tc netem.
# Topologies supported:
#   up       <src_nat> <host_nat> [delay_ms] [loss_pct]
#   down     Tear down all namespaces and veth links
#   exec-src <cmd...>   Run a command inside src_ns
#   exec-host <cmd...>  Run a command inside host_ns
#   exec-wan <cmd...>   Run a command inside wan_ns
#
# NAT modes:
#   open | full-cone | port-restricted | sym-random | ipv6-spi
#
# Example (inside WSL2 Ubuntu-22.04 with root):
#   sudo bash wsl-netns-lab.sh up port-restricted sym-random 30 1
#   sudo bash wsl-netns-lab.sh exec-wan ./server &
#   sudo bash wsl-netns-lab.sh exec-host ./piulink-direct ...
#   sudo bash wsl-netns-lab.sh exec-src  ./piulink-direct ...
#   sudo bash wsl-netns-lab.sh down

set -euo pipefail

cleanup() {
  for ns in src_ns nat_src_ns wan_ns nat_host_ns host_ns; do
    ip netns del "$ns" 2>/dev/null || true
  done
  for link in veth-src veth-nsrc-in veth-nsrc-out veth-wan-a veth-wan-b veth-nhost-out veth-nhost-in veth-host; do
    ip link del "$link" 2>/dev/null || true
  done
}

apply_nat_rules() {
  local ns="$1"
  local in_if="$2"
  local out_if="$3"
  local lan_cidr="$4"
  local mode="$5"

  ip netns exec "$ns" sysctl -qw net.ipv4.ip_forward=1
  ip netns exec "$ns" sysctl -qw net.ipv6.conf.all.forwarding=1
  ip netns exec "$ns" nft flush ruleset

  case "$mode" in
    open)
      ip netns exec "$ns" nft -f - <<EOF
table inet filter {
  chain forward {
    type filter hook forward priority 0; policy accept;
  }
}
EOF
      ;;
    full-cone)
      # Note: stock Linux netfilter without xt_FULLCONENAT approximates cone via masquerade + permissive forward.
      ip netns exec "$ns" nft -f - <<EOF
table inet filter {
  chain forward {
    type filter hook forward priority 0; policy accept;
  }
}
table ip nat {
  chain postrouting {
    type nat hook postrouting priority 100; policy accept;
    ip saddr $lan_cidr oifname "$out_if" masquerade persistent
  }
}
EOF
      ;;
    port-restricted)
      ip netns exec "$ns" nft -f - <<EOF
table inet filter {
  chain forward {
    type filter hook forward priority 0; policy drop;
    ct state established,related accept
    iifname "$in_if" oifname "$out_if" accept
  }
}
table ip nat {
  chain postrouting {
    type nat hook postrouting priority 100; policy accept;
    ip saddr $lan_cidr oifname "$out_if" masquerade
  }
}
EOF
      ;;
    sym-random)
      ip netns exec "$ns" nft -f - <<EOF
table inet filter {
  chain forward {
    type filter hook forward priority 0; policy drop;
    ct state established,related accept
    iifname "$in_if" oifname "$out_if" accept
  }
}
table ip nat {
  chain postrouting {
    type nat hook postrouting priority 100; policy accept;
    ip saddr $lan_cidr oifname "$out_if" masquerade fully-random
  }
}
EOF
      ;;
    ipv6-spi)
      ip netns exec "$ns" nft -f - <<EOF
table ip6 filter {
  chain forward {
    type filter hook forward priority 0; policy drop;
    ct state established,related accept
    iifname "$in_if" oifname "$out_if" accept
  }
}
EOF
      ;;
    *)
      echo "Unknown NAT mode: $mode (use open|full-cone|port-restricted|sym-random|ipv6-spi)" >&2
      exit 1
      ;;
  esac
}

cmd_up() {
  local src_mode="${1:-port-restricted}"
  local host_mode="${2:-sym-random}"
  local delay_ms="${3:-20}"
  local loss_pct="${4:-0}"

  cleanup

  for ns in src_ns nat_src_ns wan_ns nat_host_ns host_ns; do
    ip netns add "$ns"
    ip netns exec "$ns" ip link set lo up
  done

  ip link add veth-src type veth peer name veth-nsrc-in
  ip link add veth-nsrc-out type veth peer name veth-wan-a
  ip link add veth-wan-b type veth peer name veth-nhost-out
  ip link add veth-nhost-in type veth peer name veth-host

  ip link set veth-src netns src_ns
  ip link set veth-nsrc-in netns nat_src_ns
  ip link set veth-nsrc-out netns nat_src_ns
  ip link set veth-wan-a netns wan_ns
  ip link set veth-wan-b netns wan_ns
  ip link set veth-nhost-out netns nat_host_ns
  ip link set veth-nhost-in netns nat_host_ns
  ip link set veth-host netns host_ns

  # IPv4 addressing
  ip netns exec src_ns ip addr add 192.168.10.2/24 dev veth-src
  ip netns exec nat_src_ns ip addr add 192.168.10.1/24 dev veth-nsrc-in
  ip netns exec nat_src_ns ip addr add 198.51.100.10/24 dev veth-nsrc-out
  ip netns exec wan_ns ip addr add 198.51.100.1/24 dev veth-wan-a
  ip netns exec wan_ns ip addr add 203.0.113.1/24 dev veth-wan-b
  ip netns exec nat_host_ns ip addr add 203.0.113.20/24 dev veth-nhost-out
  ip netns exec nat_host_ns ip addr add 172.16.20.1/24 dev veth-nhost-in
  ip netns exec host_ns ip addr add 172.16.20.2/24 dev veth-host

  # IPv6 addressing
  ip netns exec src_ns ip -6 addr add 2001:db8:10::2/64 dev veth-src nodad
  ip netns exec nat_src_ns ip -6 addr add 2001:db8:10::1/64 dev veth-nsrc-in nodad
  ip netns exec nat_src_ns ip -6 addr add 2001:db8:ff01::10/64 dev veth-nsrc-out nodad
  ip netns exec wan_ns ip -6 addr add 2001:db8:ff01::1/64 dev veth-wan-a nodad
  ip netns exec wan_ns ip -6 addr add 2001:db8:ff02::1/64 dev veth-wan-b nodad
  ip netns exec nat_host_ns ip -6 addr add 2001:db8:ff02::20/64 dev veth-nhost-out nodad
  ip netns exec nat_host_ns ip -6 addr add 2001:db8:20::1/64 dev veth-nhost-in nodad
  ip netns exec host_ns ip -6 addr add 2001:db8:20::2/64 dev veth-host nodad

  for pair in \
    "src_ns veth-src" \
    "nat_src_ns veth-nsrc-in" \
    "nat_src_ns veth-nsrc-out" \
    "wan_ns veth-wan-a" \
    "wan_ns veth-wan-b" \
    "nat_host_ns veth-nhost-out" \
    "nat_host_ns veth-nhost-in" \
    "host_ns veth-host"; do
    read -r ns dev <<<"$pair"
    ip netns exec "$ns" ip link set "$dev" up
  done

  # Routes
  ip netns exec src_ns ip route add default via 192.168.10.1
  ip netns exec nat_src_ns ip route add default via 198.51.100.1
  ip netns exec host_ns ip route add default via 172.16.20.1
  ip netns exec nat_host_ns ip route add default via 203.0.113.1
  ip netns exec wan_ns sysctl -qw net.ipv4.ip_forward=1
  ip netns exec wan_ns sysctl -qw net.ipv6.conf.all.forwarding=1

  # An open gateway forwards the original IPv4 address without translating it.
  if [ "$src_mode" = open ]; then
    ip netns exec wan_ns ip route add 192.168.10.0/24 via 198.51.100.10
  fi
  if [ "$host_mode" = open ]; then
    ip netns exec wan_ns ip route add 172.16.20.0/24 via 203.0.113.20
  fi

  ip netns exec src_ns ip -6 route add default via 2001:db8:10::1
  ip netns exec nat_src_ns ip -6 route add default via 2001:db8:ff01::1
  ip netns exec host_ns ip -6 route add default via 2001:db8:20::1
  ip netns exec nat_host_ns ip -6 route add default via 2001:db8:ff02::1
  ip netns exec wan_ns ip -6 route add 2001:db8:10::/64 via 2001:db8:ff01::10
  ip netns exec wan_ns ip -6 route add 2001:db8:20::/64 via 2001:db8:ff02::20

  apply_nat_rules nat_src_ns veth-nsrc-in veth-nsrc-out 192.168.10.0/24 "$src_mode"
  apply_nat_rules nat_host_ns veth-nhost-in veth-nhost-out 172.16.20.0/24 "$host_mode"

  if [ "$delay_ms" -gt 0 ] || [ "$loss_pct" -gt 0 ]; then
    ip netns exec wan_ns tc qdisc replace dev veth-wan-a root netem delay "${delay_ms}ms" 5ms loss "${loss_pct}%"
    ip netns exec wan_ns tc qdisc replace dev veth-wan-b root netem delay "${delay_ms}ms" 5ms loss "${loss_pct}%"
  fi

  echo "NAT lab up: src=$src_mode (192.168.10.2 -> 198.51.100.10), host=$host_mode (172.16.20.2 -> 203.0.113.20), wan_delay=${delay_ms}ms, loss=${loss_pct}%"
}

case "${1:-}" in
  up)
    shift
    cmd_up "$@"
    ;;
  down)
    cleanup
    echo "NAT lab torn down."
    ;;
  exec-src)
    shift
    exec ip netns exec src_ns "$@"
    ;;
  exec-host)
    shift
    exec ip netns exec host_ns "$@"
    ;;
  exec-wan)
    shift
    exec ip netns exec wan_ns "$@"
    ;;
  *)
    echo "Usage: $0 {up <src_nat> <host_nat> [delay_ms] [loss_pct] | down | exec-src ... | exec-host ... | exec-wan ...}" >&2
    exit 1
    ;;
esac
