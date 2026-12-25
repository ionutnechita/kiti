# Roadmap

| Phase | Scope | Exit criterion |
|---|---|---|
| **1 — Skeleton** ✅ | workspace, CI, `kiti-core`, `kiti-api`, `kiti-template`, `kiti-config`; `kiti kit validate/render/schema` | sample kits load and validate |
| **2 — Foundations** ✅ | `kiti-exec`, `kiti-ssh`, `kiti-pki`, `kiti-artifact`, `kiti-container`, `kiti-executor`, `kiti-registry` (local zot), `kiti-day0` | `kiti init` (PKI + local registry up); executor specs run locally and over SSH |
| **3 — Engine** ✅ | `kiti-workflow`, `kiti-plugin`, `kiti-plugins` (built-ins), state file, plan/dry-run | workflows in `data/workflows` run end-to-end against mocks |
| **4 — KIND path** ✅ | `kiti-registry` (zot), `kiti-kube`, KIND provider, artifact mirror, service pipeline | `init → cluster build/deploy → service build/deploy/list` on KIND, offline |
| **4b — Helm** (parallel) ✅ | `kiti-gotmpl` + sprig, chart loading, render; then install/upgrade/hooks/storage | reference charts render identically to `helm template` |
| **5 — Real clusters** ✅ (systemd test nodes; VMs next) | RKE2 and kubeadm providers, `cluster join/remove` | multi-node clusters on VMs |
| **6 — Bare metal** ✅ (QEMU lab with Redfish BMCs) | Cluster API + Metal3 (RKE2 bootstrap), PXE OS provider, SR-IOV/GPU extensions | bare-metal install from empty machines |
| **7 — Extensibility** ✅ | external plugin protocol, `doctor`, `status`, docs site | third-party plugin example |
| **8 — Completion** ✅ | gaps found by a feature audit: service TLS and a cluster CA issuer, storage and monitoring, existing clusters, kubeconfig export, proxy and upstream credentials, offline image intake, bring-your-own CA, SSH jump hosts, NTP, PXE OS customisation, release pipeline | every shipped kit validates strictly and deploys; end-to-end in CI |
| **9 — Coverage** ✅ | offline intake for every image (KIND HA, Ironic), PKI rotation and intermediates, BMC drivers and nodes without a BMC, management clusters and cluster plugins, hand-joined nodes, output redaction and a default log, Prometheus over HTTPS, sample app, error-code reference | a second feature audit finds no gap |

## Decisions

| Topic | Decision |
|---|---|
| Templates for kiti files | minijinja (Jinja2 syntax), strict undefined |
| Kit format | versioned (`kiti.dev/v1alpha1`), typed, unknown fields rejected |
| Kubernetes providers | KIND, RKE2, kubeadm, Cluster API + Metal3 |
| Helm | native Rust implementation, no `helm` binary |
| Default registry | zot; Harbor and external registries optional |
| Bare-metal bootstrap | Cluster API with the RKE2 bootstrap/control-plane provider |
| Container runtime on nodes | containerd only (CRI-O and dockerd are not supported) |
| Nodes in Cluster API clusters | bare-metal hosts provisioned by Metal3 only; SSH-installed nodes cannot join a `capi` cluster |
