# kiti — kit integrator

**kiti** turns one declarative *kit* file into a running edge Kubernetes
platform: bare-metal OS provisioning, cluster deployment, offline mirroring of
every image and artifact into a local registry, and the lifecycle of the
services on top.

Built in Rust around a typed, versioned configuration format, modern
providers (KIND, RKE2, kubeadm, Cluster API + Metal3), native Helm, and safety
by default (strict SSH host keys, verified downloads, secrets never written to
disk or logs).

> **Status: early development (phase 1).** The kit format, loader and
> validator work; deployment is not implemented yet. See
> [doc/architecture.md](doc/architecture.md) and [doc/roadmap.md](doc/roadmap.md).

## Quick start

```sh
cargo build --release
./target/release/kiti kit validate data/kits/kind.yaml
./target/release/kiti kit render   data/kits/rke2.yaml     # merged, secrets redacted
./target/release/kiti kit schema > kit.schema.json         # for editor validation
./target/release/kiti -o json kit validate data/kits/capi-metal3.yaml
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
internal/        private helpers (as needed)
data/            shipped content: kits, schemas (later: catalogs, workflows)
doc/             design and user documentation
tests/           cross-crate acceptance tests (later)
tools/xtask/     maintenance tasks: `cargo xtask schema [--check]`
completions/     shell completions (`kiti completion <shell>`)
```

## Development

```sh
cargo test --workspace
cargo xtask schema            # after changing models in kiti-api
cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings
```

MSRV: Rust 1.88 (edition 2024).

## License

Apache-2.0. See [LICENSE](LICENSE).
