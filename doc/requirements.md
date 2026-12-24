# Requirements

## Day-0 host

The machine kiti runs on. It needs network access to the internet only while
it downloads and mirrors (`kiti service build`, `cluster build`); after that,
installs work offline.

| | Minimum | Recommended |
|---|---|---|
| CPU | 2 cores | 4 cores or more (KIND and Cluster API run clusters here) |
| Memory | 2 GiB free | 4 GiB free for KIND or Cluster API, plus about 3 GiB per lab VM |
| Disk | 5 GiB free in the workspace | 20 GiB or more: every image and chart is mirrored there |
| OS | Linux, x86-64 or arm64 | a current distribution with systemd |
| Container runtime | Docker or Podman (API reachable by the user) | Docker 25 or newer |

Bare-metal provisioning (`os.provider: pxe`, `cluster.provider: capi`)
also needs an interface on the provisioning network, with the kit's
`address` on it, and nothing else serving DHCP there.

`kiti doctor -k kit.yaml` checks most of this before you start.

## Nodes

| | RKE2 / kubeadm | Cluster API + Metal3 |
|---|---|---|
| Access | SSH (key or password) with passwordless sudo, host key pinned or known | a BMC (Redfish or IPMI) |
| OS | a systemd Linux with cloud-init or already installed (Ubuntu 24.04 is tested) | written by kiti from `image` |
| CPU / memory | 2 cores / 4 GiB per control-plane node, 2 GiB per worker | same |
| Network | reach the Day-0 host (registry port) | boot from the provisioning network |
| Container runtime | installed by kiti (containerd) | installed by RKE2 |

kubeadm needs swap off on the nodes (or `failSwapOn: false` in the kit's
`kubelet` settings).

## Supported versions

kiti pins every component it installs; the versions are listed in
[Clusters](clusters.md) and in the service catalog.
