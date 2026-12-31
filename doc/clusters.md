# Clusters

```sh
kiti cluster build -k kit.yaml        # create, or verify the existing cluster matches the kit
kiti cluster remove -k kit.yaml
kiti cluster kubeconfig -k kit.yaml   # path of the admin kubeconfig (.kiti/run/kubeconfig, 0600)
kiti cluster kubeconfig -k kit.yaml --export admin.yaml   # this cluster's context alone
kiti cluster kubeconfig -k kit.yaml --merge               # into $KUBECONFIG / ~/.kube/config
kiti cluster build -k kit.yaml --download-only            # cache artifacts and mirror images, touch no node
kiti cluster snapshot -k kit.yaml     # save etcd to .kiti/snapshots (kubeadm, RKE2)
kiti cluster restore FILE -k kit.yaml --force   # replace the state with a snapshot (kubeadm)
```

`--export PATH` writes the cluster's context alone (mode 0600, replaced
atomically). `--merge` merges it into the first file of `$KUBECONFIG` (else
`~/.kube/config`) and makes it current. The cluster, user and context are
named `kiti-<kit>`, and merging replaces only entries of that name. Where the
file is a symlink, both options write the file it points to and keep the link,
unless the link is in a directory anybody can write to.

`--download-only` (kind, rke2, kubeadm, capi) caches the provider's artifacts
in the workspace and mirrors its images into the Day-0 registry, every one
verified by digest, touching no node; a later `kiti cluster build` then works
with the Day-0 host offline. Running it again downloads and copies nothing.

An image already complete in the Day-0 registry is not looked up upstream when
its reference has a digest. One named by tag only is, as the tag may have
moved; when nothing answers for the upstream or the proxy to it (no name
resolution, no route, connection refused, timeout), kiti uses the image
mirrored earlier and warns. It waits for such a registry once per run, not for
every image. Any other failure stops the build: an unknown image, a refused
login, a failed TLS handshake, and every error a proxy answers with, 502 and
504 included, because kiti cannot tell a missing network from a wrong setting
there.

Images the Day-0 host runs itself, the KIND node image and Ironic, are taken
from the host's image store when it has the pinned digest. Otherwise kiti
loads them from the Day-0 registry: it copies the image for the host's
platform out of the registry, verifies every manifest and blob, and loads it
so that the pinned reference resolves as after `docker pull <repo>@<digest>`
(Docker with the containerd image store, or Podman). Only when the registry
does not hold the image either is it pulled from upstream. To bring such an
image in with `kiti image import`, use an archive that holds all its platforms
(`skopeo copy --all docker://kindest/node@sha256:… oci-archive:node.tar`); a
single-platform `docker save` changes the digest, and kiti will not use it.

For `provider: capi`, `--download-only` fetches the Cluster API, RKE2
bootstrap and control-plane, Metal3 IPAM, CAPM3, Bare Metal Operator and
cert-manager manifests, the deploy kernel and ramdisk, the OS image, the RKE2
tarball and `install.sh`, and mirrors every image they use: the provider
controllers, RKE2 and its CNI, kube-vip, Ironic, and the management cluster's
KIND node image (with the `kind` binary).

Every provider applies `spec.host.ntp` and `spec.host.proxy` on its nodes (see
[Kit configuration](configuration.md)).

`kiti init` must have run first: every provider makes the nodes pull
images through the Day-0 registry.

## KIND (`provider: kind`)

Local clusters in containers, for development and CI.

```yaml
spec:
  host: {address: 192.168.0.10}    # must be reachable from containers (not loopback)
  cluster:
    provider: kind
    version: v1.34.11              # one of the node images pinned by kiti
    controlPlanes: 1
    workers: 1
    network: {podCidr: 10.42.0.0/16, serviceCidr: 10.43.0.0/16}
    portMappings:
      - {containerPort: 443, hostPort: 8443}   # listenAddress defaults to 127.0.0.1
    featureGates: {ContainerStopSignals: true}
    runtimeConfig: {"api/alpha": "true"}
    nodeLabels: {example.com/zone: lab}
    extraMounts:
      - {hostPath: /srv/data, containerPath: /mnt/data, readOnly: true}
    kubeadmConfigPatches:
      - |
        kind: ClusterConfiguration
        apiServer:
          certSANs: [k8s.example.test]
    containerdConfigPatches:
      - |
        [plugins."io.containerd.cri.v1.images"]
          max_concurrent_downloads = 7
```

- kiti downloads a pinned, digest-verified `kind` binary into the workspace
  and uses pinned node images.
- Every node's containerd trusts the Day-0 registry (kiti CA, registry
  login) and mirrors `docker.io`, `registry.k8s.io`, `quay.io`, `ghcr.io`
  and `gcr.io` through it (`<registry>/<upstream>/<repository>`), falling
  back to the upstream for images not mirrored. Every other registry kiti mirrored images from (recorded in
  `.kiti/run/mirrored-registries.json`) or has a login for (`spec.registry.upstream`) is
  mirrored too; a registry first seen after the cluster was built (by `kiti service build` or
  `kiti image import`) reaches the nodes at once: KIND and kubeadm nodes get its
  `certs.d` entry in place (containerd reads it on every pull, no restart).
  RKE2 renders its mirror configuration only when it starts, so for
  `provider: rke2` kiti warns: run `kiti cluster build` again. Cluster API
  machines get theirs when they are installed: `kiti cluster build` updates the
  templates, but kiti neither writes to running machines nor checks whether
  they take the change, so it warns that they may keep pulling from the new
  registry directly. To avoid that, run `kiti service build` before the first
  `kiti cluster build`. After `kiti service build` the cluster deploys without
  internet access (with Cluster API, only if the machines know every registry).
