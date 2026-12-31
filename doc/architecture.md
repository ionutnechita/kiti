# Architecture

## What kiti does

From one declarative kit file, kiti running on a **Day-0 host**:

1. provisions an OS on bare-metal machines (PXE), when asked;
2. mirrors every binary, image and chart the deployment needs into a local OCI registry,
   so the rest works without internet access;
3. deploys a Kubernetes cluster with the selected provider;
4. installs and reconciles the selected services (install, upgrade, prune);
5. handles day-2 operations: node join/remove, kubeconfig regeneration, status.

## Principles

1. **One binary, in-process engine.** Components talk through Rust traits, not RPC.
   Third-party extensions use a stable subprocess protocol (WASM later).
2. **Typed everything.** Versioned models with `deny_unknown_fields`, JSON Schema
   generated from code, no untyped casts between steps.
3. **No globals.** A context (workspace paths, HTTP client, cancellation, tracing span)
   is passed explicitly.
4. **Traits at every external boundary** — transport, container runtime, registry,
   Kubernetes, providers, service deployers — so each is mockable and replaceable.
5. **Safe by default.** Strict SSH host keys, argv instead of shell strings, mandatory
   digests, secrets as references resolved at use time, redacting log layer,
   atomic file writes, safe archive extraction.
6. **Idempotent, resumable, observable.** Persisted state, `plan`/dry-run, per-step
   timeouts and retries, parallel independent steps, `--output json`.

## Crates

```
cmd/kiti                 CLI (clap) — parsing, output, exit codes only
pkg/
  kiti-core              workspace paths, secret references
  kiti-api               versioned models + JSON Schema
  kiti-template          strict minijinja for kiti's own files
  kiti-config            kit loading, layering, validation
  kiti-workflow          DAG engine: data-inferred dependencies, concurrency, timeouts, retries, resume
  kiti-plugin            Plugin contract (typed, schema-described), registry, mocks, external plugin protocol (JSON-RPC over stdio)
  kiti-plugin-sdk        SDK for writing external plugins in Rust (no kiti dependencies)
  kiti-plugins           built-in plugins: core.*, day0.*, executor.*, cluster.*, service.*
  kiti-exec              local processes (argv only, captured output)
  kiti-ssh               SSH session pool, known_hosts, SFTP, escaped sudo
  kiti-executor          declarative multi-node command specs (role selectors)
  kiti-pki               CA and leaf certificates, expiry/renewal, rustls configs
  kiti-artifact          verified downloads, safe tar/gzip
  kiti-container         Docker / Podman runtime
  kiti-registry          local registry backends (zot, Harbor): config, credentials, probe
  kiti-oci               OCI distribution client: auth, retries, verified copy/mirror, chart pull
  kiti-day0              Day-0 host lifecycle: workspace, PKI, local registry (init/deinit)
  kiti-kube              server-side apply, apply sets with prune, readiness waits
  kiti-gotmpl            Go text/template + sprig engine (Helm charts only)
  kiti-helm              native Helm: chart loading, values, dependencies, render, hooks
  kiti-service           service catalog pipeline: select, override, mirror, deploy, prune, list, extensions
  kiti-provider          ClusterProvider / OsProvider traits
  kiti-nodes             kit nodes over SSH: connect, idempotent remote files/units, kubeconfig, reports
  kiti-cluster           cluster lifecycle (build/join/remove) dispatched to the provider
  kiti-kind              KIND provider
  kiti-rke2              RKE2 provider (airgap tarball, registries.yaml mirror)
  kiti-kubeadm           kubeadm provider (containerd, pinned binaries, CNI)
  kiti-capi              Cluster API + Metal3 with the RKE2 bootstrap/control-plane providers
  kiti-ironic            Ironic on the Day-0 host (API, DHCP/network boot, HTTP) and its client
  kiti-os                OS provisioning (`pxe`): image + config drive through Ironic
  kiti-doctor            read-only readiness checks (`doctor`) and state overview (`status`)
  kiti-extensions        extension objects (SR-IOV, Intel GPU) and the services they need
internal/                private helpers (atomic files, safe paths, test utilities)
data/                    kits, schemas, catalogs, workflows, executor specs
tools/xtask              schema generation, manifest pin updates
```

## Core traits (sketch)

```rust
#[async_trait]
pub trait ClusterProvider: Send + Sync {
    fn name(&self) -> &'static str;
    async fn plan(&self, ctx: &Context, kit: &Kit) -> Result<Artifacts>;   // images + files to mirror
    async fn deploy(&self, ctx: &Context, kit: &Kit) -> Result<Kubeconfig>;
    async fn reconcile(&self, ctx: &Context, kit: &Kit) -> Result<Kubeconfig>;
    async fn join(&self, ctx: &Context, kit: &Kit, nodes: &[Node]) -> Result<()>;
    async fn remove(&self, ctx: &Context, kit: &Kit) -> Result<()>;
}

#[async_trait]
pub trait Transport: Send + Sync {          // Local | Ssh
    async fn exec(&self, argv: &[&str], opts: ExecOpts) -> Result<Output>;
    async fn upload(&self, src: &Path, dst: &Path, mode: u32) -> Result<()>;
    async fn download(&self, src: &Path, dst: &Path) -> Result<()>;
}

#[async_trait]
pub trait ServiceDeployer: Send + Sync {    // Helm | Manifest | Exec
    async fn status(&self, ctx: &Context, svc: &Service) -> Result<ServiceStatus>;
    async fn apply(&self, ctx: &Context, svc: &Service) -> Result<()>;
    async fn remove(&self, ctx: &Context, svc: &Service) -> Result<()>;
}
```

## Native Helm

Charts are third-party content written in Go `text/template` + sprig, so `kiti-helm`
relies on `kiti-gotmpl`, a compatible engine, and implements chart loading (v2, subcharts,
library charts, `crds/`, OCI and HTTP repos), values merging and render.
Install, upgrade and removal are not Helm's: the rendered objects are applied server-side
as an apply set with prune, recorded in a `ConfigMap` (`kiti-inventory-svc-<name>` in
`kube-system`) before they are applied, with the chart's install and upgrade hooks and
typed readiness waits.
kiti stores no Helm release (so `helm list` does not show its services), has no rollback
and does not run delete, rollback or test hooks.
Correctness is checked with golden tests against `helm template` on reference charts.

## Key dependencies

clap, tokio, thiserror + miette, serde + serde_norway + schemars, minijinja, tracing,
reqwest (rustls), sha2, tar + flate2, russh, bollard, kube + k8s-openapi, oci-client,
rcgen + rustls, secrecy, petgraph; tests: rstest, mockall, insta, tempfile, wiremock.
