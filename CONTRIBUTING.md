# Contributing to kiti

1. Open an issue for anything beyond a small fix, so the design can be agreed first.
2. Keep changes focused; one concern per pull request.
3. Before pushing:
   ```sh
   cargo fmt --all
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   cargo xtask schema --check
   ```
4. Every new source file starts with `// SPDX-License-Identifier: Apache-2.0`.
5. User-visible changes get a line in `CHANGELOG.md` under *Unreleased*.

By contributing you agree that your contributions are licensed under Apache-2.0.
