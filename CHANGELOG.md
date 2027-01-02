# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow
[SemVer](https://semver.org/).

## [Unreleased]

### Added
- `kiti artifact push FILE NAME[:TAG]` and `kiti artifact pull NAME[:TAG|@DIGEST] [--to PATH]`
  keep any file (firmware, models, disk images, configuration bundles) in the Day-0 registry
  as an OCI artifact under `files/`; executor command `pushFile`.
- `kiti service deploy --dry-run` names the objects a deploy would create, change and delete,
  also for services and extension sets it would remove, and what would stay (`-o json`:
  `changes`, `removals`, `notes`).
- `kiti cluster snapshot [--to PATH]` (kubeadm, RKE2): a verified, private copy of the cluster's
  etcd on the Day-0 host, taken on a healthy control plane.
- `kiti cluster restore FILE --force` (kubeadm with one control plane) takes the cluster back to a
  snapshot, also when its etcd no longer runs. The snapshot must be from the same cluster, and the
  etcd data from before stays on the node. The kubelet of every node is restarted afterwards.

- Two commands that change the same workspace no longer run at the same time: the second one
  fails with `kiti::core::workspace_busy`. Commands that only read are not affected.
- `kiti doctor` warns when Podman would not start the registry again after a reboot, and names
  the commands that change it.

### Security
- Files written as root, on the Day-0 host and over SSH, are completed in a private directory.
  The owner of the destination's directory could swap in a symlink and have the mode of another
  file changed.
- A chart that nests templates, blocks or values without end, or prints a value that contains
  itself, is an error. It used to end kiti with a stack overflow, as did a values file with
  deeply nested YAML aliases.
- A registry's login is only sent to that registry's own scheme, host and port: not to another
  host an upload or a redirect continues on, nor to a token server such a host names. An upload
  moved from HTTPS to plain HTTP, by its location or by a redirect, is refused.
- Files copied by the executor's `fetch` are private to the user running kiti (mode 0600, was
  0644).
- The kubeadm bootstrap token and certificate key, and a login of the user's container auth
  file once it is used, are masked in logs and error messages.
- Files written as root on the Day-0 host go through an unpredictable temporary name, removed
  when a step fails. A directory found at the destination is an error, there and over SSH.

### Changed
- What a chart has in `crds/` stays in the cluster when its service is removed or the chart no
  longer has it, as with Helm; removing it also destroyed every custom resource made from it.
  Services deployed by an earlier kiti need one `service deploy` before this protects them.
- Up to four images are mirrored at once into the Day-0 registry.

### Fixed
- `.Release.Revision` grows with every deploy that changes a service. It was always 1, so a chart
  that names a Job after it could not be upgraded.
- The Day-0 registry starts on rootless Podman and rootless Docker. It could not read its own
  configuration there, and `kiti init` failed.
- An interrupted `exec run` could fail to delete its temporary files while an archive was still
  being unpacked.
- A `null` in service `values` or `valuesFiles` now removes the chart's default for that key,
  as in Helm.
- `kiti service build` renders charts for the cluster's Kubernetes version instead of
  Helm's default.
- `kiti kit validate` reports a `spec.cluster.version` kiti has no pinned release for
  (`cluster.version-unsupported`); before, only `cluster build` did.
- Pod and service networks that share addresses get a warning (`cidr.overlap`); before, only
  equal ones were noticed. Equal ones are still refused.
- A CRD that is a chart hook is never deleted by a hook delete policy: its custom resources
  used to be lost on every deploy.
- `spec.host.ntp` entries that are neither an IP address nor a host name are refused by
  validation (`host.ntp.server`) instead of ending up in the nodes' time configuration.
  0.1.0 let options through, such as `ntp.example.com prefer`: remove them. On a Cluster API
  cluster that changes the machines' configuration, which can replace the machines.
- An object whose status a controller updated while kiti applied it is reported as unchanged,
  not as configured.
- A token server stating a huge, negative or malformed token lifetime no longer stops kiti.
- `packageMirror`: a proxy's login page or a badly signed `InRelease` is no longer kept and
  reused by every later build.
- `env` together with `sudo: true` reaches commands on the Day-0 host, as it does over SSH
  (sudo dropped the variables). Variable names are checked there as over SSH.
- kubeadm: `cluster remove --node` asks etcd for its members and their health before it
  removes a control plane, instead of counting the ones the kit lists: removing them one by
  one could delete the last member. The member is removed, and confirmed gone, before its
  data is wiped. kiti now needs `pgrep` (procps) on the node, to see that no
  `kubeadm` still runs there.
- Cluster API: a node deleted from the kit without `cluster remove --node`, or given another
  role, no longer scales the cluster down with machines picked by Cluster API. `build` and
  `join` never lower the number of machines, and `remove --node` only by those it marks.
