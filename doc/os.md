# Operating system provisioning

`kiti os provision` installs `spec.os.image` on bare-metal nodes through their
BMC. `kiti cluster build` then installs Kubernetes on them over SSH, as on any
other node.

```sh
kiti init
kiti os provision            # all nodes; --node N to pick some
kiti cluster build
# …
kiti cluster remove
kiti os deprovision          # undeploy and forget the nodes
```

## Provider `pxe`

kiti runs Ironic (standalone) on the Day-0 host in three containers:

- the API behind a TLS reverse proxy with basic auth (certificate from the
  workspace PKI, password in `.kiti/secrets/ironic-password`);
- an HTTP server;
- dnsmasq, serving DHCP and network boot on `spec.os.network.interface` to the
  kit's node MACs only.

Each node network-boots into the Ironic agent (pinned by sha256, trusting the
workspace CA), which writes the image to its disk over TLS. The node then
boots the image from disk. Only the iPXE hop (agent kernel and initramfs) uses
plain HTTP, because firmware cannot do TLS.

The image is downloaded once into the cache and verified against
`spec.os.image.checksum`. qcow2 images are converted to raw before they are
served.

Each node gets a config drive read by cloud-init:

- the user `ssh.user` with the public key of `ssh.key`, passwordless sudo, no
  password logins and root login disabled;
- an ed25519 host key that kiti generates and keeps in `.kiti/os/<node>/`.
  It is the only key the node presents, and the only one kiti accepts for it
  later (`cluster build`, `executor run`, …). Do not set `ssh.hostKey` for
  these nodes;
- its static `address`/`prefixLength`, the network `gateway` and
  `spec.host.dns`.

Provisioned nodes are left alone (`Unchanged`) as long as they answer SSH with
that key. `kiti os deprovision` undeploys the nodes (their disks are not wiped),
deletes them from Ironic and stops Ironic when no provisioned node is left.

```yaml
spec:
  os:
    provider: pxe
    image:
      url: https://cloud-images.ubuntu.com/releases/noble/release-20261213/ubuntu-24.04-server-cloudimg-amd64.img
      checksum: "sha256:ce8aacfc51dca2628edf87901336f21d0443bb9961d8523e727f33d76c2c77e2"
    network:
      interface: eno2          # Day-0 host interface on the provisioning network
      address: 172.22.0.1      # Day-0 host address there (Ironic listens here)
      prefixLength: 24         # default 24 (IPv4) / 64 (IPv6)
      gateway: 172.22.0.1
      rangeStart: 172.22.0.100 # DHCP range used while network-booting
      rangeEnd: 172.22.0.199
  nodes:
    - name: bm-1
      address: 172.22.0.11     # static, inside the network, outside the DHCP range
      mac: "52:54:00:aa:00:01" # the NIC that boots from the network
      roles: [control-plane, etcd]
      bmc:
        address: redfish://172.22.1.11/redfish/v1/Systems/1
        username: admin
        password: { env: KITI_BMC_PASSWORD }
      ssh:
        user: kiti
        key: { file: ~/.ssh/id_ed25519 }
```

BMC addresses: `redfish://`, `redfish+https://` (TLS verified against
`bmc.caFile` or the system roots, unless `bmc.insecure`), `redfish+http://`,
`ipmi://host[:port]` and `irmc://host[:port]`. Protocols:

| `bmc.protocol` | Ironic driver | boot |
|---|---|---|
| `redfish` | `redfish` | iPXE |
| `redfish-virtualmedia` | `redfish` | virtual media |
| `idrac-redfish` | `idrac` | iPXE |
| `idrac-virtualmedia` | `idrac` | virtual media |
| `ilo5-redfish` | `redfish` | iPXE |
| `irmc` | `irmc` | iPXE |
| `ipmi` | `ipmi` | iPXE | Nodes without a BMC are rejected
(`os.bmc`).

Findings: `os.bmc`, `os.bmc.address`, `os.ssh`, `os.ssh.key`, `os.ssh.user`,
`os.ssh.host-key`, `os.address`, `os.address.range`, `os.network.prefix`,
`os.network.range`, `os.mac`, `image.checksum`.

In workflows, the plugin `os.provision` takes the input `nodes: [..]` (all
nodes by default).

## Customising the OS

```yaml
os:
  provider: pxe
  bootMode: uefi            # uefi | uefi-secure-boot | legacy
  rootDevice: /dev/nvme0n1
  packages: [chrony, jq]    # needs a reachable package repository
  kernelArgs: [isolcpus=2-7, nohz_full=2-7]
  userData:                 # merged into kiti's cloud-config
    write_files: [{path: /etc/motd, content: "edge site\n"}]
```

`userData` is merged into kiti's cloud-config: lists are appended and objects
merged one level deep. Keys kiti owns (its user, SSH keys, host keys) are
refused (`os.user-data`). `spec.host.ntp` is set through cloud-init.

Ironic and cloud-init cannot add kernel parameters to a whole-disk image, so
kiti applies `kernelArgs` over SSH after the first boot (with `grubby`, or a
`/etc/default/grub.d` drop-in plus `update-grub`), reboots once and checks
`/proc/cmdline`. For real-time kernels, use an RT image plus `kernelArgs`.

## Bare-metal lab

```sh
cargo xtask bmc up --dir DIR --prefix P --subnet S [--count N] [--memory 3072] [--boot-mode legacy|uefi]
cargo xtask bmc down --prefix P
```

starts empty QEMU/KVM VMs in a container, each behind a Redfish emulator, on
the Docker network `P-net` (172.30.S.0/24; the host is 172.30.S.1 on the
bridge `P-br`). It writes `DIR/nodes.yaml`: the `spec.nodes` fragment and the
provisioning network values to copy into the kit. Each VM needs about 3 GiB of
memory. Legacy BIOS boot is the tested path.
