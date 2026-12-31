# Operating system provisioning

`kiti os provision` installs `spec.os.image` on bare-metal nodes through their
BMC. `kiti cluster build` then installs Kubernetes on them over SSH, as on any
other node.

```sh
kiti init
kiti os provision --download-only   # cache everything first (optional)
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
plain HTTP, because firmware cannot do TLS. With virtual-media protocols the
BMC fetches the deploy ISO from the same plain-HTTP port
(`http://<address>:6180/redfish/…`); the ISO carries only the agent and the
kiti CA.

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
deletes them from Ironic and stops Ironic when no provisioned node is left and
no other one is being installed.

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

| `bmc.protocol` | Ironic driver | boot | tested in the lab |
|---|---|---|---|
| `redfish` | `redfish` | iPXE | yes (HTTP and HTTPS with `caFile`) |
| `redfish-virtualmedia` | `redfish` | virtual media | yes |
| `idrac-redfish` | `idrac` | iPXE | yes (standard Redfish only) |
| `idrac-virtualmedia` | `idrac` | virtual media | no: needs Dell's OEM `ImportSystemConfiguration`, which only a real iDRAC has |
| `ilo5-redfish` | `redfish` | iPXE | yes |
| `irmc` | — | — | refused (`os.bmc.protocol`, `metal3.bmc.protocol`): the bundled Ironic has no iRMC driver; iRMC S5 and later speak Redfish, use `redfish` |
| `ipmi` | `ipmi` | iPXE | no |

If Ironic cannot verify a BMC (address, credentials or certificate),
`kiti os provision` stops with `kiti::os::bmc` and Ironic's reason. Correct the
kit and run it again: each run gives Ironic the `bmc` settings of the kit (not
while the node is being installed). A new `protocol` after a failed installation
is used once Ironic has torn that one down with the old settings.

### Running it again

One node that fails while it is installed does not stop the others: its error is
logged at once, and the command ends with it when all nodes are done. If kiti
was interrupted, run `kiti os provision` again. A node that Ironic is still
installing is waited for, not installed again; only a failed installation is
torn down and repeated. If Ironic installed, or is installing, another image
than the kit's now, kiti stops with `kiti::os::other_image` instead of recording
the wrong one.

### Machines without a BMC

A node without `bmc` is provisioned by hand (Ironic `manual-management`): `kiti
os provision` prints `ACTION REQUIRED: power on <node> and boot it from the
network (PXE)` once Ironic waits for it, then, when the image is written and the
machine powered itself off, `power it on again, from its disk`. kiti waits up to
two hours for each step. Run again before the node is finished, it repeats the
request; leave a machine that is already running (the installer or the installed
OS) alone. `kiti os deprovision` asks you to power it off. `kit validate` warns
(`os.bmc.manual`). In workflows (`os.provision`, `os.deprovision`) the requests
appear in the run's progress as `!  <step>: ACTION REQUIRED: …`.

### Per-node images

`nodeImages: {bm-2: {url: …, checksum: sha256:…}}` under `spec.os` gives a node
its own image instead of `image` (`os.node-images` if the node is unknown).
Each distinct image is downloaded and served once.

### Provisioning network

If `interface` does not carry `address`, kiti adds it (a short-lived container
with only `NET_ADMIN` in the host network) and removes it when Ironic stops or
at `kiti deinit`; an address you configured is never touched.
`ironicApiPort` (default 6385, HTTPS API and OS images) and `ironicHttpPort`
(default 6180, plain HTTP for iPXE) change the ports (`ironic.ports`).

Findings: `os.bmc.manual`, `os.node-images`, `ironic.ports`, `os.bmc.address`, `os.bmc.protocol`, `os.ssh`, `os.ssh.key`, `os.ssh.user`,
`os.ssh.host-key`, `os.address`, `os.address.range`, `os.network.prefix`,
`os.network.range`, `os.mac`, `image.checksum`.

In workflows, the plugin `os.provision` takes the input `nodes: [..]` (all
nodes by default).

### Restarting Ironic

A new certificate, API login, deploy ramdisk or Ironic version needs a restart
of Ironic, which then forgets its nodes: an installation still running would
break, and a node already installed would be installed again. So `kiti os
provision`, `os deprovision` and `cluster build` (Cluster API) first ask the
running Ironic for its nodes. While one is being deployed, cleaned, inspected
or removed, or is `active` though kiti did not see it finish (its SSH wait timed
out, say), Ironic keeps running exactly as it is, the command goes on with it
and warns. `kiti os provision` makes the change once its nodes are finished, also
when it finds nothing to install; Cluster API: the next `cluster build`. An
`active` node is finished with `kiti os provision --node <node>`; one deleted from the
kit does not count.