- kubeadm: a node whose `kubeadm init` or `join` was interrupted is no longer taken for a
  finished one. kiti starts it again when it cannot be a member yet, and otherwise stops and
  says what to do; it never resets a node that has parts of a cluster it does not know.
  Nodes joined by hand and clusters built by 0.1.0 are kept as they are.
- RKE2, kubeadm: a restart that a changed file needs is no longer lost when `cluster build` is
  interrupted before it; the next build does it. RKE2: an interrupted installation is
  repeated, or removed completely by `cluster remove`, and one failing agent no longer stops
  the others.
- KIND: when `kind create cluster` is killed or times out, the next `cluster build` stops and
  asks for `cluster remove`, instead of reporting the incomplete cluster as unchanged or as
  somebody else's.
- Cluster API: an interrupted `cluster remove --node` can be run again and finishes. It used
  to stop at a host "not used by a Machine yet".
- Cluster API: the warning about registries first mirrored after the cluster was built no longer
  promises that `cluster build` brings them to running machines.
- `kiti cluster build` and `kiti service build` copy images already in the Day-0 registry
  without asking the upstream: with a digest never, with a tag only while the upstream cannot
  be reached (with a warning). Before, a build failed offline even after `--download-only`.
  An image with parts missing in the Day-0 registry is no longer taken as mirrored.
- `kiti workflow run` no longer reuses the results of `service.build` and `executor.run`, nor
  those of external plugins after the kit changed: a service added to the kit is mirrored and
  a changed executor spec runs.
- Objects annotated `helm.sh/resource-policy: keep` are no longer pruned, nor deleted with
  their service; the CRD or namespace that holds one stays too, and `kiti service remove` and
  `deploy` list what they left. Removing cert-manager thus leaves its CRDs, with the
  certificates and issuers outside its own namespace.
- A chart hook that is a Pod is awaited until it succeeded, not only until it is ready.
- The `hook-failed` delete policy is honoured: a failed hook Job no longer makes every later
  deploy fail until it is deleted by hand.
- A passing API error while a chart hook runs no longer fails the deploy; kiti polls the hook
  until its timeout.
- An image layer whose upload to the registry takes longer than a minute no longer fails with
  a timeout: an upload fails when the registry takes nothing more for a minute.
- A registry first mirrored by a `kiti service build` or `kiti image import` that then failed
  or was interrupted reaches the cluster's nodes on the next run; it was forgotten. For the
  same reason the `kind`, `kubeadm`, `rke2` and `pxe` workflows build the cluster after
  mirroring the images, no longer in parallel; `metal3` is unchanged.
- The `service.build` workflow plugin takes `acceptNewHostKeys`, like `cluster.build`: a
  service's executor `build` spec can be the first to connect to a node. The `kubeadm`
  and `rke2` workflows set it from `accept_new_host_keys`.
- A service's executor spec connects only to the nodes its steps select, so a `build` spec
  for the Day-0 host works before the cluster's nodes can be reached.
- Steps that mirror images at the same time no longer lose each other's entries in
  `.kiti/run/mirrored-registries.json`.
- A namespace whose deletion times out is reported with what Kubernetes says holds it back,
  not only as "terminating".
- RKE2: at most four agents are installed at once; each holds a copy of the tarball in
  memory.
- kubeadm: `cluster remove` reports `unchanged` when there was nothing to remove, instead of
  `removed` or `changed`.
- KIND: `cluster remove` uses the kit's proxy when it has to download `kind`.
- `kiti service deploy` warns about an installed service that no catalog of the kit names any
  more, with the command that removes it; before, it stayed without a word.
- A restart of the time service that was interrupted after `spec.host.ntp` changed its
  configuration is made up for by the next run.
- `kiti exec run` ended by Ctrl-C, SIGTERM or a closed terminal removes the image archives and
  files it had staged.
- `kiti status` no longer lists the Node Feature Discovery real-time kernel rule (`ext-nfd`) as
  deployed but no longer selected, and reports it when it is missing.
- `kiti status` no longer shows "ok" for a workflow with a step that failed on its condition or
  input, nor for a run that was cancelled or killed, which it now shows as unfinished.
- `kiti cluster kubeconfig --merge` and `--export` follow a symlinked file instead of
  replacing the link with a regular file.
- `kiti image import` accepts uncompressed tarballs larger than 16 GiB; for a compressed one
  over that limit it says to decompress it.
- `kiti pki rotate --ca` replaces a CA that expired or is damaged; it stopped at that very
  error. The old CA stays trusted when only its key is damaged; otherwise the command says
  who no longer trusts the workspace and what to run. Interrupted while it writes the new CA,
  it can be run again; before, the old key was lost and the pair did not match.
