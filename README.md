# kiti — kit integrator

**kiti** turns one declarative *kit* file into a running edge Kubernetes
platform: bare-metal OS provisioning, cluster deployment, offline mirroring of
every image and artifact into a local registry, and the lifecycle of the
services on top.

Built in Rust around a typed, versioned configuration format, modern
providers (KIND, RKE2, kubeadm, Cluster API + Metal3), native Helm, and safety
by default (strict SSH host keys, verified downloads, secrets never written to
disk or logs).

> **Status: early development (phase 9).** Kits load and validate; `kiti init`
> brings up the Day-0 host (PKI + local TLS registry, zot or Harbor);
> `kiti cluster build` creates KIND clusters that pull through that registry;
> `kiti service build/deploy` mirrors and installs Helm charts rendered natively
> (no `helm` binary); `kiti workflow run` runs resumable plugin graphs.
> `kiti cluster build|join|remove` also installs RKE2 or kubeadm clusters on
> the kit's nodes over SSH, offline. On bare metal, `kiti os provision`
> installs the OS through the nodes' BMCs (Ironic), and the `capi` provider
> builds RKE2 clusters with Cluster API + Metal3 from empty machines;
> extensions add SR-IOV, Intel GPU, NFD and the CPU manager. Workflows can use
> external plugins in any language (pinned by SHA-256); `kiti doctor` checks
> readiness and `kiti status` shows what exists. Bare-metal nodes without a
> BMC, hand-prepared nodes (`kiti cluster join-command`) and third-party cluster
> providers (`provider: plugin`) are covered too. Documentation:
> <https://ionutnechita.github.io/kiti/>; see also
> [doc/architecture.md](doc/architecture.md) and [doc/roadmap.md](doc/roadmap.md).

## Quick start

```sh
cargo build --release
./target/release/kiti kit validate data/kits/kind.yaml
./target/release/kiti kit render   data/kits/rke2.yaml     # merged, secrets redacted
./target/release/kiti kit schema > kit.schema.json         # for editor validation
./target/release/kiti -o json kit validate data/kits/capi-metal3.yaml

# Day-0 host: workspace state, CA, registry certificate, zot registry (TLS + auth)
./target/release/kiti init -k kit.yaml
./target/release/kiti deinit -k kit.yaml --purge

# Run an executor spec on the kit's nodes (SSH, strict host keys)
./target/release/kiti exec run data/executor/node-time-sync.yaml -k kit.yaml \
    --var ntp=pool.ntp.org --dry-run

# KIND cluster pulling through the local registry, then services (offline-ready)
./target/release/kiti cluster build -k kit.yaml
./target/release/kiti service build -k kit.yaml     # mirror charts' images
./target/release/kiti service deploy -k kit.yaml

# Workflows: plugin graphs, parallel where possible, resumable
./target/release/kiti plugin list
./target/release/kiti workflow run data/workflows/day0.yaml -k kit.yaml --dry-run
```

A minimal kit:

```yaml
apiVersion: kiti.dev/v1alpha1
kind: Kit
metadata:
  name: dev
spec:
  cluster:
    provider: kind
```

The format is documented in [doc/configuration.md](doc/configuration.md).

## Layout

```
cmd/kiti/        the CLI binary
pkg/             library crates
  kiti-core/       workspace paths, secret references
  kiti-api/        versioned data models + JSON Schema
  kiti-template/   strict minijinja templating
  kiti-config/     kit loading, layering (imports), validation
  kiti-exec/       Transport contract, local execution, shell quoting
  kiti-ssh/        SSH transport: strict host keys, SFTP, escaped sudo
  kiti-executor/   declarative multi-target command specs
  kiti-pki/        CA and leaf certificates, renewal, rustls configs
  kiti-artifact/   verified downloads, content-addressed cache, safe tar
  kiti-container/  Docker/Podman runtime with locked-down defaults
  kiti-registry/   local zot registry: config, credentials, probe
  kiti-day0/       Day-0 host lifecycle (init/deinit)
  kiti-plugin/     plugin contract, registry, mock plugin
  kiti-workflow/   workflow engine: graph, scheduling, retries, state, plan
  kiti-plugins/    built-in plugins (core.*, day0.*, executor.*, cluster.*, service.*)
  kiti-oci/        OCI distribution client: auth, copy/mirror, chart pull
  kiti-kube/       server-side apply, apply sets with prune, readiness waits
  kiti-nodes/      kit nodes over SSH: connect, idempotent remote operations
  kiti-cluster/    cluster build/join/remove, dispatched to the provider
  kiti-kind/       KIND provider (pinned binary and node images, registry mirror)
  kiti-rke2/       RKE2 provider over SSH
  kiti-kubeadm/    kubeadm provider over SSH
  kiti-gotmpl/     Go text/template + sprig
  kiti-helm/       Helm chart loading and rendering (byte-identical to helm template)
  kiti-service/    service catalogs, build (mirror) and deploy pipeline
  kiti-extensions/ SR-IOV, Intel GPU objects and the services they need
  kiti-ironic/     Ironic on the Day-0 host and its client
  kiti-os/         OS provisioning through Ironic (`kiti os provision`)
  kiti-capi/       Cluster API + Metal3 provider with the RKE2 bootstrap
  kiti-doctor/     `kiti doctor` (readiness checks) and `kiti status`
  kiti-plugin-sdk/ SDK for external plugins written in Rust
internal/        private helpers (as needed)
data/            shipped content: kits, catalog, executor specs, workflows, schemas
doc/             design and user documentation
examples/        third-party plugin examples (Rust, Python) and workflows
tests/           test beds (systemd nodes, bare-metal lab)
tools/xtask/     maintenance tasks: `cargo xtask schema [--check]`, test beds (`nodes`, `bmc`)
completions/     shell completions (`kiti completion <shell>`)
```

## Development

```sh
cargo test --workspace
KITI_TEST_CONTAINER=1 cargo test --workspace   # also run Docker/Podman tests
cargo xtask schema            # after changing models in kiti-api
cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings
```

MSRV: Rust 1.95 (edition 2024).

## License

Apache-2.0. See [LICENSE](LICENSE).