- kiti records the registries the nodes know in `.kiti/run/node-registries.json`,
  so one that a failed or interrupted run did not deliver is delivered, or
  warned about, by the next run that mirrors images. With Cluster API the
  record keeps the registries the first machines were installed with, so the
  warning above is repeated on later runs. A cluster built by kiti 0.1.0 has no
  record: the warning then names every registry outside the built-in list, also
  those its machines know.
- With more than one control-plane node, `kind` runs a load balancer in front
  of them (`docker.io/envoyproxy/envoy:v1.36.2`, the image the pinned `kind`
  names). kiti pins it by digest and treats it like the node image:
  `--download-only` mirrors it, and `cluster build` loads it from the host store
  or the Day-0 registry and tags it for `kind`, so an HA KIND cluster also
  builds offline.
- `featureGates`, `runtimeConfig`, `nodeLabels`, `extraMounts`,
  `kubeadmConfigPatches` and `containerdConfigPatches` are passed on to `kind`.
  Each is added after kiti's own settings and never replaces them. kiti
  refuses the settings it owns: the `ingress-ready` label (`kind.label`);
  mounts over `/etc/containerd/certs.d` and paths that are not absolute
  (`kind.mount`); `KubeletConfiguration` patches (use `kubelet`) and
  `ClusterConfiguration.networking` patches (use `network`), and containerd
  patches touching registries (use `spec.registry`) (`kind.patch`). A host path
  that is the workspace `.kiti` directory, lies inside it, or contains it (the
  kit's own directory, `/`) is refused at build (`kiti::kind::mount`, symlinks
  resolved), so keys and tokens never reach the nodes.
- KIND clusters cannot change in place: a changed topology (including the
  settings above) is reported; remove and build again.
- When `cluster build` is interrupted or times out while `kind` creates the
  cluster, the next one stops (`kiti::kind::interrupted`): run
  `kiti cluster remove`, then build again.
- Podman is used when it is the selected container runtime.

## Nodes (RKE2, kubeadm)

SSH-driven providers install on the machines in `spec.nodes`. Host keys are
always verified (pin `hostKey`, or have the node in `known_hosts`;
`--accept-new-host-keys` records unknown ones). The first node with role
`control-plane` creates the cluster. Every file kiti writes is compared
first, so a second `build` changes and restarts nothing. A change that needs a
service restart leaves a `restart-pending` file on the node
(`/var/lib/kiti/rke2`, `/etc/kiti/kubeadm`) until the services were restarted
(kubeadm) or systemd accepted the restart (RKE2), so a `build` interrupted before
that is completed by the next one.

```sh
kiti cluster build  -k kit.yaml                   # create, then join every listed node
kiti cluster join   -k kit.yaml --node worker-2   # install and join named nodes
kiti cluster remove -k kit.yaml --node worker-2   # cordon, delete, clean up (node still listed)
kiti cluster remove -k kit.yaml                   # every node, workers first
```

Removing a node only cordons it before deleting it: pods are not evicted
first. Upgrades are not supported yet.

### Test nodes

`cargo xtask nodes up --dir DIR --count 2 [--prefix P --subnet S]` starts
privileged systemd containers reachable over SSH and writes a `spec.nodes`
fragment with pinned host keys; `cargo xtask nodes down [--prefix P]` removes
them. They share the host's kernel, see its swap and resolve through the
container runtime's DNS, so test kits relax a few checks: for RKE2,
`config: {kubelet-arg: [fail-swap-on=false], kube-proxy-arg: [conntrack-max-per-core=0]}`;
for kubeadm, the settings at the end of its section below.

## RKE2 (`provider: rke2`)

RKE2 on machines listed in `spec.nodes`, installed over SSH.

```yaml
spec:
  nodes:
    - {name: cp-1, address: 10.0.0.11, roles: [control-plane, etcd], ssh: {user: kiti, key: {file: id_ed25519}}}
    - {name: w-1,  address: 10.0.0.21, roles: [worker], labels: {zone: a}, ssh: {user: kiti, key: {file: id_ed25519}}}
  cluster:
    provider: rke2
    version: v1.35.12+rke2r1     # one of the releases pinned by kiti (default: the newest)
    cni: canal                   # canal | calico | cilium | none
    network: {podCidr: 10.42.0.0/16, serviceCidr: 10.43.0.0/16}
    token: {file: secrets/rke2-token}   # optional; generated into .kiti/secrets/rke2-token
    config:                      # extra keys for every node's /etc/rancher/rke2/config.yaml
      disable: [rke2-ingress-nginx]
```