- `kiti init` (zot, Harbor) and Ironic: a restart that a new certificate or configuration needs
  is no longer lost when a run is interrupted before it; the next run does it, and
  `kiti pki rotate --finish` waits for it.
- `kiti deinit --purge` also refuses while an RKE2 or kubeadm cluster is half built: it deleted
  the join token its nodes already use. `kiti cluster remove` deletes a generated RKE2 token
  even when the kit now sets its own.
- `kiti image import` and `pushImage` refuse an image archive made to exhaust memory or to keep
  kiti busy for ever: too large or too many JSON files, or deeply nested indexes.
- A local command that times out, or whose workflow step does, is ended with the processes it
  started: SIGTERM first, which `sudo` passes on, then SIGKILL. Only the command itself was
  killed, so a script's commands, or with `sudo` everything, went on. What cannot be ended is
  named in the error.
- `kiti image import` ended by Ctrl-C, SIGTERM or a closed terminal deletes the unpacked archive
  in `.kiti/tmp`.
- Ctrl-C during `kiti workflow run` reaches external plugins as the documented `cancel`, with 5
  seconds to clean up; the terminal used to end them at once. A plugin kiti has to kill is
  ended together with the processes it started.
- Ironic is no longer restarted for a new certificate, login, ramdisk or version while it
  deploys, cleans, inspects or removes a node, or holds an installed one whose first SSH login
  timed out: it forgot them, and the next `os provision` wrote the disk again. The change is made
  once the nodes are finished; when Ironic cannot be asked, the command stops and names them.
- `kiti os deprovision` keeps Ironic running while another node is being installed.
- `kiti os provision` with nothing left to install restarts Ironic for a pending certificate,
  so `kiti pki rotate --finish` no longer needs `--force` on such a kit.
- What an interrupted first `kiti service deploy` created is no longer forgotten: `kiti service
  remove`, and deselecting the service, delete it. This also holds for extension sets and the
  objects of a Cluster API cluster.
- A first `kiti service deploy` that failed or was interrupted is repeated as an installation:
  `post-install` hooks used to be skipped for good, and so was the pass through the service's
  new admission webhooks. Until then `kiti service list` shows the service as `partly` installed.
- `kiti os provision`, run again while Ironic still installs a node, waits for it and repeats the
  power-on request for a node without a BMC. It timed out, or installed the finished node again.
- A node that fails in `kiti os provision` no longer stops the others halfway.
- A corrected `bmc` (password, address, protocol, CA) reaches a node Ironic already knows; the
  same `kiti::os::bmc` error came back for ever. `kiti os deprovision` also uses it, and repeats
  a teardown that failed.
- `kiti os provision` creates the network port of a node when an interrupted run did not.
- `kiti os provision` stops with `kiti::os::other_image` when Ironic installed another image than
  the kit's now, instead of recording the kit's.
- `cluster remove` with `cluster.management`, and `service remove`, no longer delete a
  namespace that was there before kiti, with everything in it: kiti uses it and says so.
  Namespaces 0.1.0 already took over keep its label; doc/services.md and doc/clusters.md say
  how to keep them.
- Harbor: an admin password such as `yes` or `1_000` reaches Harbor as written; it became
  `True` or `1000`. One that Harbor's setup cannot take (white space at an end, ` #`, `$`,
  a quote at the start) is refused before Harbor is set up (`kiti::registry::harbor_password`), where
  `kiti init` waited minutes and failed. `harbor.yml` changes with this, so the next
  `kiti init` recreates the containers of an existing Harbor once; its data stays. A Harbor that
  never came up because of its password needs `kiti deinit --purge` first.

## [0.1.0] - 2026-12-25

### Added
- `cluster.provider: existing`: services, status and the executor on a cluster kiti did not
  build (kubeconfig as a secret reference, read on use; `cluster remove` only forgets it).
- `kiti cluster kubeconfig --export PATH | --merge` (context `kiti-<kit>`, mode 0600).
- `kiti cluster build --download-only` (kind, rke2, kubeadm, capi) and `kiti image import` for
  `docker save` tarballs and OCI layouts, for installs with the Day-0 host offline.
- `spec.registry.upstream` logins, and static logins read from the user's container auth
  file when mirroring.
- `spec.host.proxy` is applied: every Day-0 download and image copy, KIND nodes, and
  systemd drop-ins on RKE2, kubeadm and Cluster API nodes; proxy logins are secret
  references.
- `spec.host.ntp` applied on RKE2, kubeadm and PXE nodes.
- Bring-your-own CA and registry certificate (`spec.host.pki`); `kiti pki list` and
  `kiti pki rotate [--ca | --finish]`, with a period during which both CAs are trusted.
- SSH jump hosts (`ssh.jump`): one hop, both host keys verified.
- Service TLS: a `kiti-ca` ClusterIssuer backed by an intermediate of the workspace CA, and
  per-service `tls:` certificates.