If Ironic has to restart but cannot be asked (its certificate expired, its
password file was replaced, it does not answer) while nodes are unfinished, the
command stops with `kiti::ironic::in_use` and names them. If they may be
installed again, run the `docker rm -f` it shows, then the command. Without
unfinished nodes, Ironic is restarted as before.

When Ironic does not run and every node is installed, nothing reissues its
certificate. If `kiti pki rotate --finish` names only `ironic`, finish with
`--force`; the next start of Ironic gets a new certificate.

## Customising the OS

```yaml
os:
  provider: pxe
  bootMode: uefi            # uefi | uefi-secure-boot | legacy
  rootDevice: /dev/nvme0n1
  packages: [chrony, jq]    # from a reachable repository, or packageMirror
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

### Packages from the Day-0 host

With `packageMirror`, the nodes need no package repository of their own: kiti
serves `packages` and their dependencies from the Day-0 host (Ubuntu 24.04
images, amd64).

```yaml
os:
  packages: [jq, tree]          # names, optionally `name=version`
  packageMirror:
    snapshot: 20261213T000000Z  # snapshot.ubuntu.com; default 20261213T000000Z
```

kiti downloads the archive's signed `InRelease` files of `noble`,
`noble-updates` and `noble-security` from that snapshot, and the `Packages`
indices they list (checked against their SHA256). In a throwaway container of a
pinned Ubuntu 24.04 image without network or capabilities, it checks each
`InRelease` with `gpgv` against the distribution keyring and lets apt pick the
packages and their whole dependency closure (with recommends). An `InRelease`
is kept for later builds only after that check; one whose signature is bad is
downloaded again by the next build. Each `.deb` is downloaded and checked
against the SHA256 of its index entry.

The nodes get a partial archive at
`https://<address>:6385/images/apt-<snapshot>/`: the `InRelease` files
unchanged, the indices and only the needed packages. cloud-init makes it the
node's only apt source, with `Signed-By` the Ubuntu archive keyring, and trusts
the kiti CA for that host only. apt on the node therefore checks the archive
signature, the index hashes and the package hashes itself; nothing is
re-signed and nothing is marked trusted. `spec.host.proxy` is not used for apt
then.

A snapshot fixes the archive's content, so the same kit always installs the
same versions; pick one close to the image's build date. Everything is cached:
`kiti os provision --download-only` downloads the OS images, the deploy
ramdisk and the package mirror and puts the Ironic and resolver images in the
Day-0 registry, after which `kiti os provision` works with the Day-0 host
offline.

Findings: `os.package-mirror.snapshot`, `os.package-mirror.package`,
`os.package-mirror.unused` (warning), `os.package-mirror.user-data` (warning:
`userData.apt` is merged over kiti's apt sources). Errors:
`kiti::os::package_mirror`.

## Bare-metal lab

```sh
cargo xtask bmc up --dir DIR --prefix P --subnet S [--count N] [--memory 3072] [--boot-mode legacy|uefi] \
    [--disk GiB] [--disk2 GiB [--disk2-bus virtio|nvme]] [--tls] [--isolated]
cargo xtask bmc down --prefix P
```

starts empty QEMU/KVM VMs in a container, each behind a Redfish emulator, on
the Docker network `P-net` (172.30.S.0/24; the host is 172.30.S.1 on the
bridge `P-br`). It writes `DIR/nodes.yaml`: the `spec.nodes` fragment and the
provisioning network values to copy into the kit. Each VM needs about 3 GiB of
memory. The host's NAT gives the nodes internet access (for `packages`); with
`--isolated` the network is a Docker `--internal` one and the nodes reach only
the Day-0 host.

The emulator implements standard Redfish (power, boot override, a virtual CD
for virtual media), no vendor OEM extensions. `--tls` serves it over HTTPS
with a certificate from a test CA, written to `DIR/bmc-ca.crt` and set as
`caFile` in `nodes.yaml`. `--disk2` adds a second disk that comes first in the
firmware's disk order, to test `rootDevice` (`/dev/vdb`, or `/dev/nvme0n1`
with `--disk2-bus nvme`). SeaBIOS cannot read NVMe disks of VMs with more than
2 GiB of memory: use NVMe with `--boot-mode uefi`.

Tested end to end on the lab: legacy and UEFI boot, `rootDevice`,
`kernelArgs`, `packages`, `packageMirror` (isolated network, nodes offline,
Day-0 downloads through a dead proxy), `userData`, `spec.host.ntp`, and the
`redfish`,
`redfish-virtualmedia`, `idrac-redfish` and `ilo5-redfish` protocols
(Redfish over HTTPS verified with `caFile`). Not covered: `uefi-secure-boot`
(the lab firmware is not secure-boot), IPMI, and more than one VM at a time.
