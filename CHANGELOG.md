# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow
[SemVer](https://semver.org/).

## [Unreleased]

### Added
- RKE2 and kubeadm cluster providers, installed over SSH and offline: pinned, digest-verified
  artifacts pushed from the Day-0 host, images mirrored into the Day-0 registry and pulled
  through it. `kiti cluster join --node` and `kiti cluster remove [--node]`; secrets (join
  tokens, certificate keys) stay in 0600 files and out of command lines.
- `kiti-nodes` (SSH-connected kit nodes, idempotent remote operations) and `kiti-cluster`
  (provider dispatch).
- `kiti cluster build|remove|kubeconfig` with the KIND provider: pinned, digest-verified
  `kind` and node images; every node's containerd trusts the Day-0 registry and mirrors
  `docker.io`, `registry.k8s.io`, `quay.io`, `ghcr.io`, `gcr.io` through it.
- `kiti service list|build|deploy|remove`: service catalogs (`kind: ServiceCatalog`, every
  source pinned by digest) with a built-in catalog (cert-manager, ingress-nginx,
  metrics-server); `build` renders services and mirrors every image they run (all
  platforms, digests preserved, incremental); `deploy` runs Helm hooks, applies each service
  as a server-side apply set with pruning, waits for readiness and uninstalls deselected
  services.
- `kiti-gotmpl` (Go text/template + sprig) and `kiti-helm`: charts load and render natively,
  byte-identical to `helm template` for the reference charts.
- `kiti-oci` (registry client: token auth, retries, streaming verified copy, cross-repo
  mount, chart pull), `kiti-kube` (server-side apply, apply sets, readiness waits),
  `kiti-kind`, `kiti-service`.
- Plugins `cluster.build`, `service.build`, `service.deploy`; workflow `data/workflows/kind.yaml`.
- `cargo xtask nodes up|down`: systemd containers reachable over SSH for multi-node tests.

### Fixed
- The local zot registry accepts Docker schema 2 manifests (`compat: docker2s2`) and is
  restarted when its configuration or htpasswd changes.
- Workflows (`kind: Workflow`): `kiti workflow run|validate`, `kiti plugin list|show`.
  Steps depend on what they `need` and on the outputs they reference; independent steps
  run concurrently; typed templating of inputs; `if` conditions; retries with backoff for
  retryable errors; timeouts; fail-fast; Ctrl-C cancellation; `--dry-run` plan.
  Results are recorded per step (`.kiti/run/workflows/<name>.json`, 0600) and reused when
  plugin and rendered input are unchanged, so failed runs resume; `confidential` steps
  are never recorded. One run per workflow and workspace (file lock).
- `kiti-plugin`: typed plugin contract with JSON Schema inputs/outputs, registry, mock.
- `kiti-plugins`: `core.echo`, `core.assert`, `core.exec`, `core.download`,
  `core.extract`, `day0.init`, `executor.run`.
- Workflow JSON Schema; `day0` and `tool-install` workflows in `data/workflows`.
- `kiti init` / `kiti deinit [--purge]`: Day-0 host lifecycle. Creates the workspace state
  (`.kiti/`, mode 0700), a root CA and registry certificate, and runs a local zot registry
  (pinned by digest, read-only rootfs, no capabilities, TLS, htpasswd auth) verified end to end.
  Idempotent; restarts the registry when its certificate is reissued.
- `kiti exec run <spec> [--dry-run] [--var k=v] [--accept-new-host-keys]`: executor specs
  (`kind: Executor`) with role/name/Day-0 selectors, `when` expressions, typed commands
  (`run`, `script`, `put`, `fetch`), bounded concurrency and per-target reports.
- `kiti-exec`: `Transport` trait, local transport, POSIX argument quoting.
- `kiti-ssh`: SSH transport (russh) — pinned keys / strict known_hosts / opt-in accept-new,
  no legacy algorithms, SFTP with unpredictable temp files, sudo via fixed scripts.
- `kiti-pki`: CA and leaf issuance (ECDSA P-256/P-384, Ed25519), reuse/renewal rules,
  SPKI pins, rustls server/client configs (mTLS).
- `kiti-artifact`: digest-verified downloads with retries and redacted URLs,
  content-addressed cache, archive extraction hardened against traversal and bombs.
- `kiti-container`: Docker/Podman runtime with secure defaults, idempotent `ensure_running`.
- Registry `backend: harbor`: `kiti init` runs Harbor v2.16.0 as a Docker Compose project
  (images pinned by digest, only HTTPS published on the host address, kiti certificate and
  generated secrets), verified end to end and idempotent; `kiti deinit [--purge]` removes it,
  including files owned by Harbor's uids. New finding `registry.harbor-user`.
- `kiti-registry`, `kiti-day0`; `kiti-core::fs` (atomic writes with mode), `kiti-core::net`.
- Executor JSON Schema and the `node-time-sync` sample spec.

- Cargo workspace (slinit-style layout): `cmd/`, `pkg/`, `data/`, `doc/`, `tools/`.
- `kiti-core`: workspace paths; `SecretRef` (`env:`/`file:`/`value:`), redacted in
  `Debug`, `Display` and serialization.
- `kiti-api`: `kiti.dev/v1alpha1` `Kit` model — host, registry (zot/harbor/external),
  nodes (SSH, BMC), OS provisioning (ESP), clusters (kind, rke2, kubeadm, capi+metal3),
  services, typed extensions (CPU manager, SR-IOV); JSON Schema generation.
- `kiti-template`: strict minijinja engine (`env()`, `to_yaml`, `b64encode`,
  `b64decode`, `sha256`) with source-located errors.
- `kiti-config`: kit loader with `imports` layering, documented merge rules,
  cycle/depth detection, field-path schema errors and semantic validation.
- `kiti` CLI: `kit validate|render|schema`, `version`, `completion`; `-o json`.
- Sample kits in `data/kits/`; generated schema in `data/schemas/`.
- CI: fmt, clippy, tests (stable + MSRV), schema freshness, cargo-deny.