- Catalog: kube-prometheus-stack, local-path-provisioner (default StorageClass), Rook-Ceph,
  Portainer CE, KubeVirt, Akri. Catalog entries take `providerValues`, `providers`,
  `patches` and `executor: {build, deploy, remove}` specs.
- `valuesFiles` and `{kitiSecret: …}` placeholders in service values, resolved only at deploy.
- Helm `lookup` and live `.Capabilities` at deploy time; `kiti catalog pin` for charts from
  Helm repositories.
- ingress-nginx: TLS 1.3 only, default IngressClass, hostPorts per provider; KIND labels the
  first control plane `ingress-ready=true`; RKE2's own ingress is disabled automatically
  when the catalog's is selected.
- SR-IOV networks: `ipam` (host-local, whereabouts, raw), `vlan`, `vlanQos`, `spoofChk`,
  `trust`, `linkState`, `capabilities`.
- CPU manager: `kubeReserved`, `systemReserved`, `policyOptions`, `topologyManagerPolicy`;
  KIND `kubelet` settings.
- NFD labels real-time kernels `kiti.dev/rt-kernel=true`; Intel GPU labels and the
  `resourceManager` option.
- PXE: `bootMode`, `rootDevice`, `packages`, `kernelArgs`, `userData`.
- Cluster API nodes get the kit's node labels.
- BMC drivers `idrac-redfish`, `idrac-virtualmedia`, `ilo5-redfish`, `irmc`; `bmc.caFile`.
- kubeadm `disableSwap`.
- Executor: command `pushImage`; templates see `kit`, `host`, `registry` and `workspace`.
- Plugins `day0.deinit`, `cluster.join`, `cluster.remove`, `os.deprovision`,
  `service.remove`, `service.list`; workflows `rke2`, `kubeadm`, `pxe`.
- Doctor checks `host.cpu`, `host.ports`, `node.jump`, `node.swap`, `node.prereq`.
- `--log-file` / `KITI_LOG_FILE`.
- `kit validate` checks service selections against the catalogs (unknown service, version,
  provider, dependency, cycle).
- Release workflow: binaries for x86-64 and arm64, SHA256SUMS, SBOM and provenance
  attestations. CI validates every shipped kit strictly and runs an end-to-end test on KIND.
- `spec.host.pki.issuer`: your own intermediate for the `kiti-ca` ClusterIssuer (needed when
  the CA has path length 0), checked by `kiti kit validate` (`pki.issuer`).
- `kiti doctor` check `pki.ca`: path length and expiry of the workspace CA and the cluster
  issuer.
- `kiti pki list` shows both generations during a rotation, the CA that signed each
  certificate, and CA path lengths.
- `ceph-csi-drivers` service (Ceph CSI drivers 1.1.1), which `rook-ceph-cluster` depends on;
  without it `ceph-block` volumes were never provisioned. `examples/services/rook-ceph-single-node.yaml`
  holds single-node values; Rook-Ceph is tested end to end on one RKE2 node.
- Documentation: requirements, glossary, troubleshooting, error codes (generated by
  `cargo xtask codes`), security operations.
- Bare-metal lab: `cargo xtask bmc up` gains `--disk2`/`--disk2-bus` (a second disk, virtio
  or NVMe), `--tls` (HTTPS Redfish with a test CA) and Redfish virtual media. PXE
  provisioning is tested on it in legacy and UEFI mode with `rootDevice`, `kernelArgs`,
  `packages`, `userData` and NTP, and with the `redfish` (HTTPS + `caFile`),
  `redfish-virtualmedia`, `idrac-redfish` and `ilo5-redfish` protocols.
- External plugins: executables declared in a workflow's `spec.plugins` with a pinned
  SHA-256 (verified before every start), speaking JSON-RPC 2.0 over stdio (protocol v1:
  `describe`, `validate`, `run`, `log`/`progress`, `cancel`); cleared environment, private
  working directory, reserved built-in namespaces, inputs checked against the declared
  schema. `kiti plugin list|show -w` shows their source.
- `kiti-plugin-sdk` for Rust plugins; examples in `examples/` (Rust and Python).
- `kiti doctor [-k]`: read-only readiness checks of the Day-0 host, the kit, its nodes,
  BMCs and provisioning network, with stable ids and hints. `kiti status [-k]`: Day-0,
  OS, cluster, Cluster API hosts and machines, services and workflow runs.
- Documentation site (mdBook), published to GitHub Pages.
- Cluster API provider (`cluster.provider: capi`): a local KIND management cluster, Cluster
  API core, the RKE2 bootstrap/control-plane providers, Metal3, IPAM and the Bare Metal
  Operator installed natively from sha256-pinned manifests (no `clusterctl`), every image
  digest-pinned and mirrored; BareMetalHosts from the kit's nodes, air-gapped RKE2 with
  kube-vip on the API VIP, readiness of every Machine and Node; `join` / `remove [--node]`.
