# Getting started

## Build

```sh
cargo build --release
export PATH=$PWD/target/release:$PATH
kiti version
```

kiti needs Docker (or Podman) on the Day-0 host for the local registry, KIND
and the bare-metal services.

## A first cluster (KIND)

```yaml
# kit.yaml
apiVersion: kiti.dev/v1alpha1
kind: Kit
metadata:
  name: dev
spec:
  cluster:
    provider: kind
  services:
    selected:
      - name: metrics-server
```

```sh
kiti kit validate kit.yaml
kiti init -k kit.yaml              # workspace, CA, local registry
kiti cluster build -k kit.yaml     # KIND, pulling through the local registry
kiti service build -k kit.yaml     # mirror every image the services run
kiti service deploy -k kit.yaml
kubectl --kubeconfig "$(kiti cluster kubeconfig -k kit.yaml)" get nodes
```

Release archives contain `kubectl` next to `kiti`: the default Kubernetes
version of kiti's clusters, verified by sha256 when the release is built. Put
both on your `PATH`; nothing else needs to be downloaded, also when the Day-0
host is offline after `--download-only`.

Clean up with `kiti cluster remove -k kit.yaml` and
`kiti deinit -k kit.yaml --purge`.

The same steps run as one workflow:

```sh
kiti workflow run data/workflows/kind.yaml -k kit.yaml
```

## Machines reachable over SSH

Add `spec.nodes` with their address, roles and SSH access, and pick
`provider: rke2` or `provider: kubeadm`. See [Clusters](clusters.md) and the
example kits in `data/kits/`.

## Bare metal

Machines with a BMC can get their OS from kiti (`kiti os provision`, see
[Operating system provisioning](os.md)) or be installed end to end by Cluster
API + Metal3 (`provider: capi`, see [Clusters](clusters.md)).
