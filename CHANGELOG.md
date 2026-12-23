# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow
[SemVer](https://semver.org/).

## [Unreleased]

### Added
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
