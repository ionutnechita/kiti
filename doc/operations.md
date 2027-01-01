# Operations

Both commands only read. They start, write, generate and trust nothing. An SSH
host key that is neither pinned (`ssh.hostKey`, or the key kiti generated when
it installed the node's OS) nor listed in `~/.ssh/known_hosts` is reported,
never recorded.

## `kiti doctor [-k KIT]`

Checks that the Day-0 host, and with `-k` the kit, is ready before anything
runs. Without `-k`, only the host is checked (disk space in the current
directory). Independent checks run concurrently, and each group has a 20 s
deadline, so an unreachable node or BMC cannot hang the run.

Exit code: `0` when no check failed (warnings are allowed), `1` when any check
failed.

| id | applies to | ok / warn / fail |
|---|---|---|
| `host.runtime` | always | Docker or Podman answers (kind, version, endpoint); fail if none; warn when Podman does not start containers again after a reboot (`podman-restart.service` not enabled, or a rootless user without lingering) |
| `host.disk` | always | free space in the workspace: fail < 5 GiB, warn < 20 GiB |
| `host.memory` | always | `MemAvailable`: fail < 1 GiB, warn < 2 GiB (< 4 GiB for `kind` and `capi`, which run a cluster on the Day-0 host) |
| `kit.load` | `-k` | the kit and its imports load; fail with the load error |
| `kit.valid` | `-k` | `kiti kit validate` findings: fail on errors, warn on warnings |
| `services.catalog` | `-k` | catalogs load, every chart/manifest is pinned by digest, the selection resolves |
| `workspace.init` | `-k` | whether `kiti init` ran (ok either way); warn if the workspace belongs to another kit; fail if its state is unreadable |
| `pki.ca` (target: `ca`, `cluster-issuer`) | initialized | path length and expiry of the workspace CA and the cluster issuer: warn for path length 0 when cert-manager is selected without `host.pki.issuer`, warn < 30 days, fail when expired |
| `pki.cert` (target: `ca`, `registry`, …) | initialized | fail when expired or not yet valid, warn < 30 days to expiry |
| `registry.port` | local registry | `spec.registry.port` on the host address is free, or held by this workspace's own registry; fail if another process holds it |
| `registry.reachable` | initialized | `/v2/` over TLS verified against the workspace CA, anonymous access refused, credentials accepted (external registries: not probed) |
| `provisioning.range` (target: interface) | `os: pxe`, `capi` | DHCP range ascending, inside the subnet, not covering the host's address; gateway inside the subnet |
| `provisioning.interface` (target: interface) | `os: pxe`, `capi` | the interface exists; warn when it lacks `address` (kiti adds it), on a prefix mismatch or a down link |
| `node.bmc` (target: node) | nodes with `bmc` on bare metal | the Redfish service root answers (TLS verified unless `bmc.insecure`) and the system resource accepts the credentials (reports the power state); IPMI is not probed |
| `node.tcp` (target: node) | nodes with `ssh`\* | the SSH port accepts connections |
| `node.ssh` (target: node) | nodes with `ssh`\* | login with the pinned or known host key; **unknown host key** and **host key mismatch** fail with a hint |
| `node.sudo` (target: node) | nodes with `ssh`\* | `sudo -n true` succeeds |
| `node.arch` (target: node) | nodes with `ssh`\* | `uname -m` is amd64 or arm64 |
| `host.cpu` | always | CPU count (warn below 2) and architecture (fail unless x86-64 or arm64) |
| `host.ports` | `os: pxe`, `capi`, `kind` | Ironic `ironicApiPort`/`ironicHttpPort` (6385/6180 by default, TCP), DHCP 67 and TFTP 69 (UDP), KIND `portMappings`: free, or held by kiti |
| `node.jump` (target: node) | nodes with `ssh.jump` | the jump host accepts TCP |
| `node.swap` (target: node) | rke2, kubeadm | swap active: warn (kubeadm passes with `disableSwap`, or `failSwapOn: false` plus the ignored `Swap` preflight check) |
| `node.prereq` (target: node) | rke2, kubeadm | commands and kernel modules the provider needs (iptables or nft, conntrack, socat, ip, mount; overlay, br_netfilter) |
| `node.time` (target: node) | nodes with `ssh`\* | clock skew against the Day-0 host: warn ≥ 3 s, fail ≥ 60 s |
| `node.kvm` (target: node) | `kubevirt` selected; nodes with `ssh`\*, or the host for KIND | `/dev/kvm` present; warn with a hint (load `kvm_intel`/`kvm_amd`, enable VT-x/AMD-V, or KubeVirt `useEmulation`) |
| `node.iommu` (target: node) | a `vfio-pci` SR-IOV policy | IOMMU groups exist; fail with a hint (`intel_iommu=on iommu=pt` or `amd_iommu=on`, through `spec.os.kernelArgs` for nodes kiti installs; when the kernel already asks for one: enable VT-d/AMD-Vi, or a virtual IOMMU for VM nodes) |

\* Not for `capi` nodes (empty machines), and for `os: pxe` kits only for
nodes that are already provisioned.

Text output has one line per check (`ok`, `warn` or `FAIL`, the id,
`[target]`, the detail), a `hint:` line under every warning and failure, then a
summary.

JSON (`-o json`):

```json
{
  "kit": "dev-kind",
  "checks": [
    {"id": "node.ssh", "target": "node-1", "status": "fail",
     "detail": "unknown host key SHA256:…",
     "hint": "verify the fingerprint out of band, then pin it as `ssh.hostKey` …"}
  ],
  "summary": {"ok": 12, "warn": 1, "fail": 1}
}
```

`kit` is `null` without `-k`; `target` and `hint` are omitted when empty. Ids
are stable: match on them, not on details.

## `kiti status [-k KIT]`

Shows what exists right now. It is fast and read-only: remote parts have short
deadlines, and a part that cannot be reached shows its error instead of
failing the command. Exit code `0`, unless the kit cannot be loaded (it need
not validate).

Sections:

- **day-0**: the workspace and whether `kiti init` ran; the registry (backend,
  address, container and its state, a TLS + credentials probe, bytes stored);
  every certificate of the workspace PKI with the days left.
- **os** (`os: pxe`): each node, provisioned or not (from
  `.kiti/os/<node>/provisioned.json`).
- **cluster**: provider, kubeconfig present, API reachable, server version,
  and every Node with Ready/NotReady (and why), roles and kubelet version.
- **capi** (`capi` kits): whether the management cluster exists; each
  `BareMetalHost` with its provisioning state, operational status, power, and
  error with the attempt count; each `Machine` with its phase, its Node and why
  it is not ready. This is the view for stuck bare-metal provisioning.
- **services** (cluster reachable): every deployed apply set
  (`svc-<service>`, `ext-<extension>`) with chart version, object count and
  readiness (Deployments, StatefulSets, DaemonSets rolled out, otherwise what
  is pending; a service whose first deploy has not finished is not ready either);
  `missing` (selected but not deployed) and `extra` (deployed but
  no longer selected).
- **workflows**: each `.kiti/run/workflows/<name>.json`: ok, which steps
  failed, or `unfinished` when the last run was interrupted or is still
  running; the number of steps; when it last ran.

JSON (`-o json`) is the typed report:

```json
{
  "kit": "…",
  "day0": {"workspace": "…", "initialized": true,
           "registry": {"backend": "zot", "address": "10.0.0.1:9000", "container": "…",
                        "state": "running", "healthy": true, "storageBytes": 106954752},
           "certificates": [{"name": "ca", "notAfter": "2036-12-21T…Z", "daysLeft": 3649}]},
  "os": {"provider": "pxe", "nodes": [{"name": "bm-1", "provisioned": true, "image": "…"}]},
  "cluster": {"provider": "kind", "kubeconfig": "…/.kiti/run/kubeconfig", "reachable": true,
              "version": "v1.34.11",
              "nodes": [{"name": "…", "ready": true, "roles": ["control-plane"], "version": "v1.34.11"}]},
  "capi": {"management": true,
           "hosts": [{"name": "bm-1", "state": "provisioning", "operationalStatus": "OK",
                      "poweredOn": true, "consumer": "…", "error": "…", "errorCount": 0}],
           "machines": [{"name": "…", "phase": "Provisioned", "node": "…", "ready": false,
                         "reason": "NotReady: …"}]},
  "services": {"sets": [{"name": "svc-metrics-server", "kind": "service", "version": "3.14.0",
                         "expectedVersion": "3.14.0", "objects": 9, "ready": true, "pending": []}],
               "missing": [], "extra": []},
  "workflows": [{"name": "kind", "finishedAt": 1766600000, "ok": true,
                 "steps": [{"name": "init", "plugin": "day0.init", "ok": true, "finishedAt": 1766600000}]}]
}
```

Fields that are not known are omitted. `os`, `capi` and `services` appear only
when they apply, and any part may carry an `error` string.

## Offline installs

- `kiti cluster build --download-only` caches the provider's artifacts and
  mirrors its images without touching any node, for every provider kiti
  builds (kind, rke2, kubeadm, capi); see [Clusters](clusters.md).
- `kiti image import FILE... [--name IMAGE]` loads `docker save` tarballs and
  OCI layouts (directories or tarballs) into the Day-0 registry at
  `<registry>/<source-host>/<repository>`, where nodes pull them, and verifies
  every blob. Use `--name nginx:1.27` for an archive that only records a tag.
  A tarball is unpacked in the workspace first, so it needs that much free
  space. A compressed one may unpack to at most 16 GiB: `gunzip` a larger one.
  An archive holding one platform of a multi-platform image imports that
  platform, so its digest then differs from upstream. An archive is refused
  when one of its JSON files (index, manifest, config) is larger than 16 MiB,
  all of them together larger than 256 MiB, or its indexes are nested more
  than 8 deep.

## Files in the registry

The Day-0 registry also keeps files that are not images: firmware, models, VM
disk images, configuration bundles.

```sh
kiti artifact push bios.bin fw/bios:1.2 -k kit.yaml
# bios.bin -> 10.0.0.1:9000/files/fw/bios:1.2 (sha256:…)
kiti artifact pull fw/bios:1.2 -k kit.yaml              # ./bios.bin
kiti artifact pull fw/bios@sha256:… --to /srv/bios.bin -k kit.yaml
```

- Every file lands under `files/`, so it cannot replace a mirrored image (those
  are at `<registry>/<source-host>/…`). Nothing reserves the prefix, though:
  the executor's `pushImage` can write there (`image: files/x:1`). On Harbor, `files` is a private project,
  created on the first push.
- One artifact holds one file. For a directory, push a tar.
- Files are streamed, whatever their size. A file the registry already has is
  not sent again; pushing a changed file moves the tag, and the digest printed
  names exactly one content.
- `pull` checks size and digest before the file appears, with mode 0600. It
  replaces an existing file only with `--force`. Without `--to`, or when that is
  an existing directory, the file gets the name it was pushed with. A name that is
  a path, is hidden (starts with `.`) or holds control or invisible characters is
  neither recorded nor accepted: `push` warns, and `pull` needs `--to`.
- An interrupted `push` or `pull` leaves no temporary files; run it again, it
  starts from the beginning.
- The executor command `pushFile` pushes a file a step built or found on a node
  (see [Executor specs](executor.md)).

An artifact is an OCI 1.1 image manifest with `artifactType`
`application/vnd.kiti.file.v1`, the empty config and one
`application/octet-stream` layer, so other OCI clients can pull it with the
registry's CA and login, for example `oras pull --ca-file .kiti/pki/ca/ca.crt
10.0.0.1:9000/files/fw/bios:1.2`. The other way round, `kiti artifact pull`
takes any artifact under `files/` with exactly one layer of that media type,
such as one pushed with `oras push … bios.bin:application/octet-stream`; image
layers and other media types are refused.

## Certificates: `kiti pki`

- `kiti pki list` shows the CA and every certificate with its names, expiry,
  path length (CAs) and the CA that signed it. During a rotation it also shows
  the previous generation (`previous`).
- `kiti pki rotate` begins a rotation of every certificate under the same CA.
  Nothing is deleted: the current certificates are kept under
  `.kiti/pki/previous/`, and each one is reissued in place when what uses it is
  next deployed. The registry is restarted with its new certificate right away.
- `kiti pki rotate --ca` begins a rotation to a new CA: the kit's
  `host.pki.ca` if set, else a newly generated one. Running services keep their
  certificates, and the previous CA stays trusted. Then:
  1. `kiti cluster build`: nodes trust both CAs.
  2. `kiti init`: the registry gets a certificate from the new CA (a kit's own
     `host.pki.registry` must be replaced by one from the new CA first).
  3. `kiti service deploy`: cert-manager's `kiti-ca` intermediate is reissued
     (or, with `host.pki.issuer`, replaced by the kit's new one), and every
     service certificate it signed is reissued.
  4. On bare metal, `kiti os provision` / `kiti cluster build` restart Ironic
     with its new certificate, unless it still works on nodes: see
     [OS provisioning](os.md#restarting-ironic).

  An expired or damaged CA is replaced the same way, also during a rotation.
  When only its key is damaged or missing, its certificate stays trusted. When
  the certificate expired or is damaged it cannot be: nodes and clients that
  trust only that CA reject the new certificates. The command then says so, and
  the order changes: first `kiti init`, then `kiti cluster build`; give the new
  `.kiti/pki/ca/ca.crt` to nodes joined by hand and to other clients. A
  `--ca` that was interrupted is completed by running it again; the old key is
  replaced only once the new key and certificate are both on disk.
- `kiti pki rotate --finish` ends the rotation and stops trusting the previous
  CA. It is refused while a certificate is still signed by the previous CA, and
  names those certificates, or while the registry or Ironic did not restart
  with its new one yet; `--force` finishes anyway. Run `kiti cluster build`
  once more. A second `rotate` is refused until the first is finished.

## One command at a time

Commands that change a workspace, or the hosts and cluster it describes, lock
its directory (the kit's): `init`, `deinit`, `os …`, `cluster build`, `join`,
`remove` and `restore`, `service build`, `deploy` and `remove`, `pki rotate`
and `workflow run`. A second one fails at once with
`kiti::core::workspace_busy`. The lock ends with the command, however it ends;
there is no file to clean up. Commands that only read, dry runs, `cluster
snapshot`, `image import`, `artifact …` and `exec run` never wait for it. A
workflow step or plugin cannot run one of the locked commands in the
workspace of its own workflow: use the matching workflow plugin instead.
File systems without locks (some NFS mounts) are not protected.

## Deinit

`kiti deinit --purge` refuses while the workspace still records a cluster (also one
whose build did not finish), a Cluster API management cluster or provisioned
nodes, and names the command that removes each. `--force` purges anyway: their
kubeconfigs, tokens and keys are then lost. After `spec.cluster.provider` was
changed on a half-built cluster, `cluster remove` leaves the old provider's
join token: go back to that provider to remove the cluster, or use `--force`.
A purge also deletes the etcd snapshots in `.kiti/snapshots` (see
[Clusters](clusters.md#snapshots-of-the-cluster-state-kubeadm-rke2)): copy them
elsewhere first.

## Log file

Commands that act on a workspace (`init`, `cluster …`, `service …`, `exec run`,
`workflow run`, `status`, `pki …`, …) append their log to `.kiti/logs/kiti.log`:
mode 0600, timestamps, no colours, at the stderr level but at least `info`. The
first `kiti init` of a new workspace logs too: lines from before the workspace
exists are written once `init` has created it. When the file grows past 10 MiB
(at start or during a long run) it is moved to `kiti.log.1`, between two
lines. `--log-file PATH` (or `KITI_LOG_FILE`) writes elsewhere;
`--no-log-file`, `--log-file off` or `KITI_LOG_FILE=off` writes none. A failed
command's error is recorded there as well.

### Redaction

Secrets are typed references resolved at use time and are never logged. Text
kiti did not write itself (command output, stderr tails, `core.exec` output,
other programs' errors) is redacted before it reaches the terminal, the log
file, reports or `-o json`: every secret resolved during the run (and the
registry password, registry tokens) is replaced by `***`, and so are private
key blocks, `password=` / `token:` / `client-key-data:`-style pairs,
`Bearer`/`Basic` credentials and passwords in URLs. This is defence in depth: a
secret kiti never saw and that has no recognisable shape cannot be recognised.

The reports of `status`, `cluster`, `service`, `os`, `init`, `deinit`, `image`
and `pki` are redacted as well (text and `-o json`, which keeps each report's
field order); only `kiti cluster join-command` prints its join token, because
that is its purpose. Values that plainly are not secrets stay readable next to words
like `token` or `secret`: `true`/`false`/`null`, `<none>`, `${VAR}`
placeholders, sizes (`password:  16 bytes`) and the `Secret:` column of
`kubectl describe`.
