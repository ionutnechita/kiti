# Clusters

```sh
kiti cluster build -k kit.yaml        # create, or verify the existing cluster matches the kit
kiti cluster remove -k kit.yaml
kiti cluster kubeconfig -k kit.yaml   # path of the admin kubeconfig (.kiti/run/kubeconfig, 0600)
```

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
```

- kiti downloads a pinned, digest-verified `kind` binary into the workspace
  and uses pinned node images.
- Every node's containerd trusts the Day-0 registry (kiti CA, registry
  login) and mirrors `docker.io`, `registry.k8s.io`, `quay.io`, `ghcr.io`
  and `gcr.io` through it (`<registry>/<upstream>/<repository>`), falling
  back to the upstream for images not mirrored. After `kiti service build`
  the cluster deploys without internet access.
- KIND clusters cannot change in place: a changed topology is reported;
  remove and build again.
- Podman is used when it is the selected container runtime.

RKE2 and kubeadm (SSH-driven, multi-node) come in phase 5; Cluster API with
Metal3 in phase 6.

## End to end

```sh
kiti init -k kit.yaml
kiti workflow run data/workflows/kind.yaml -k kit.yaml
```

runs `day0.init`, then `service.build` and `cluster.build` in parallel, then
`service.deploy`.
