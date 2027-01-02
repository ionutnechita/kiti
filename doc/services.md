# Services

Services are what kiti installs on a cluster once it is up: Helm charts or
plain manifests, listed in **service catalogs** and selected by the kit.

```sh
kiti service list   -k kit.yaml   # catalog, selection, installed state
kiti service build  -k kit.yaml   # fetch charts, mirror every image into the Day-0 registry
kiti service deploy -k kit.yaml [--dry-run]
kiti service remove -k kit.yaml <name>
```

## Selecting services

```yaml
spec:
  services:
    catalogs: [catalog/extra.yaml]      # in addition to the built-in catalog
    selected:
      - name: ingress-nginx
      - name: metrics-server
        version: 3.14.0                 # pick a catalog version (default: the first listed)
        namespace: monitoring           # override the catalog namespace
        timeout: 10m                    # readiness timeout
        values:                         # merged over the catalog's values
          args: [--kubelet-insecure-tls]
      - name: cert-manager
        enabled: false                  # drop a service selected in an imported layer
```

Values merge like Helm's: maps merge deeply, everything else is replaced,
`null` removes a key, including a chart default. Removing a service from the selection uninstalls it on
the next `kiti service deploy`.

`valuesFiles: [file.yaml, …]` (relative to the kit) are merged in order, over
the catalog defaults and under `values`. Secrets go into values as
placeholders, for example
`adminPassword: {kitiSecret: {env: GRAFANA_PASSWORD}}` (or `file:`; `value:`
is flagged), and a placeholder must be the only key of its map. Placeholders
are resolved only by `kiti service deploy`. `service build` renders the string
`kiti-secret-placeholder` instead, so nothing it caches holds a secret.

A values file whose name ends in `.j2` (`ingress.yaml.j2`) is a kiti template,
rendered before it is merged. So is a catalog's local `manifests.path` ending
in `.j2`. The template sees:

- `kit`, the merged kit (secrets stay references: `{env: …}`);
- `host.address`;
- `registry.host`, `registry.port` and `registry.caFile`;
- `workspace`;
- `service` and `namespace`.

An unknown name is an error. Files without `.j2` are plain YAML, so Helm values
holding Go templates (`{{ $labels.instance }}`) stay as they are; inside a `.j2`
file, write such text as `{{ '{{' }} … }}`. Inline `values` cannot use this
context (the kit file is itself rendered when it is loaded): put such values in
a `.j2` file.

```yaml
# values.yaml.j2
controller:
  config:
    proxy-real-ip-cidr: "{{ host.address }}/32"
extraEnv:
  - {name: REGISTRY, value: "{{ registry.host }}:{{ registry.port }}"}
```