- OS provisioning (`os.provider: pxe`, `kiti os provision|deprovision`, plugin
  `os.provision`): Ironic on the Day-0 host (TLS API with basic auth, dnsmasq limited to the
  kit's MACs, pinned agent ramdisk) writes the verified image with a config drive; the node's
  SSH host key is generated by kiti and pinned.
- Extensions: SR-IOV (SR-IOV Network Operator, Multus, policies and networks), Intel GPU
  (device plugins operator, `GpuDevicePlugin`), Node Feature Discovery, and the CPU manager
  on every kubelet. Catalog: node-feature-discovery, sriov-network-operator, multus,
  intel-device-plugins-operator.
- `cargo xtask bmc up|down`: QEMU/KVM VMs behind a Redfish emulator for bare-metal tests.
- RKE2 and kubeadm cluster providers, installed over SSH and offline: pinned, digest-verified
  artifacts pushed from the Day-0 host, images mirrored into the Day-0 registry and pulled
  through it. `kiti cluster join --node` and `kiti cluster remove [--node]`; secrets (join
  tokens, certificate keys) stay in 0600 files and out of command lines.
- `kiti-nodes` (SSH-connected kit nodes, idempotent remote operations) and `kiti-cluster`
  (provider dispatch).
- `kiti cluster build|remove|kubeconfig` with the KIND provider: pinned, digest-verified
  `kind` and node images; every node's containerd trusts the Day-0 registry and mirrors
  `docker.io`, `registry.k8s.io`, `quay.io`, `ghcr.io`, `gcr.io` through it.
- `kiti service list|build|deploy|remove`: service catalogs (`kind: ServiceCatalog`, every
  source pinned by digest) with a built-in catalog (cert-manager, ingress-nginx,
  metrics-server); `build` renders services and mirrors every image they run (all
  platforms, digests preserved, incremental); `deploy` runs Helm hooks, applies each service
  as a server-side apply set with pruning, waits for readiness and uninstalls deselected
  services.
- `kiti-gotmpl` (Go text/template + sprig) and `kiti-helm`: charts load and render natively,
  byte-identical to `helm template` for the reference charts.
- `kiti-oci` (registry client: token auth, retries, streaming verified copy, cross-repo
  mount, chart pull), `kiti-kube` (server-side apply, apply sets, readiness waits),
  `kiti-kind`, `kiti-service`.
- Plugins `cluster.build`, `service.build`, `service.deploy`; workflow `data/workflows/kind.yaml`.
- `cargo xtask nodes up|down`: systemd containers reachable over SSH for multi-node tests.
- Secrets are redacted from command output, error messages, logs, reports and `-o json`:
  every secret resolved during the run, plus private keys, `password=`/`token:`-style pairs,
  `client-key-data`, bearer credentials and passwords in URLs.
- The log is written to `.kiti/logs/kiti.log` by default once the workspace exists (0600, at
  least info, rotated at 10 MiB); `--no-log-file` or `KITI_LOG_FILE=off` disables it.
- `spec.nodeDefaults.ssh`: SSH settings nodes inherit; a node's own values win.
- Executor: `when` on single commands; `pushImage` with `localImage` pushes an image from the
  Day-0 host's Docker/Podman (Day-0 steps). `kiti image import --local IMAGE`.
- Workflow plugins `cluster.kubeconfig`, `image.import`, `pki.list`, `pki.rotate`,
  `catalog.pin`; `cluster.build` takes `downloadOnly`.
- Release archives include a pinned, digest-verified `kubectl`.
- KIND clusters with several control-plane nodes build offline: the load balancer image
  (`envoyproxy/envoy:v1.36.2`, the one `kind` v0.33.0 uses) is pinned by digest, mirrored by
  `--download-only` and loaded from the Day-0 registry.
- Cluster API nodes get a login user: each node's `ssh.user` with the public half of
  `ssh.key` and passwordless sudo. New warning `capi.login`.
- `spec.cluster.management`: Cluster API can use your own long-lived management cluster
  instead of a local KIND cluster; `cluster remove` never deletes it.
- `kiti cluster join-command`: prints what a worker kiti does not install (another
  architecture, a hand-prepared board) needs to join a kubeadm cluster (fresh bootstrap token,
  CA pin) or an RKE2 cluster, with the Day-0 registry configuration.
- `provider: plugin`: an external plugin executable, pinned by SHA-256, can build and remove
  the cluster behind `kiti cluster build/join/remove`.
- Bare-metal nodes without a BMC: `kiti os provision`/`deprovision` drive them through Ironic
  `manual-management` and tell you when to power the machine on or off.
- `spec.os.nodeImages` for a per-node OS image.
- `spec.host.pki.algorithm`; new workspaces use ECDSA P-384 (existing workspaces keep their
  keys).
- `spec.registry.trivy`: Harbor with Trivy vulnerability scanning.
- kiti puts the provisioning address on the interface when it is missing, and removes it
  again; `ironicApiPort`/`ironicHttpPort` make the Ironic ports configurable.
- Nodes pull through the Day-0 registry from every registry kiti mirrored images from, not
  only the five built-in ones.
- `kiti doctor` checks `node.kvm` (KubeVirt) and `node.iommu` (SR-IOV `vfio-pci`).
- Values files and local manifests named `*.j2` are rendered with the kit's context (`kit`,
  `host`, `registry`, `service`, `namespace`; no secret values).
