# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow
[SemVer](https://semver.org/).

## [Unreleased]

### Added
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
