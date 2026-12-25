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
    # None on an isolated (internal) network.
    if [ -n "$gw" ]; then ip route add default via "$gw" dev br0; fi
fi

# BMC_TLS=<ip>: serve HTTPS with a certificate for <ip> from a test CA,
# both made once into /var/lib/bmc/tls (ca.crt is what clients trust).
tls=()
if [ -n "${BMC_TLS:-}" ]; then
    d=/var/lib/bmc/tls
    if [ ! -f "$d/tls.crt" ]; then
        mkdir -p "$d"
        openssl req -x509 -newkey rsa:3072 -nodes -days 30 \
            -subj "/CN=kiti lab BMC test CA" -keyout "$d/ca.key" -out "$d/ca.crt" \
            -addext basicConstraints=critical,CA:TRUE -addext keyUsage=critical,keyCertSign
        openssl req -newkey rsa:3072 -nodes \
            -subj "/CN=$BMC_TLS" -keyout "$d/tls.key" -out "$d/tls.csr"
        openssl x509 -req -in "$d/tls.csr" -CA "$d/ca.crt" -CAkey "$d/ca.key" -days 30 \
            -extfile <(printf 'subjectAltName=IP:%s\nextendedKeyUsage=serverAuth\n' "$BMC_TLS") \
            -out "$d/tls.crt"
    fi
    tls=(--tls-dir "$d")
fi

exec python3 -u /usr/local/lib/bmc/redfish.py "${tls[@]}" "$@"