- The shipped kits serve Prometheus over HTTPS with a `kiti-ca` certificate; Grafana and the
  self-scrape verify it.
- Node Feature Discovery is in the shipped common layer; nodes are labelled
  `kiti.dev/rt-kernel=true` or `=false`.
- Akri: ONVIF and OPC UA discovery images pinned; new example
  `examples/services/akri-udev-video.yaml`.
- The Rook single-node example adds CephFS (`ceph-filesystem` StorageClass).
- Shipped kits: kind adds Portainer; capi-metal3 adds ingress-nginx and Portainer, with Rook,
  Akri and GPU ready to enable.
- Runnable sample app `examples/apps/` (custom catalog with a plain-manifest and a local-chart
  service) and a tutorial.
- Harbor's Trivy scans offline: `kiti init` mirrors the Trivy vulnerability and Java
  databases (pinned by digest) into the Day-0 registry and the scanner's cache;
  `spec.registry.trivyDb`/`trivyJavaDb` pin newer databases.
- Workflow plugins can send messages to the person running the workflow
  (`PluginContext::notify`); `os.provision`/`os.deprovision` use it to say when to power a
  machine without a BMC on or off.
- Cluster API nodes' SSH host keys are pinned: kiti reads each node's ed25519 host key over
  the workload cluster's API once it is Ready (a short-lived pod with a read-only mount of
  the public key) and stores it like the keys of the machines it installs, so SSH to these
  nodes no longer needs `known_hosts` or `--accept-new-host-keys`.
- `kiti cluster join-command --control-plane`: kubeadm gets a fresh certificate key, with the
  certificates uploaded again on a control plane over SSH; RKE2 gets a server
  configuration. An even control-plane count gives the `cluster.quorum` warning.
- `spec.os.packageMirror`: provisioned nodes install `spec.os.packages` and their dependency
  closure from the Day-0 host. It is a partial Ubuntu 24.04 archive from a pinned
  `snapshot.ubuntu.com` snapshot, with the distribution's signed `InRelease` unchanged, so
  apt on the nodes verifies signature and hashes itself; the nodes need no internet access.
- `kiti os provision --download-only`: caches OS images, the deploy ramdisk and the package
  mirror, and copies the Ironic and resolver images into the Day-0 registry, so a later
  provision works with the Day-0 host offline.
- `cargo xtask bmc up --isolated`: lab network without internet access (Docker `--internal`).
- KIND: `featureGates`, `runtimeConfig`, `nodeLabels`, `extraMounts`, `kubeadmConfigPatches`
  and `containerdConfigPatches` are passed on to `kind`, added after kiti's settings
  (findings `kind.label`, `kind.mount`, `kind.patch`); a mount that would expose the
  workspace state is refused (`kiti::kind::mount`).

### Changed
- Cluster API: the host-key reader pod's image (`rancher/hardened-kubernetes`) is pinned by
  its index digest for each RKE2 release and mirrored by digest.
- A registry first mirrored after `kiti cluster build` (`kiti service build`,
  `kiti image import`) is configured on KIND and kubeadm nodes immediately; RKE2 and Cluster
  API still ask for `kiti cluster build`.
- The `node.iommu` doctor hint tells firmware/virtual-IOMMU problems apart from a missing
  kernel argument.
- Webhook configurations are applied last and deleted first; those annotated for
  cert-manager's CA injection count as ready only once the CA is injected. Rook
  `CephFilesystem`s are waited for until `Ready`.
- `--log-file` writes at least `info` and redacts.
- The plugin namespaces `image`, `pki` and `catalog` are reserved.
- A missing provisioning address is now a doctor warning (kiti adds it).
- A `pxe` node without `bmc` is a warning (`os.bmc.manual`) instead of an error.
- kiti applies the objects it renders (extension objects, `kiti-ca`, service certificates)
  with strict field validation: unknown fields are refused, not dropped.
- The GPU NodeFeatureRule also covers processing-accelerator GPUs (`xe`) and labels each GPU
  model (`gpu.intel.com/device-id.<class>-<device>.present/count`).