A selection can ask for certificates in its namespace (see
[Service certificates](#service-certificates)):

```yaml
    selected:
      - name: portainer
        tls:
          - secretName: portainer-tls
            dnsNames: [portainer.edge.example]
            ipAddresses: [10.0.0.10]
            duration: 90d          # default 90d, at least 1h
            # usages: [digital signature, server auth]   (default)
            # issuer: my-issuer    (ClusterIssuer; default kiti-ca)
```

`kiti kit validate` checks every selection against the catalogs: unknown
service or version, a service not offered on the cluster's provider, a
dependency cycle, `tls:` without cert-manager, or a disabled service an
extension needs.

## Built-in catalog

| Service | Version | Notes |
|---|---|---|
| cert-manager | v1.22.0 | certificates; kiti adds the `kiti-ca` ClusterIssuer |
| ingress-nginx | 4.15.1 | default IngressClass, TLS 1.3 only (see below) |
| metrics-server | 3.14.0 | resource metrics |
| local-path-provisioner | 0.0.39 | default StorageClass `local-path` (in the common layer; off on KIND, which has its own) |
| kube-prometheus-stack | 96.9.5 | Prometheus, Alertmanager, Grafana in `monitoring`; needs cert-manager |
| rook-ceph, ceph-csi-drivers, rook-ceph-cluster | 1.21.5, 1.1.1, 1.21.5 | Ceph storage (rke2, kubeadm, capi) |
| node-feature-discovery | 0.20.1 | node labels (extensions) |
| sriov-network-operator, multus | 1.7.0, 4.3.215 | SR-IOV (extensions) |
| intel-device-plugins-operator | 0.37.3 | Intel GPU (extensions) |
| portainer | 245.6.0 | Portainer CE, ClusterIP |
| kubevirt-operator, kubevirt | 1.10.0 | virtual machines |
| akri | 0.14.0 | leaf device discovery |

ingress-nginx is the default IngressClass and accepts only TLS 1.3, with key
exchange on X25519, P-256 and P-384 only (`ssl-ecdh-curve`). SSL passthrough
(TLS ended by the backend, Ingresses annotated
`nginx.ingress.kubernetes.io/ssl-passthrough: "true"`) is off; turn it on with
`values: {controller: {extraArgs: {enable-ssl-passthrough: ""}}}`. On KIND
it binds hostPorts on the node labelled `ingress-ready=true` (the first
control plane, which kiti labels); map ports with `spec.cluster.portMappings`.
On RKE2, kubeadm and Cluster API it runs as a DaemonSet with hostPorts 80/443,
and on RKE2 and Cluster API kiti disables RKE2's own `rke2-ingress-nginx`.

Rook-Ceph is three services:

- `rook-ceph`: the Rook and Ceph CSI operators;
- `ceph-csi-drivers`: the RBD and CephFS CSI drivers, which Rook 1.21 does not
  start itself;
- `rook-ceph-cluster`: the `CephCluster`, the pool `ceph-blockpool` and its
  StorageClass `ceph-block`. It needs the other two.

By default Rook uses every empty disk of every node and wants three nodes.
`service deploy` waits until the `CephCluster` and its pools are `Ready`. On
a single node, use
[`examples/services/rook-ceph-single-node.yaml`](https://github.com/ionutnechita/kiti/blob/main/examples/services/rook-ceph-single-node.yaml)
(one mon, one mgr, pools of size 1, no dashboard, small requests). It also
creates a CephFS filesystem (one MDS, no standby) with the StorageClass
`ceph-filesystem` (ReadWriteMany); `ceph-block` stays the default. The CSI
controllers run one replica each, so nothing else changes on one node. The
CephFS volumes need the `ceph` kernel module on the nodes, next to `rbd` for
the block volumes; `kiti service deploy` waits until the `CephFilesystem` is
`Ready` (MDS running):

```yaml
services:
  selected:
    - name: rook-ceph
    - name: ceph-csi-drivers
    - name: rook-ceph-cluster
      valuesFiles: [rook-ceph-single-node.yaml]
```

`cephBlockPools` replaces the chart's list as a whole, so the file repeats the
StorageClass parameters (CSI secrets) of the chart's pool. Such a cluster
reports `HEALTH_WARN`: there is no redundancy, and Ceph 20 also warns about
legacy cephx key types. `ceph-block` is the default StorageClass; with
`local-path-provisioner` also selected, set `storageClass.isDefault: false`
on one of them.

Removing the services deletes the cluster first, while the operators still run,
then the drivers, then the operator with its CRDs (those the chart does not
[ask to keep](#deploy)) and the namespace. Rook leaves its data on the hosts:
`dataDirHostPath` (`/var/lib/rook`) and the Ceph labels on the OSD disks.
Before building a new Ceph cluster on the same nodes, delete `/var/lib/rook`
and wipe those disks (for example `wipefs -a` and zeroing the first 100 MiB).
Rook's `cleanupPolicy` does not help: its cleanup Jobs start when the
`CephCluster` is deleted, and they need the cluster service's ServiceAccount,
which is removed with it.

### Prometheus over HTTPS

The shipped kits (`layers/common.yaml`) serve Prometheus over HTTPS. A
`kiti-ca` certificate `prometheus-tls` names
`kube-prometheus-stack-prometheus[.monitoring[.svc]]`. Prometheus' own scrape
and Grafana's datasource check it against the issuing CA (`ca.crt`; only the CA
is mounted into Grafana). A kit that selects `kube-prometheus-stack` itself gets
plain HTTP unless it copies the `tls:` and `values:` from that layer. To turn
HTTPS off in a kit based on the layer, set `tls: []` and remove the values.

### Akri

Akri discovers leaf devices (USB cameras, ONVIF cameras, OPC UA servers) and
offers each one as a cluster resource. As shipped, every discovery handler is
off. Turn one on with a Configuration, for example video devices through udev
with
[`examples/services/akri-udev-video.yaml`](https://github.com/ionutnechita/kiti/blob/main/examples/services/akri-udev-video.yaml):

```yaml
services:
  selected:
    - name: akri
      valuesFiles: [akri-udev-video.yaml]
```

Each match becomes an Akri `Instance` (`kubectl get akrii -n akri`) and a node
resource `akri.sh/akri-udev-video-<id>`. Add a broker image under
`udev.configuration.brokerPod.image` (repository plus
`tag: "<version>@sha256:…"`) for the controller to start a pod per device. The
ONVIF (`onvif.discovery`, `onvif.configuration`) and OPC UA handlers are pinned
too. Akri's own sample brokers stopped at 0.13.8 (udev) and 0.12.9 (ONVIF).

To try a Configuration on nodes without a camera, match a device every node
has, such as `/dev/null`:

```yaml
udev:
  discovery: {enabled: true}
  configuration:
    enabled: true
    name: akri-udev-null
    capacity: 2
    discoveryDetails:
      udevRules: ['KERNEL=="null"']
```

Within a minute, `kubectl get akrii -n akri` lists `akri-udev-null-<id>` with
`UDEV_DEVNODE: /dev/null`, and each node's allocatable resources show
`akri.sh/akri-udev-null-<id>: "2"`. `kiti service remove -k kit.yaml akri`
deletes the Configuration and its Instances, and the resource drops to 0.

### KubeVirt

KubeVirt runs VMs with hardware virtualization: Intel VT-x or AMD-V enabled in
the BIOS, with `/dev/kvm` present on every node that runs `virt-handler`
(`kvm_intel` or `kvm_amd` loaded). When the nodes are themselves VMs, turn on
nested virtualization on their hypervisor (`kvm_intel nested=1` or
`kvm_amd nested=1`, and the CPU passed through to the guest). Without
`/dev/kvm`, KubeVirt only runs with software emulation
(`spec.configuration.developerConfiguration.useEmulation: true` on the
`KubeVirt` resource), which is too slow for real use. `kiti doctor` checks for
`/dev/kvm` (`node.kvm`).

## Catalogs

Schema: [`data/schemas/catalog.v1alpha1.schema.json`](https://github.com/ionutnechita/kiti/blob/main/data/schemas/catalog.v1alpha1.schema.json).
Built-in catalog: [`data/catalog/services.yaml`](https://github.com/ionutnechita/kiti/blob/main/data/catalog/services.yaml).

```yaml
apiVersion: kiti.dev/v1alpha1
kind: ServiceCatalog
metadata: {name: extra}
spec:
  services:
    - name: podinfo
      version: 6.9.0
      namespace: podinfo
      chart:                               # or `manifests:` for plain YAML
        url: https://example.com/podinfo-6.9.0.tgz
        digest: sha256:…                   # required with `url`
        # oci: ghcr.io/org/charts/podinfo:6.9.0@sha256:…   (pinned by digest)
        # path: charts/podinfo             (relative to the catalog)
      values: {replicaCount: 2}
      images: [ghcr.io/org/sidecar:1.0]    # pulled at run time, not named in manifests
      dependsOn: [cert-manager]
      timeout: 5m
```

Every remote source is pinned by digest: a catalog either reproduces the
same bytes or fails.

Further entry fields:

- `providerValues`: a map from cluster provider (`kind`, `rke2`, `kubeadm`,
  `capi`) to values merged over `values` on that provider. The kit's values
  still win.
- `providers`: the providers the entry supports. Selecting it on another
  provider is a `service.provider` error. Empty means all.
- `patches`: changes to rendered objects, `{kind, name, namespace?, patch}`.
  Maps merge deeply, and lists of maps that all have `name` merge by name
  (containers, env). A patch that matches nothing is an error. It is used, for
  example, to pin images that an operator reads from its environment.
- `images`: images the service starts at run time that do not appear in the
  rendered objects (operator-managed pods). `service build` mirrors them too.

`kiti catalog pin REPO_URL CHART VERSION` downloads a chart from a classic
Helm repository, checks it against `index.yaml` and prints a catalog entry
with `url` and `digest`. Review the chart before you commit the pin.

`executor: {build, deploy, remove}` names [executor specs](executor.md)
(relative to the catalog) to run for a service:

- `build` runs before its images are mirrored. kiti connects only to the nodes
  its steps select, to none when all target `day0`; most shipped workflows run
  it before the cluster exists (see [clusters](clusters.md#end-to-end)). A node
  whose SSH host key is neither pinned nor known is rejected, except by the
  `service.build` workflow step with `acceptNewHostKeys: true`;
- `deploy` runs once its objects are ready;
- `remove` runs before its objects are deleted, also when the service is pruned.

An entry may have only `executor`. Templates see the kit context plus
`vars.service`, `vars.namespace`, `vars.version` and `vars.values`. Secrets in
`vars.values` are resolved at deploy: pass them through `env:`.

## Build: offline readiness

`kiti service build` renders each selected service (charts natively, see
below) and finds every container image in the result (containers, init and
ephemeral containers of any pod template, plus `images`). Charts render
for the cluster's Kubernetes version (`spec.cluster.version`, or the
provider's default release); for an `existing` or plugin cluster without
`version`, for Helm's default. The cluster's API versions are not known at
build time, so `.Capabilities.APIVersions` lists Helm's defaults only. Each image is
copied into the Day-0 registry at `<registry>/<source-host>/<repository>`
with all platforms, so digests and digest-pinned references stay valid.
Copies are incremental: an up-to-date image is only checked for completeness
in the Day-0 registry, and by tag upstream unless it is pinned by digest (see
[clusters](clusters.md) for what happens offline).

Cluster nodes are configured to pull those upstream registries through the
Day-0 registry (see [clusters](clusters.md)), so manifests are not rewritten.

## Deploy

For each service, dependencies first:

1. pre-install (or pre-upgrade) hooks, by weight; Jobs and Pods are awaited
   until they complete;
2. the service's objects, applied server-side as one **apply set**
   (field manager `kiti`, labels `app.kubernetes.io/managed-by: kiti`,
   `kiti.dev/inventory: svc-<name>`); objects of the previous version that
   are gone are pruned. Admission webhook configurations are applied last,
   because their backends are usually in the same set and not serving yet, and
   they are deleted first;
3. wait until every workload is ready (rollouts, Jobs, CRDs, cert-manager
   certificates and issuers, webhook configurations waiting for
   cert-manager's CA injection, Rook `CephCluster`s, pools and filesystems);
4. post-install (or post-upgrade) hooks;
5. when the set's webhook configurations were new or changed, its objects are
   applied once more, so they pass through those webhooks (on first install
   they went past them). kube-prometheus-stack's PrometheusRules, for example,
   get checked by the operator's webhook.

The apply set is recorded before its objects are applied, so what an
interrupted deploy created is found by the next one, by `kiti service remove`,
and when the service is deselected. Only objects that carry the set's label are
deleted, whatever the record says. Until a first deploy went through step 5, it
is not finished: the next one runs the install hooks (not the upgrade hooks) and
step 5 again, `kiti service list` shows the service as `partly` installed
(`-o json`: `incomplete`) and `kiti status` as not ready. A hook that has
succeeded runs again too, unless its delete policy leaves the completed Job in
place. A failed Job that its delete policy leaves in place fails the next deploy
too: delete it first. A chart that creates a random password in an install hook
gets a new one when a failed first install is repeated. An upgrade that fails is
repeated as an upgrade.

An object counts as `configured` only when its content changed. If only
`managedFields` were rewritten (another manager, such as cert-manager's CA
injector, applied after kiti), it counts as unchanged, so a deploy with nothing
to do reports every object unchanged. A chart object of a cluster-scoped kind
that sets `metadata.namespace` is applied without it, as Helm does (Akri's
chart does this); objects kiti renders itself are refused instead.

A service that no catalog of the kit names any more (its catalog was dropped
with it) is left installed, unlike a deselected one: `deploy` warns about it, and
`kiti service remove NAME` removes it (without its `remove` executor spec).

A namespace used by several services belongs to the first of them in deploy
order (usually the one the others depend on), so removing the others keeps
it. A namespace that was there before, created without kiti, belongs to none:
kiti uses it, says so, and never deletes it. kiti 0.1.0 took such a namespace
into the service's set; to keep it, remove its labels `kiti.dev/inventory` and
`app.kubernetes.io/managed-by` before the next `deploy` or `remove`. A chart that
contains the namespace itself does take it over.

Services the kit no longer selects are removed dependents first. Within a
set, custom resources are deleted before the operators that act on them. They
are deleted in the background, so their finalizers run while the workloads
they own still exist. Custom resources of the set's CRDs that kiti did not
create (made at run time by operators or users) are deleted right after,
unless they have an owner. Delete hooks are not run, so Akri's cleanup Job is
off.

Objects annotated `helm.sh/resource-policy: keep` in the cluster are neither
pruned nor removed, as with Helm. The CRD a kept object is an instance of, and
the namespace it is in, stay as well. A kept CRD keeps the custom resources
kiti did not create, except in a namespace that is removed; those of the
service itself go. cert-manager's CRDs are annotated, so removing cert-manager
leaves them, with the certificates and issuers outside its own namespace. Kept
objects belong to no service any more; a service that applies them again
adopts them. To delete one, use `kubectl delete`; for a CRD, that destroys all
its custom resources, in every namespace. Everything in a chart's `crds/` gets
the annotation from kiti, as Helm never deletes it either; unlike Helm, a deploy
does update it. A CRD among the chart's templates, or in plain manifests, goes
with its service unless it is annotated. `service
remove` and `service deploy` list what they left in the cluster.

Before it deletes a namespace or a CRD, kiti looks for objects to keep in it.
This needs permission to list every kind in the namespace, the custom
resources of the CRD in all namespaces, and CRDs. If something cannot be
listed (lists are read in pages, each within 10 seconds), kiti deletes nothing
and says what to repair (`kiti::kube::namespace_check`,
`kiti::kube::crd_instances`). Objects served by the set's own aggregated API
are not checked for `keep`.

At deploy time Helm's `lookup` reads the live cluster, and
`.Capabilities.APIVersions`/`KubeVersion` reflect it. At build time (offline)
`lookup` returns an empty map and the default API versions apply, as with
`helm template`, so charts should guard their lookups.

`.Release.Revision` is 1 for the installation and grows with every deploy that
changes the service: its version, chart, values, namespace or patches. Unlike with
Helm, repeating a deploy keeps the number, so it still changes nothing. A new
secret behind the same reference does not count as a change. The number is kept in
the service's apply-set record, with a salted hash of what it stands for.

Hook delete policies follow Helm (`before-hook-creation`, `hook-succeeded`,
`hook-failed`). When a hook fails or times out, `hook-failed` applies to it and
`hook-succeeded` to the hooks of the phase before it. A CRD that is a hook is
never deleted, whatever its policy.
System namespaces (`kube-system`, `default`, …) are never deleted.

### Dry run

`kiti service deploy --dry-run` shows what a deploy would do. It applies the
objects as a server-side dry run and deletes nothing: the cluster and its
apply-set records stay as they are, and no hook or executor spec runs (in the
workspace, only the download cache may be filled). For each service and
extension set it lists the objects that would be created, configured (changed)
and deleted (pruned), and counts the unchanged ones. For those the kit no
longer selects it lists what removing them would delete, including custom
resources made at run time that would go with their CRD, and what would stay
(`helm.sh/resource-policy: keep`, or taken over by another set) and why.
Names only are printed, never contents.

```text
web 0.1.0 (apps): validated; 1 created, 1 configured, 4 unchanged, 1 pruned
  create v1 ConfigMap apps/new
  configure apps/v1 Deployment apps/web
  delete v1 ConfigMap apps/old
app: would be removed (no longer selected); 1 deleted
  delete v1 ConfigMap apps/settings
app: would stay: v1 PersistentVolumeClaim apps/data (helm.sh/resource-policy: keep)
note: objects to delete are chosen from what the cluster holds now: …
```

With `-o json` each entry of `deployed` has `changes` (`create`, `configure`,
`prune`, and `unchecked` with a `reason`), `removals` lists the objects to
delete for each name in `removed`, `kept` what would stay, and `notes` what
only the real run does.

A dry run cannot tell everything:

- objects whose Namespace or CRD the deploy would create first are listed as
  `not checked`: the server cannot validate them yet. So are extension objects
  refused while the deploy would change their CRD or Namespace, and the
  existing objects of the `kiti-ca` issuer, whose content is not compared. Any
  other refusal fails the dry run, without the retries of a real run;
- what hooks and executor specs create or delete is not shown;
- what to keep is decided from what the cluster holds now, and the real run
  looks again just before deleting a CRD or a Namespace. A `keep` annotation
  that this very deploy would add is not seen; removing one in the same deploy
  can delete what the preview says would stay;
- deleting a Namespace or a CRD also takes along what is in it, such as objects
  that controllers own, which are not listed one by one.

## Service certificates

When cert-manager is deployed, `kiti service deploy` also installs a
`ClusterIssuer` named `kiti-ca`. It signs with an intermediate CA ("kiti
cluster issuer") that kiti issues from the workspace CA, so the root key never
leaves the Day-0 host. The intermediate is stored in
`.kiti/pki/cluster-issuer/`, is valid for two years, and is reissued by
`service deploy` during its last 30 days. Instead, the kit can bring its own
intermediate, `spec.host.pki.issuer`: you need one when the CA allows no
intermediates (path length 0). A CA created by an older kiti cannot sign
intermediates either (`kiti::pki::ca_path_len`): rotate it with
`kiti pki rotate --ca`.

The issuer Secret's `ca.crt`, and so each service Secret's `ca.crt`, is the
root of the intermediate's chain. After `kiti pki rotate`, the next
`kiti service deploy` installs the new intermediate. It then asks cert-manager
to reissue every `kiti-ca` certificate still signed by the old one, and waits
until they are reissued. `kiti doctor` (`pki.ca`) reports the path length and
expiry of the CA and of the intermediate.

Certificates requested with `tls:` are Ready before the service is applied, and
selecting `tls:` pulls in cert-manager. The Certificates belong to the
service's apply set and are pruned with it. cert-manager runs with
`enableCertificateOwnerRef`, so the Secret of a Certificate is deleted with
it; Secrets issued earlier get their owner reference when cert-manager next
reconciles them. The `kiti-ca` issuer's Secret is kiti's own, and stays while
cert-manager is deployed.

## Extensions

`spec.extensions` turns on node features. Extensions that need cluster
software bring their services with them. Those services are added to the
selection: a kit may still select them itself, e.g. to set values, but
disabling one that an extension needs is an error. They are built and
mirrored by `kiti service build` and deployed with the kit's services.

| Extension | Services | Objects (apply set) |
|---|---|---|
| `nodeFeatureDiscovery: {}` | `node-feature-discovery` | – |
| `sriov` | `node-feature-discovery`, `sriov-network-operator`, `multus` | `ext-sriov`: `SriovOperatorConfig`, a `SriovNetworkNodePolicy` per policy, a `SriovNetwork` per network |
| `gpu.intel` | `node-feature-discovery`, `cert-manager`, `intel-device-plugins-operator` | `ext-gpu`: `NodeFeatureRule`, `GpuDevicePlugin` |
| `cpuManager` | – | kubelet settings (below) |

```yaml
spec:
  extensions:
    cpuManager: {policy: static, reservedCpus: "0-1"}
    nodeFeatureDiscovery: {}
    gpu:
      intel: {sharedDevNum: 2, enableMonitoring: false}   # nodeSelector: default NFD's GPU label
    sriov:
      policies:
        - name: intel-e810
          resourceName: intel_e810          # advertised as openshift.io/intel_e810
          numVfs: 8
          nicSelector: {vendor: "8086", pfNames: [ens1f0]}
          deviceType: netdevice             # or vfio-pci
      networks:
        - {name: sriov-net, namespace: apps, resourceName: intel_e810}
```

An extension's objects are applied as the apply set `ext-<name>` right after
the services it needs are ready (retried for a few minutes while operator
webhooks start). When the extension is removed from the kit, its objects are
pruned before those services are uninstalled. `--dry-run` shows both (see
[Dry run](#dry-run)).
kiti applies the objects it renders (extension objects, `kiti-ca`,
certificates) with strict field validation: a field the operator's CRD does not
know is an error, never dropped silently.

**SR-IOV.** The SR-IOV Network Operator creates the VFs and runs the SR-IOV
device plugin and CNI; nothing is scripted on the nodes. Its config daemon
and the policies run on nodes that Node Feature Discovery labels
`feature.node.kubernetes.io/network-sriov.capable=true`. Pods attach VFs
through Multus (thick plugin), deployed the same way on every provider. The
networks' target namespaces must exist.

SR-IOV needs, on each node:

- SR-IOV and VT-d (Intel) or AMD-Vi/IOMMU enabled in the BIOS, and SR-IOV
  enabled on the NIC (firmware setting);
- the IOMMU on in the kernel: `intel_iommu=on iommu=pt` (or
  `amd_iommu=on iommu=pt`), set with `spec.os.kernelArgs` when kiti provisions
  the OS;
- for `deviceType: vfio-pci` (DPDK, VMs), the `vfio-pci` module loaded
  (`modprobe vfio-pci`, made persistent in `/etc/modules-load.d/`).

Check with `ls /sys/kernel/iommu_groups` (not empty) and
`cat /sys/class/net/<pf>/device/sriov_totalvfs` (> 0). `kiti doctor` checks the
IOMMU when a `vfio-pci` policy exists (`node.iommu`).

**Intel GPU.** The Intel device plugins operator (webhooks certified by
cert-manager) runs the GPU plugin on nodes that kiti's `NodeFeatureRule`
labels `intel.feature.node.kubernetes.io/gpu=true` (Intel display-class GPU
with `i915` or `xe`, display or processing-accelerator class), or on
`nodeSelector`. The same rule labels each GPU model, for example
`gpu.intel.com/device-id.0300-9a49.present=true` and `.count=1`, and NFD
accepts labels in `gpu.intel.com`: select a GPU model with a `nodeSelector` on
those labels. The operator dropped its GPU resource manager, so there is no
option for it.

**SR-IOV networks** also take `ipam`:

- `{type: host-local, subnet, rangeStart, rangeEnd, gateway, routes}`;
- `{type: whereabouts, range, exclude, gateway, routes}`;
- `{type: raw, config: {...}}`, the CNI ipam object, which must contain
  `type`.

They also take `vlan` (0–4094), `vlanQos` (0–7, needs `vlan`), `spoofChk`,
`trust`, `linkState` (`auto`, `enable`, `disable`) and `capabilities` (`mac`,
`ips`).

**Real-time kernels.** `nodeFeatureDiscovery.rtKernel` (default true) labels
nodes running a PREEMPT_RT kernel `kiti.dev/rt-kernel=true`, and all other
nodes `=false`, through a `NodeFeatureRule` applied after NFD. The shipped kits
select `node-feature-discovery` in `layers/common.yaml`, so every node is
labelled.

**CPU manager.** `cpuManager` reaches every kubelet:
`cpuManagerPolicy`/`reservedSystemCPUs` in the `KubeletConfiguration` on
kubeadm and KIND, and `kubelet-arg: [cpu-manager-policy=…, reserved-cpus=…]`
on RKE2 and Cluster API (after the kit's own). The `static` policy needs
`reservedCpus` or a `cpu` entry in `kubeReserved`/`systemReserved`.
`kubeReserved` and `systemReserved` map a resource to a quantity
(`cpu: 500m`, `memory: 1Gi`). `policyOptions` takes static-policy options with
the value `"true"` or `"false"` (e.g. `full-pcpus-only`), and
`topologyManagerPolicy` is one of `none`, `best-effort`, `restricted` or
`single-numa-node`. Changing the policy of an existing node requires removing
`/var/lib/kubelet/cpu_manager_state`. KIND also takes a `kubelet` map in
`spec.cluster` (`KubeletConfiguration` fields, e.g. `maxPods: 80`), merged
last.

## Helm charts without `helm`

Charts are loaded and rendered by kiti itself (`kiti-helm` on `kiti-gotmpl`,
a Go `text/template` + sprig implementation). Output is byte-identical to
`helm template` for the reference charts in `pkg/kiti-helm/tests`
(ingress-nginx, cert-manager, podinfo and feature charts). Known gaps are
listed in [`pkg/kiti-helm/README.md`](https://github.com/ionutnechita/kiti/blob/main/pkg/kiti-helm/README.md).
