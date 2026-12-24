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
`null` removes a key. Removing a service from the selection uninstalls it on
the next `kiti service deploy`.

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

## Build: offline readiness

`kiti service build` renders each selected service (charts natively, see
below) and finds every container image in the result (containers, init and
ephemeral containers of any pod template, plus `images`). Each image is
copied into the Day-0 registry at `<registry>/<source-host>/<repository>`
with all platforms, so digests and digest-pinned references stay valid.
Copies are incremental: an up-to-date mirror costs a few HEAD requests.

Cluster nodes are configured to pull those upstream registries through the
Day-0 registry (see [clusters](clusters.md)), so manifests are not rewritten.

## Deploy

For each service, dependencies first:

1. pre-install (or pre-upgrade) hooks, by weight; Jobs are awaited;
2. the service's objects, applied server-side as one **apply set**
   (field manager `kiti`, labels `app.kubernetes.io/managed-by: kiti`,
   `kiti.dev/inventory: svc-<name>`); objects of the previous version that
   are gone are pruned;
3. wait until every workload is ready (rollouts, Jobs, CRDs);
4. post-install (or post-upgrade) hooks.

Hook delete policies follow Helm (`before-hook-creation`, `hook-succeeded`).
`--dry-run` validates the objects against the API server (server-side dry
run) and skips hooks. System namespaces (`kube-system`, `default`, …) are
never deleted.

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
pruned before those services are uninstalled. `--dry-run` skips them.

**SR-IOV.** The SR-IOV Network Operator creates the VFs and runs the SR-IOV
device plugin and CNI; nothing is scripted on the nodes. Its config daemon
and the policies run on nodes that Node Feature Discovery labels
`feature.node.kubernetes.io/network-sriov.capable=true`. Pods attach VFs
through Multus (thick plugin), deployed the same way on every provider. The
networks' target namespaces must exist.

**Intel GPU.** The Intel device plugins operator (webhooks certified by
cert-manager) runs the GPU plugin on nodes that kiti's `NodeFeatureRule`
labels `intel.feature.node.kubernetes.io/gpu=true` (Intel display-class GPU
with `i915` or `xe`), or on `nodeSelector`.

**CPU manager.** `cpuManager` reaches every kubelet:
`cpuManagerPolicy`/`reservedSystemCPUs` in the `KubeletConfiguration` on
kubeadm and KIND, and `kubelet-arg: [cpu-manager-policy=…, reserved-cpus=…]`
on RKE2 and Cluster API (after the kit's own). The `static` policy needs
`reservedCpus`. Changing the policy of an existing node requires removing
`/var/lib/kubelet/cpu_manager_state`.

## Helm charts without `helm`

Charts are loaded and rendered by kiti itself (`kiti-helm` on `kiti-gotmpl`,
a Go `text/template` + sprig implementation). Output is byte-identical to
`helm template` for the reference charts in `pkg/kiti-helm/tests`
(ingress-nginx, cert-manager, podinfo and feature charts). Known gaps are
listed in [`pkg/kiti-helm/README.md`](https://github.com/ionutnechita/kiti/blob/main/pkg/kiti-helm/README.md).