- ingress-nginx restricts key exchange to X25519, P-256 and P-384; SSL passthrough is
  documented as opt-in.
- cert-manager runs with `enableCertificateOwnerRef`: Secrets of `tls:` certificates are
  deleted with their Certificate.
- `service deploy` waits for Rook `CephCluster` and `CephBlockPool` objects to be `Ready`.
- `kiti pki rotate` no longer deletes certificates: the previous generation is kept under
  `.kiti/pki/previous/` and stays trusted, and each certificate is reissued in place when its
  consumer is redeployed. `--finish` refuses while certificates still need the previous CA
  (`--force` overrides), and a second rotation is refused until then. With `--ca` the
  registry waits for `kiti init` after `kiti cluster build`. After a rotation,
  `kiti service deploy` reissues the `kiti-ca` intermediate and has cert-manager reissue the
  certificates it signed.
- `bmc.protocol: irmc` is refused (`os.bmc.protocol`, `metal3.bmc.protocol`): the bundled
  Ironic has no iRMC driver; iRMC S5 and later speak Redfish.
- The KIND node image and the Ironic image are loaded from the Day-0 registry (digest
  verified) when the host's image store lacks them, so KIND and Cluster API builds work with
  the Day-0 host offline; `--download-only` for KIND no longer pulls into the host store.
- A login inside a proxy URL is rejected (`host.proxy.url`).
- Workspace CAs can sign one level of intermediates (pathLen 1); older CAs need
  `kiti pki rotate --ca` for service TLS.
- cert-manager and metrics-server images are pinned by digest.
- A step that times out or is cancelled tells its plugin to stop and waits up to 10 s
  for it.

### Removed
- `extensions.gpu.intel.resourceManager`: the Intel operator dropped its GPU resource
  manager, and the field was silently ignored.

### Fixed
- Cluster API: a second `cluster build` with nothing changed reports `Unchanged`: the
  BareMetalHost no longer sets `disableCertificateVerification: false`, which the operator
  drops on its own writes. Clusters built before report `Changed` once after upgrading.
- Cluster API: RKE2's cloud controller is disabled, so it can no longer set a Node's
  providerID before CAPM3 does, which made `cluster build` wait until it timed out.
- `join-command`: kubeadm joins honour `ignorePreflightErrors`; RKE2 agents get
  `spec.cluster.config`.
