#!/bin/bash
# Lab container entrypoint: bridge eth0 so the VMs' taps share the
# provisioning network, then run the Redfish emulator (which starts and
# stops the VMs).
set -euo pipefail

addr=$(ip -4 -o addr show dev eth0 | awk '{print $4}')
gw=$(ip -4 route show default | awk '{print $3}')
mac=$(cat /sys/class/net/eth0/address)

if ! ip link show br0 >/dev/null 2>&1; then
    ip link add br0 type bridge
    ip link set br0 address "$mac"
    ip link set br0 type bridge stp_state 0 forward_delay 0
    ip addr flush dev eth0
    ip link set eth0 master br0
    ip link set br0 up
    ip addr add "$addr" dev br0
    ip route add default via "$gw" dev br0
fi

exec python3 -u /usr/local/lib/bmc/redfish.py "$@"
