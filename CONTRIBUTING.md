# Contributing to kiti

1. Open an issue for anything beyond a small fix, so the design can be agreed first.
2. Keep changes focused; one concern per pull request.
3. Before pushing:
   ```sh
   cargo fmt --all
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   cargo xtask schema --check
   cargo xtask codes --check
   ```
4. Every new source file starts with `// SPDX-License-Identifier: Apache-2.0`.
5. User-visible changes get a line in `CHANGELOG.md` under *Unreleased*.

## Releasing

- **Versions** follow SemVer; while the API is `v1alpha1`, minor versions may break kits
  (say so in the changelog). The workspace version in `Cargo.toml` is the single source.
- **Prepare** on `main`: move *Unreleased* in `CHANGELOG.md` under `## [X.Y.Z] - YYYY-MM-DD`
  (Added / Changed / Removed / Fixed / Security), bump `[workspace.package] version`, run
  `cargo xtask schema`, `cargo xtask codes`, regenerate completions, and make sure CI is green
  (including `tests/e2e/kind.sh`). Merge that as "release X.Y.Z".
- **Tag** the merge commit: `git tag -s vX.Y.Z -m "kiti X.Y.Z" && git push origin vX.Y.Z`.
  Only `v*` tags trigger `.github/workflows/release.yml`.
- **What the workflow produces:** for x86_64 and aarch64 Linux, `kiti-vX.Y.Z-<target>.tar.gz`
  with `kiti` (release build, `--locked`), `kubectl` (pinned version, sha256-checked),
  `LICENSE`, `README.md` and shell completions; a CycloneDX SBOM `kiti-vX.Y.Z.cdx.json` from
  `Cargo.lock`; `SHA256SUMS`; build-provenance attestations for every archive; and a GitHub
  release with all of them.
- **Verify** a download: `sha256sum -c SHA256SUMS --ignore-missing` and
  `gh attestation verify kiti-vX.Y.Z-<target>.tar.gz -R ionutnechita/kiti`.
- **kubectl:** bump `KUBECTL_VERSION` and both `kubectl_sha256` values in `release.yml`
  together with the kubeadm default release (a unit test enforces it); digests come from
  `https://dl.k8s.io/release/<v>/bin/linux/<arch>/kubectl.sha256`.
- **Backports:** fixes land on `main` first; for a patch release of an older minor, branch
  `release-X.Y` from its last tag, cherry-pick with `git cherry-pick -x`, add a changelog
  entry, and tag `vX.Y.(Z+1)` from that branch. Security fixes are backported to the latest
  minor only, unless announced otherwise.

By contributing you agree that your contributions are licensed under Apache-2.0.