- A deploy with nothing to change reports every object unchanged: when a service's webhook
  configurations are new or changed, its objects are applied once more through them (so
  kube-prometheus-stack's PrometheusRules no longer change on the second deploy), and a
  rewrite of `managedFields` alone counts as unchanged (cert-manager's webhooks after CA
  injection).
- Chart objects of cluster-scoped kinds that set `metadata.namespace` are applied without
  it, as Helm does; this fixes deploying Akri.
- `kiti status` shows the version of the selected chart, not a subchart's.
- `-o json` of `exec run`, `workflow run`, `doctor` and `status` keeps each report's field
  order while redacting.
- The first `kiti init` of a new workspace writes `.kiti/logs/kiti.log` too, and the log is
  rotated at 10 MiB while kiti runs, not only at start.
- Redaction no longer masks `kubectl describe`'s `Secret:` names, flags such as
  `automountServiceAccountToken: false`, `<none>`, `${VAR}` placeholders or sizes.
- Services the kit no longer selects are removed dependents first, so operators outlive
  their custom resources.
- A namespace shared by several services is kept when a service that depends on another is
  removed (removing `rook-ceph-cluster` deleted the operator's namespace).
- Custom resources are deleted in the background so operators can run their finalizers (a
  `CephCluster` no longer deadlocks with its pools), and custom resources made at run time
  for CRDs being removed are deleted while their operators still run.
- Rendered chart manifests end with a newline as with Helm, so a final block scalar keeps it.
- The `kiti-ca` issuer Secret's `ca.crt` is the chain's root only (cert-manager rejected
  issuers whose CA file carried more).
- `kiti os provision` no longer loops when Ironic cannot verify a BMC (bad address,
  credentials or certificate): it stops with `kiti::os::bmc` and Ironic's reason.
- A failed deploy is reported at once instead of after the 40-minute deploy timeout, and
  deprovisioning such a node no longer waits 15 minutes.
- `kiti os deprovision` no longer enrolls nodes Ironic does not know just to delete them, and
  still removes a node whose BMC is unusable.
- Docker daemons older than the client's API version are reached: the version is negotiated
  without an API prefix.
- `kiti status` counts the `kiti-ca` issuer as expected when cert-manager is selected.
- The example kits rke2, kubeadm, pxe and capi-metal3 selected a service missing from the
  catalog.
- Harbor projects are created before images are mirrored into Harbor.
- `kiti deinit --purge` refuses while clusters or provisioned nodes are recorded (`--force`
  overrides).
- YAML 1.1 octal file modes in rendered charts (`defaultMode: 0555`) are applied as numbers.
- Custom resources are deleted before their operators, so pruning does not wait on
  finalizers.
- Helm values files with long comment runs parse again.
- The local zot registry accepts Docker schema 2 manifests (`compat: docker2s2`) and is
  restarted when its configuration or htpasswd changes.
- Workflows (`kind: Workflow`): `kiti workflow run|validate`, `kiti plugin list|show`.
  Steps depend on what they `need` and on the outputs they reference; independent steps
  run concurrently; typed templating of inputs; `if` conditions; retries with backoff for
  retryable errors; timeouts; fail-fast; Ctrl-C cancellation; `--dry-run` plan.
  Results are recorded per step (`.kiti/run/workflows/<name>.json`, 0600) and reused when
  plugin and rendered input are unchanged, so failed runs resume; `confidential` steps
  are never recorded. One run per workflow and workspace (file lock).
- `kiti-plugin`: typed plugin contract with JSON Schema inputs/outputs, registry, mock.
- `kiti-plugins`: `core.echo`, `core.assert`, `core.exec`, `core.download`,
  `core.extract`, `day0.init`, `executor.run`.
- Workflow JSON Schema; `day0` and `tool-install` workflows in `data/workflows`.
- `kiti init` / `kiti deinit [--purge]`: Day-0 host lifecycle. Creates the workspace state
  (`.kiti/`, mode 0700), a root CA and registry certificate, and runs a local zot registry
  (pinned by digest, read-only rootfs, no capabilities, TLS, htpasswd auth) verified end to end.
  Idempotent; restarts the registry when its certificate is reissued.
- `kiti exec run <spec> [--dry-run] [--var k=v] [--accept-new-host-keys]`: executor specs
  (`kind: Executor`) with role/name/Day-0 selectors, `when` expressions, typed commands
  (`run`, `script`, `put`, `fetch`), bounded concurrency and per-target reports.
- `kiti-exec`: `Transport` trait, local transport, POSIX argument quoting.
- `kiti-ssh`: SSH transport (russh) — pinned keys / strict known_hosts / opt-in accept-new,
  no legacy algorithms, SFTP with unpredictable temp files, sudo via fixed scripts.
- `kiti-pki`: CA and leaf issuance (ECDSA P-256/P-384, Ed25519), reuse/renewal rules,
  SPKI pins, rustls server/client configs (mTLS).
- `kiti-artifact`: digest-verified downloads with retries and redacted URLs,
  content-addressed cache, archive extraction hardened against traversal and bombs.
- `kiti-container`: Docker/Podman runtime with secure defaults, idempotent `ensure_running`.
- Registry `backend: harbor`: `kiti init` runs Harbor v2.16.0 as a Docker Compose project
  (images pinned by digest, only HTTPS published on the host address, kiti certificate and
  generated secrets), verified end to end and idempotent; `kiti deinit [--purge]` removes it,
  including files owned by Harbor's uids. New finding `registry.harbor-user`.
- `kiti-registry`, `kiti-day0`; `kiti-core::fs` (atomic writes with mode), `kiti-core::net`.
- Executor JSON Schema and the `node-time-sync` sample spec.

- Cargo workspace (slinit-style layout): `cmd/`, `pkg/`, `data/`, `doc/`, `tools/`.
- `kiti-core`: workspace paths; `SecretRef` (`env:`/`file:`/`value:`), redacted in
  `Debug`, `Display` and serialization.
- `kiti-api`: `kiti.dev/v1alpha1` `Kit` model — host, registry (zot/harbor/external),
  nodes (SSH, BMC), OS provisioning (PXE), clusters (kind, rke2, kubeadm, capi+metal3),
  services, typed extensions (CPU manager, SR-IOV); JSON Schema generation.
- `kiti-template`: strict minijinja engine (`env()`, `to_yaml`, `b64encode`,
  `b64decode`, `sha256`) with source-located errors.
- `kiti-config`: kit loader with `imports` layering, documented merge rules,
  cycle/depth detection, field-path schema errors and semantic validation.
- `kiti` CLI: `kit validate|render|schema`, `version`, `completion`; `-o json`.
- Sample kits in `data/kits/`; generated schema in `data/schemas/`.
- CI: fmt, clippy, tests (stable + MSRV), schema freshness, cargo-deny.

### Security
- Registered secrets are also recognised in their escaped form (quotes, backslashes,
  newlines as tracing and JSON write them).
- The reports of `status`, `cluster`, `service`, `os`, `init`, `deinit`, `image` and `pki`
  are redacted (text and `-o json`).

[Unreleased]: https://github.com/ionutnechita/kiti/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/ionutnechita/kiti/releases/tag/v0.1.0
