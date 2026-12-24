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

Schema: [`data/schemas/catalog.v1alpha1.schema.json`](../data/schemas/catalog.v1alpha1.schema.json).
Built-in catalog: [`data/catalog/services.yaml`](../data/catalog/services.yaml).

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

## Helm charts without `helm`

Charts are loaded and rendered by kiti itself (`kiti-helm` on `kiti-gotmpl`,
a Go `text/template` + sprig implementation). Output is byte-identical to
`helm template` for the reference charts in `pkg/kiti-helm/tests`
(ingress-nginx, cert-manager, podinfo and feature charts). Known gaps are
listed in [`pkg/kiti-helm/README.md`](../pkg/kiti-helm/README.md).
