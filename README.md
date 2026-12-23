# kiti — kit integrator

**kiti** turns one declarative *kit* file into a running edge Kubernetes
platform: bare-metal OS provisioning, cluster deployment, offline mirroring of
every image and artifact into a local registry, and the lifecycle of the
services on top.

Built in Rust around a typed, versioned configuration format, modern
providers (KIND, RKE2, kubeadm, Cluster API + Metal3), native Helm, and safety
by default (strict SSH host keys, verified downloads, secrets never written to
disk or logs).

> **Status: early development (phase 3).** Kits load and validate; `kiti init`
> brings up the Day-0 host (PKI + local TLS registry, zot or Harbor);
> `kiti exec run` runs declarative command specs over SSH; `kiti workflow run`
> runs resumable plugin graphs. Cluster deployment comes next. See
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
  kiti-plugins/    built-in plugins (core.*, day0.*, executor.*)
internal/        private helpers (as needed)
data/            shipped content: kits, executor specs, workflows, schemas
doc/             design and user documentation
tests/           cross-crate acceptance tests (later)
tools/xtask/     maintenance tasks: `cargo xtask schema [--check]`
completions/     shell completions (`kiti completion <shell>`)
```

## Development

```sh
cargo test --workspace
KITI_TEST_CONTAINER=1 cargo test --workspace   # also run Docker/Podman tests
cargo xtask schema            # after changing models in kiti-api
cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings
```

MSRV: Rust 1.89 (edition 2024).

## License

Apache-2.0. See [LICENSE](LICENSE).