- Pinned releases: `v1.35.12+rke2r1` (default) and `v1.34.13+rke2r1`, amd64 and arm64.
  The Day-0 host downloads `rke2.linux-<arch>.tar.gz` (verified against the
  release's sha256) and mirrors the release's core images and those of the
  chosen CNI into the Day-0 registry. Nodes download nothing themselves.
- On every node kiti uploads the tarball (skipped when unchanged), extracts it
  into `/usr/local`, and writes (0600) `/etc/rancher/rke2/config.yaml` (token,
  `server` for joining nodes, `node-name`, `node-ip`, `node-label` from the node's
  `labels`; on servers also `tls-san`, `cni`, `cluster-cidr`, `service-cidr`)
  and `/etc/rancher/rke2/registries.yaml`: `docker.io`, `registry.k8s.io`,
  `quay.io`, `ghcr.io` and `gcr.io` are pulled through the Day-0 registry
  (`<registry>/<upstream>/<repository>`, kiti CA, registry login), and so is
  every other registry kiti mirrored images from (see KIND above).
- Nodes with `control-plane` and `etcd` run `rke2-server`; RKE2 always runs
  both together, so a node with only one of them is rejected. Other nodes run
  `rke2-agent`. The first control-plane node creates the cluster; the other
  servers join it one at a time on port 9345, then the agents, four at a time.
  Servers stay schedulable; add `node-taint` in `config` to keep workloads off.
- `config` keys are merged over kiti's: lists are appended, other values
  replace kiti's. `token`, `server`, `node-name`, `node-ip`, `cni`,
  `cluster-cidr` and `service-cidr` are set by kiti and rejected there.
- `build` is idempotent: a unit is (re)started only when its files changed;
  a second run reports `Unchanged`. `node-label` only applies when a node
  registers.
- `kiti cluster join --node N` installs the named nodes;
  `kiti cluster remove --node N` cordons and deletes the Node, then runs
  `rke2-killall.sh` and `rke2-uninstall.sh` on it. The first control-plane
  node cannot be removed this way, nor more than one server at a time when that
  would break etcd quorum. `kiti cluster remove` uninstalls every node (agents
  first) and deletes the kubeconfig and the generated token.
- Upgrades are not supported yet: a node running a different RKE2 version is
  reported and left alone.
- The admin kubeconfig is copied from the first server and points at
  `https://<its address>:6443`.

## kubeadm (`provider: kubeadm`)

Upstream Kubernetes on the kit's machines, installed over SSH.

```yaml
spec:
  nodes:
    - {name: cp-1, address: 192.168.20.11, roles: [control-plane, etcd], ssh: {user: kiti, key: {file: ~/.ssh/id_ed25519}}}
    - {name: worker-1, address: 192.168.20.21, roles: [worker], ssh: {user: kiti, key: {file: ~/.ssh/id_ed25519}}}
  cluster:
    provider: kubeadm
    version: v1.35.12              # pinned by kiti: v1.35.12 (default), v1.34.13
    cni: flannel                   # or `none` (install a CNI as a service)
    network: {podCidr: 10.42.0.0/16, serviceCidr: 10.43.0.0/16}
    controlPlaneEndpoint: 192.168.20.10   # VIP/LB; required with >1 control plane
    token: {env: KITI_KUBEADM_TOKEN}      # optional; generated when omitted
```

```sh
kiti cluster build -k kit.yaml                 # init the first control plane, join the rest
kiti cluster join -k kit.yaml --node worker-2  # install and join one node
kiti cluster remove -k kit.yaml --node worker-2
kiti cluster remove -k kit.yaml                # every node, workers first
```

- Offline: the Day-0 host downloads digest-pinned kubeadm, kubelet,
  kubectl, containerd 2.4 (+ its systemd unit), runc, CNI plugins, crictl
  and the flannel manifest into the workspace cache, and pushes them over
  SSH. The control-plane images and the CNI images are mirrored into the
  Day-0 registry; containerd pulls through it (`certs.d`, upstream image
  names unchanged).
- Node files: binaries in `/usr/local/bin` (runc in `/usr/local/sbin`, CNI
  plugins in `/opt/cni/bin`), `/etc/containerd/config.toml` (systemd
  cgroups, pause image of the release), kubelet unit and kubeadm drop-in,
  `overlay`/`br_netfilter` and the forwarding sysctls (persisted in
  `/etc/modules-load.d`, `/etc/sysctl.d`).
- `kubeadm init`/`join` read generated configuration files (mode 0600,
  deleted after use): the bootstrap token and certificate key never appear
  in a command line. The token is generated once into `.kiti/secrets/`
  (or taken from `token`), refreshed for one hour before each join; joining
  nodes pin the CA public-key hash. Extra control planes get the
  certificates through `kubeadm init phase upload-certs`.
- Control-plane nodes that also have role `worker` are schedulable (no
  control-plane taint). `etcd` is stacked on control planes only. Node
  `labels` are applied to the Node objects.
- A second `build` changes nothing and restarts nothing (`Unchanged`).
  Upgrades are not supported: a node running another version is an error.
- If kiti or the connection dies during `kubeadm init` or `join`,
  `/etc/kiti/kubeadm/started` stays on the node. The next `build` resets the
  node and tries again when it cannot be a cluster member yet; when it may be
  one, kiti stops (`kiti::kubeadm::interrupted`) and leaves the choice to you:
  `remove --node` it and build again, or delete that file if the node works.
  kiti also stops, and resets nothing, when a node has only part of a cluster's
  files: etcd's pod without `kubelet.conf`, etcd data alone, or `admin.conf`
  alone. `remove --node` is refused while `kubeadm` still runs on the node.
- `remove --node` cordons, runs `kubeadm reset` (which also leaves etcd
  for control planes), deletes the Node and removes kiti's files,
  `/etc/kubernetes`, `/var/lib/{kubelet,etcd,containerd}` and
  `/etc/cni/net.d`. For a control plane, kiti first asks etcd on a control
  plane that stays (`etcdctl` in its container) for the members and their
  health, removes the member, and checks that it is gone before it wipes the
  data. It refuses to remove every control plane, more than half of the etcd
  members at once, or a member without which the healthy ones would be no
  majority, and it stops when etcd gives no clear answer.
- Node prerequisites (not installed by kiti): systemd, `iptables`,
  `conntrack`, `socat`, `ethtool`, `ip`, `modprobe`, `pgrep` (procps),
  `sudo` without password, swap off (or `kubelet: {failSwapOn: false, resolvConf: /etc/kiti-test/resolv.conf}`).
  `disableSwap: true` makes kiti turn swap off for good (it comments out swap
  lines in `/etc/fstab`, masks `.swap` units and runs `swapoff -a`); off by
  default. `kiti doctor` checks these prerequisites except `pgrep` (`node.prereq`,
  `node.swap`).

Test-bed knobs (all optional): `kubelet` and `kubeProxy` merge extra fields
into `KubeletConfiguration` / `KubeProxyConfiguration`;
`ignorePreflightErrors` passes check names to kubeadm. For the systemd
node containers of `cargo xtask nodes`:

```yaml
    kubelet: {failSwapOn: false, resolvConf: /etc/kiti-test/resolv.conf}
    kubeProxy:
      conntrack: {maxPerCore: 0, tcpEstablishedTimeout: 0s, tcpCloseWaitTimeout: 0s}
    ignorePreflightErrors: [Swap, SystemVerification]
```

### A control plane that is gone for good

kiti connects to every node of the kit, so `remove --node` cannot remove a
machine that no longer answers. Take it out by hand, **in this order**, while
the other control planes still have an etcd quorum. Until its etcd member is
removed, a dead node counts against the quorum, also after it left the kit, and
losing one more control plane can stop the cluster.

The stored kubeconfig and the other nodes use `controlPlaneEndpoint`. Without a
separate one (a VIP or load balancer) that is the first control plane, so losing
that node breaks the kubeconfig too: add
`--server https://<address of a healthy control plane>:6443` to `kubectl`.

```sh
# 1. The etcd member: on a healthy control plane, as root.
etcdctl() {
  crictl exec "$(crictl ps --name '^etcd$' -q)" etcdctl --endpoints https://127.0.0.1:2379 \
    --cacert /etc/kubernetes/pki/etcd/ca.crt --cert /etc/kubernetes/pki/etcd/server.crt \
    --key /etc/kubernetes/pki/etcd/server.key "$@"
}
etcdctl member list -w table        # the ID of the dead node's member
etcdctl member remove <ID>
# 2. The Node object.
kubectl --kubeconfig .kiti/run/kubeconfig delete node cp-3
# 3. Its entry in the kit's spec.nodes.
```

## Snapshots of the cluster state (kubeadm, RKE2)

etcd holds every object of the cluster. With a single control plane, losing it
loses the cluster, unless there is a snapshot:

```sh
kiti cluster snapshot -k kit.yaml                    # .kiti/snapshots/<kit>-<unix time>.db
kiti cluster snapshot -k kit.yaml --to /mnt/backup/  # a directory, or a new file
```

- It is taken on the first control plane that answers and whose etcd member is
  healthy (kubeadm: `etcdctl snapshot save` in the etcd container; RKE2:
  `rke2 etcd-snapshot save`). The other control planes may be down.
- The copy is checked against the SHA-256 on the node and the hash etcd stores
  in every snapshot. It gets its final name only after that; a failed copy is
  deleted, also after Ctrl-C or SIGTERM. A kiti killed with `kill -9` leaves
  `<file>.part` (mode 0600), which you can delete.
- The copy on the node is removed at the end, also after an error. When kiti is
  interrupted or loses the connection it stays, readable by root only, until the
  next snapshot on that node: delete `/var/lib/etcd/kiti-snapshot` (kubeadm) or
  `/var/lib/kiti/rke2/snapshot` (RKE2).
- Two files are written, both mode 0600: the snapshot, and `<file>.json` with the
  kit, provider, version, node, time, size, SHA-256, the fingerprint of the
  cluster's CA and (kubeadm) the etcd revision. Keep them together. An existing
  file is never overwritten. `-o json` prints the same fields and the path.
- kiti stops when the snapshot would leave the node's disk nearly full
  (`kiti::snapshot::space`): etcd fails on a full disk.
- Only `kubeadm` and `rke2` clusters have snapshots. There is no schedule and no
  remote storage: run the command from cron and copy the files elsewhere.

**A snapshot contains every Secret of the cluster**, on kubeadm in plain text.
Store it encrypted, and like a root password. Copy it off the Day-0 host too:
`kiti deinit --purge` deletes `.kiti` with the snapshots in it.

A snapshot alone is not enough to get a cluster back. Keep these too:

- RKE2: the server token (`spec.cluster.token`, or `.kiti/secrets/rke2-token`,
  which `kiti cluster remove` deletes). It decrypts the cluster's keys inside the
  snapshot; without it the snapshot is useless.
- kubeadm: `/etc/kubernetes/pki` of a control plane. The cluster's CA and the key
  that signs service account tokens are not in etcd.

### Restoring a snapshot

```sh
kiti cluster restore .kiti/snapshots/edge-1767170000.db -k kit.yaml --force
```

This is for kubeadm clusters; for RKE2 see [Restoring on RKE2](#restoring-on-rke2).

**A restore takes the whole cluster back to the time of the snapshot.** Objects
created since then are gone, deleted ones come back, and changes are undone.
Pods of objects that are gone are stopped; data in volumes and on disks is not
touched. The API is down for a few minutes; pods on workers keep running
meanwhile. Without `--force` nothing happens (`kiti::cluster::restore_force`).

It is for a cluster that has **one control plane**, whose etcd need not run
any more. Before kiti stops anything it checks:

- the snapshot is intact (the hash inside it, and the SHA-256 in its `.json`);
- it is from this cluster (the CA is the same), and from the same provider and
  Kubernetes minor version;
- every control plane of the kit answers, and only one of them holds etcd data;
  if etcd answers, it knows of no other member. If it does not, kiti warns: a
  control plane that is not in the kit must not run any more;
- no `kubeadm` runs, the PKI and the manifests are there, containerd and the
  kubelet are active;
- the node's disk has room for the snapshot twice.

The Day-0 host needs free memory of the snapshot's size while it uploads it.

Then `etcdutl snapshot restore` builds and verifies the new data directory next
to the live one. Only when that is complete kiti stops the control plane (it
moves the four static pod manifests to `/etc/kubernetes/kiti-restore`), swaps the
directories and starts it again. Once the API answers, kiti restarts the kubelet
on every node of the kit: a pod deleted after the snapshot is back, and a kubelet
that had already ended it would leave it Terminating for ever. Where that fails,
or a node cannot be reached, kiti only warns. Run `systemctl restart kubelet`
there, and on nodes that are not in the kit. Pods that ended after the snapshot may stay
listed as `Completed`: their replacements run, and they can be deleted.

etcd's revision is raised to the current time in milliseconds, so kubelets and
controllers notice that their caches are old, also when you restore several
snapshots in turn. The time is the Day-0 host's: its clock must not have been
turned back since the last restore. If it was, kiti goes beyond the revision that
a running etcd reports. When etcd is broken, or stopped by an interrupted restore,
nothing reports it and the revision can go back: set the clock first.

The etcd data from before stays on the node, readable by root only, in
`/var/lib/etcd/before-restore-<unix time>/member`. It takes as much space as
etcd: delete it once all is well.

When a step fails, kiti puts that data back and starts the control plane again
(`kiti::snapshot::rolled_back`). If it cannot, or if the API does not come up
afterwards, it says so (`kiti::snapshot::unfinished`).

**Do not interrupt a restore.** Ctrl-C, `kill` or a lost connection ends kiti at
once, without putting anything back; a command that already runs on the node goes
on to its end. What it leaves depends on the moment:

- Until kiti logs "stopping the control plane" the cluster is as it was. A copy
  of the snapshot may stay on the node: `/var/lib/etcd/kiti-restore.*` (root
  only; the next restore deletes it), and one still being uploaded in
  `/tmp/.kiti-upload.*` (mode 0600, of the SSH user). Delete them: they hold the
  cluster's Secrets.
- After that the control plane is stopped and stays so, also after a reboot. Run
  the same `restore` again to finish it, or undo it. Until then `cluster build` and
  `cluster remove --node` of that control plane refuse to run
  (`kiti::kubeadm::restore_interrupted`). `cluster remove` of the whole cluster
  does run, and deletes the data from before as well.

kiti restarts the kubelets once the API answers. If it gave up waiting for the API
or was interrupted then, run `systemctl restart kubelet` on every node yourself
after the API is back, or pods may stay `Terminating`.

A restore that is run again after an interruption cannot tell which data was the
original. Its messages name `before-restore-*`: the oldest one since the first
attempt is it, or `/var/lib/etcd/member` when there is none.

#### Undoing a restore

As root on the control plane, with the `before-restore-*` directory that belongs
to the restore (after several, the times tell):

```sh
mkdir -p /etc/kubernetes/kiti-restore
mv /etc/kubernetes/manifests/{etcd,kube-apiserver,kube-controller-manager,kube-scheduler}.yaml /etc/kubernetes/kiti-restore/
crictl pods --state Ready --label component=etcd     # repeat until it lists nothing
{ [ ! -e /var/lib/etcd/member ] || mv -T /var/lib/etcd/member /var/lib/etcd/restored-member; } &&
  mv -T /var/lib/etcd/before-restore-<unix time>/member /var/lib/etcd/member &&
  mv /etc/kubernetes/kiti-restore/*.yaml /etc/kubernetes/manifests/
rmdir /etc/kubernetes/kiti-restore
systemctl restart kubelet     # on every node
```

If pods ran on the restored state, restart those that watch the API as well
(`kubectl -n kube-system rollout restart daemonset,deployment`): the revision goes
back this way.

After an interrupted restore, some of these files may be in the second place
already: skip those moves. Never move the manifests back while
`/var/lib/etcd/member` is missing: etcd would start an empty cluster.

#### Several control planes

kiti refuses to restore while etcd runs on more than one
(`kiti::snapshot::several_control_planes`): each would have to be stopped and
emptied at the right moment. Make it a cluster of one first, then let the others
join the restored one:

1. `kiti cluster remove --node cp-3`, then `cp-2`, one at a time. Leave them in
   the kit. If etcd has lost its quorum, they cannot be removed like this: run
   `kubeadm reset -f` on them, and restore on the one that is left.
2. `kiti cluster restore FILE --force`.
3. The snapshot brings their Node objects back:
   `kubectl delete node cp-2 cp-3`.
4. `kiti cluster build` joins them again.

#### Restoring into another cluster

A cluster that was removed and built again, even from the same kit, is another
cluster: it has a new CA (`kiti::snapshot::other_cluster`). `--other-cluster`
skips that check, and the one for a missing `.json`; provider and version are
still compared when they are known. kiti does nothing else for this case:

- Put the old `/etc/kubernetes/pki` back on the node before `kubeadm init` runs.
  With another PKI the objects return, but service account tokens and the CA
  stored in the cluster do not match: pods cannot reach the API until they are
  restarted, and nodes cannot join.
- Run `kiti cluster build` afterwards, which stores the kubeconfig again, and
  delete the Node objects of machines that are gone.

#### Restoring on RKE2

kiti does not restore RKE2 clusters (`kiti::cluster::unsupported`). RKE2 has its
own procedure, described in [its documentation](https://docs.rke2.io/datastore/backup_restore).
It is RKE2's, not kiti's: kiti neither runs nor checks any of it. What it does to
the objects of the cluster is the same as above.

You need a snapshot from the same RKE2 minor version, and the **server token the
cluster had when it was taken**, in `/etc/rancher/rke2/config.yaml` (`token:`): it
decrypts the cluster's keys in the snapshot. For a cluster with one server, as
root:

```sh
# On the server. Copy the .db file there first and compare its SHA-256 with the .json.
systemctl disable --now rke2-server     # a reboot must not start it half-way
rke2 server --cluster-reset --cluster-reset-restore-path=/root/edge-1767170000.db --etcd-s3=false
# Go on only if both are true, see below: it ended with "Managed etcd cluster membership
# has been reset, restart without --cluster-reset flag now", and this directory exists:
ls -d /var/lib/rancher/rke2/server/db/etcd/member/wal && systemctl enable --now rke2-server

# On every agent
systemctl restart rke2-agent
```

RKE2 does not raise etcd's revision: also restart the pods that watch the API,
for example with `kubectl -n kube-system rollout restart daemonset,deployment`.
Delete the copy of the snapshot. With several servers, follow RKE2's
documentation: the others have to be emptied and join again.

With a `data-dir` in RKE2's configuration, the paths here start with that
directory instead of `/var/lib/rancher/rke2`. `--etcd-s3=false` matters when the
configuration has S3 snapshots: RKE2 would look for the file in the bucket.

**Never start `rke2-server` or run `kiti cluster build` when the message above did
not appear, or `/var/lib/rancher/rke2/server/db/etcd/member/wal` is missing.** RKE2
first renames `db/etcd` to `db/etcd-old-<unix time>` and then writes the new data.
If the reset fails or is interrupted in between, `rke2-server` would start an empty
or half-written cluster. The original data is in `etcd-old-*`. To go back to it,
make sure that no `rke2 server` process runs any more, then:

```sh
rke2-killall.sh
# With the time of this reset. It stops before the start when a step fails.
cd /var/lib/rancher/rke2/server/db &&
  { [ ! -e etcd ] || mv -T etcd etcd-incomplete; } &&
  mv -T etcd-old-<unix time> etcd &&
  ls -d etcd/member/wal &&
  systemctl enable --now rke2-server
```

## Cluster API + Metal3 (`provider: capi`)

Installs an RKE2 cluster on bare-metal machines that have only a BMC and no
network access beyond the Day-0 host.

```yaml
cluster:
  provider: capi
  version: v1.35.12+rke2r1             # an RKE2 release pinned by kiti
  cni: canal
  controlPlaneEndpoint: 172.22.0.200   # kube-vip VIP: in the node network, outside the DHCP range
  infrastructure:
    provider: metal3
    image: { url: https://…/ubuntu-24.04-server-cloudimg-amd64.img, checksum: "sha256:…" }
    bootMode: uefi                     # uefi | uefi-secure-boot | legacy
    rootDevice: /dev/vda               # optional; the default is /dev/sda
    provisioning: { interface: eno2, address: 172.22.0.1, rangeStart: 172.22.0.50, rangeEnd: 172.22.0.99, gateway: 172.22.0.1, prefixLength: 24 }
    nodeNetwork: { dns: [172.22.0.1] }
```

Every node needs `mac`, `bmc` and a static `address` inside the provisioning
network. The kit's node labels go on the BareMetalHost and reach the workload
node: CAPM3 keeps prefixed labels in sync, and kiti also sets every label on
the Node once it is Ready. The number of control-plane nodes (`control-plane` + `etcd`) must be
odd.

Every node's `ssh.user` is created on the machine with the public half of its
`ssh.key` (kiti reads the private key at build time and never stores it),
passwordless `sudo` and a locked password; the nodes of one role share their
bootstrap data, so each of them accepts every key of that role. Without
`ssh.key` a node gets no login (`capi.login` warning) and `kiti exec` cannot
reach it.

Host keys are pinned without trust on first use: once a node is Ready, kiti
reads its `/etc/ssh/ssh_host_ed25519_key.pub` over the workload cluster's API
(TLS verified against the cluster CA), using a short-lived pod in `kube-system`
on that node that mounts only that file read-only and runs the release's
`hardened-kubernetes` image, already on every node. The pod is then deleted.
The key is stored in `.kiti/os/<node>/ssh_host_ed25519_key.pub`, where kiti
pins the host keys of the machines it installs, so `kiti exec` and every other
SSH connection to the node verify against it. `cluster remove` deletes these
pins. A node's own `ssh.hostKey` takes precedence. RKE2's cloud controller is
disabled on these clusters, so CAPM3 sets each Node's `providerID`. The
reader pod's image is pinned by its index digest; RKE2's own images are pulled
by tag through the Day-0 registry, which mirrors them with their index
digests.

`kiti cluster build`:

1. starts a local management cluster (`<kit>-mgmt`, KIND); its kubeconfig
   stays under `.kiti/run/capi`;
2. starts Ironic on the provisioning network (see [os.md](os.md)) and serves
   the node image (converted to raw), the RKE2 tarball and `install.sh` over
   TLS;
3. installs cert-manager and the Cluster API providers without `clusterctl`:
   core, the RKE2 bootstrap and control-plane providers, Metal3, IPAM and the
   Bare Metal Operator. Every manifest is verified by a pinned sha256; every
   image is digest-pinned and mirrored into the Day-0 registry first;
4. creates a BareMetalHost per node (BMC credentials in a Secret, static
   network data) and the cluster objects. RKE2 installs air-gapped from the
   Ironic-served artifacts and pulls every image through the Day-0 registry;
   kube-vip holds the API VIP;
5. waits until every Machine is Running and Ready and every node is Ready,
   then writes the workload kubeconfig, pointing at the VIP.

A second build changes nothing (`Unchanged`). `kiti cluster join` adds hosts
and scales the control plane or workers. `kiti cluster remove --node NAME`
deprovisions one host; it refuses to remove the last control-plane node, to
break etcd quorum or to leave an even number of control-plane nodes.
Remove a node before deleting it from the kit: while the cluster has a host
the kit does not list, `build`, `join` and `remove --node` stop and name it
(`kiti::capi::unlisted_hosts`), because scaling down could deprovision another
host. Put its entry back, run `remove --node`, then delete the entry.
A node keeps the role it was installed with: to change it, remove the node, then
change its roles and build. `build` and `join` never lower the number of machines
of a role, and `remove --node` lowers it only by the machines it marks for
deletion; anything else is refused. An interrupted `remove --node` is finished by
running it again.
`kiti cluster remove` deletes the cluster, waits until every host is
deprovisioned, then stops Ironic and deletes the management cluster.

Pinned versions: cert-manager v1.22.0, Cluster API v1.14.5, RKE2 providers
v0.27.4, Metal3 v1.14.4, IPAM v1.14.4, Bare Metal Operator v0.14.4, kube-vip
v1.3.3. Disks are not wiped on deprovisioning (Ironic runs without automated
cleaning).

The management cluster must reach the provisioning network (Ironic and the
VIP). With the bare-metal lab (`cargo xtask bmc`, see [os.md](os.md)) the
KIND node container is attached to the lab network by hand:
`docker network connect <prefix>-net <kit>-mgmt-control-plane`.

### A machine that never gets a host

`remove --node` finds a node's Machine through its BareMetalHost. It cannot when
the host was never provisioned (wrong BMC address, too small a disk) or was
deleted by hand; `build` then waits or stops. Give up the Machine by hand, in the
management cluster: its kubeconfig is under `.kiti/run/capi` (or your own, see
below), the namespace is the kit's name.

1. Find the Machine: the one whose Metal3Machine is no host's consumer.

   ```sh
   kubectl -n <kit> get baremetalhosts,machines -o wide
   kubectl -n <kit> get metal3machines \
     -o custom-columns='NAME:.metadata.name,MACHINE:.metadata.ownerReferences[?(@.kind=="Machine")].name'
   ```

2. Mark it, so that Cluster API deletes this one and no other:
   `kubectl -n <kit> annotate machine <name> cluster.x-k8s.io/delete-machine=kiti`
3. Read the current replicas and lower them by one:
   `kubectl -n <kit> get machinedeployment <kit>-workers -o jsonpath='{.spec.replicas}'`,
   then `kubectl -n <kit> patch machinedeployment <kit>-workers --type merge -p '{"spec":{"replicas":<N-1>}}'`.
   For a control plane the object is `rke2controlplane <kit>`; their number must
   stay odd, so mark two Machines and lower it by two.
4. Wait until the Machine is gone: `kubectl -n <kit> get machines`.
5. If the BareMetalHost still exists, run `kiti cluster remove --node <node>` (two control planes in one command).
6. Delete the node's entry from the kit.

### Your own management cluster

```yaml
cluster:
  provider: capi
  management:
    kubeconfig: {file: /home/me/.kube/mgmt.yaml}   # read on every use; certificates embedded
    context: mgmt                                   # optional
```

With `management`, kiti starts no local KIND cluster: it installs its pinned
providers into that cluster and applies the hosts and cluster objects there.
`kiti cluster remove` deletes the workload cluster's objects (and so
deprovisions the hosts) but never the management cluster or its providers. These
objects live in a namespace named like the kit. When one of that name was there
already, kiti uses it, says so, and does not delete it; the label
`kiti.dev/inventory: capi-<kit>` marks the one that goes with the cluster. kiti
0.1.0 also put that label on a namespace it only found: to keep such a one,
remove the label before `cluster remove`. The cluster must reach the Day-0 host
(Ironic on its API and HTTP ports, 6385 and 6180 by default); its own nodes pull
images from wherever they are configured to. Use a cluster with no other Cluster API providers installed.

## Existing clusters (`provider: existing`)

Deploys services on a cluster kiti did not build:

```yaml
cluster:
  provider: existing
  kubeconfig: {file: /home/me/.kube/edge.yaml}   # or {env: EDGE_KUBECONFIG}
  context: edge-admin        # optional; default: current-context
  version: v1.34.1           # optional; `cluster build` fails on another version
```

The kubeconfig is read on every use and never copied into the workspace.
Certificates in it must be embedded (`*-data`) or referenced by absolute
path. `kiti cluster build` checks that the cluster answers and records it in
`.kiti/run/existing-cluster.json` (server, context, version; no credentials).
`kiti service *` and `kiti status` work only once it is recorded.

`kiti cluster remove` only forgets the cluster: it is never changed or
deleted, and `join`/`remove --node` are refused. kiti does not configure its
nodes: `kiti service build` mirrors images into the Day-0 registry, but the
cluster pulls from wherever its container runtime is configured to. Point it
at the Day-0 registry yourself for offline operation. There is deliberately no
global `--kubeconfig` flag: the provider is the one way to name a foreign
cluster.

## Cluster plugins (`provider: plugin`)

```yaml
cluster:
  provider: plugin
  path: plugins/acme-cluster      # relative to the kit file
  sha256: 3f5c…                   # sha256sum FILE; checked before every start
  namespace: acme                 # provides acme.build and acme.remove
  version: v1.35.1                # optional, passed on in the kit
  config: {region: edge-1, token: {env: ACME_TOKEN}}
```

`kiti cluster build` and `join` call `<namespace>.build`; `remove` calls
`<namespace>.remove`, over the protocol in [plugins.md](plugins.md). Both get
`{"config": …, "nodes": [names]}` (no names means the whole cluster) and the
kit in `context.kit`, with secrets as references. `build` answers
`{"kubeconfig": "<YAML>", "version"?: "…", "outcome"?: "created|changed|unchanged"}`;
kiti stores the kubeconfig (0600) like every provider, so `cluster kubeconfig`,
`status` and `service *` work as usual. `remove` answers `{"removed"?: bool}`;
after removing the whole cluster kiti deletes the stored kubeconfig.
`--download-only` is not supported.

## Nodes kiti does not install (e.g. armv7)

```sh
kiti cluster join-command -k kit.yaml --node arm-1 > join.sh   # kubeadm or rke2 clusters
kiti -o json cluster join-command -k kit.yaml                   # files and commands as JSON
```

For a worker kiti cannot install itself (another architecture, a board
prepared by hand), kiti prints a `sh` script to run as root on it. For kubeadm
it holds a fresh bootstrap token (valid `--ttl-hours`, default 24), the CA pin
(`--discovery-token-ca-cert-hash`), containerd's configuration with the Day-0
registry mirrors, CA and login, the kernel modules and sysctls, and
`kubeadm join`. For RKE2 it holds `/etc/rancher/rke2/config.yaml` (first
server on port 9345, the join token), `registries.yaml` and the registry CA,
then starts `rke2-agent`.

`--control-plane` joins the node as a control plane (etcd member). For kubeadm,
kiti connects over SSH to a control plane it installed (`--accept-new-host-keys`
as for `cluster build`) and runs `kubeadm init phase upload-certs` there with a
fresh certificate key, which the script passes to
`kubeadm join --control-plane --certificate-key`. The uploaded certificates
expire after two hours, and so does the script (`--ttl-hours` is capped at 2);
a `kiti cluster join` of a kubeadm control plane in that time uploads them
again, so print a new script then. For RKE2 the script writes a server
`config.yaml` (CNI, cluster and service CIDRs, `spec.cluster.config`) and starts
`rke2-server`. When the join would leave an even number of control planes, kiti
warns (`cluster.quorum`), in the script and on stderr. The kit's
`ignorePreflightErrors` (kubeadm) and `spec.cluster.config` (RKE2, also for
agents) apply to these nodes as to kiti's own.

The node must already run containerd plus this release's kubeadm and kubelet
(or this RKE2 release). The script holds secrets: it goes to stdout only and is
never logged; keep it private and delete it after use. Upstream Kubernetes
publishes no 32-bit ARM (`linux/arm`) binaries for the releases kiti pins, and
RKE2 has no armv7 build either: an armv7 board needs a kubelet and containerd
built for it at the cluster's version, and can join only a kubeadm cluster.

## End to end

```sh
kiti init -k kit.yaml
kiti workflow run data/workflows/kind.yaml -k kit.yaml
```

runs `day0.init`, `service.build`, `cluster.build` and `service.deploy` in this
order. Images are mirrored before the cluster is built, so its nodes know from
the start every registry they pull through the Day-0 registry; keep
`cluster.build` after `service.build` in your own workflows too. The `kubeadm`,
`rke2` and `pxe` workflows use the same order. A service's executor `build` spec
can run on nodes, before Kubernetes is installed there, so `kubeadm` and `rke2`
pass `accept_new_host_keys` to both steps. `pxe` does not: `service.build` runs
while the nodes may still answer with their old system, so a spec on nodes fails
until they are installed; run the workflow again. `metal3` runs the two in
parallel: the machines do not exist before `cluster.build`, so a `build` spec
cannot run on them then.
