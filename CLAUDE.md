# CLAUDE.md — working on kiti

kiti is a Rust kit integrator for edge Kubernetes.
Design: `doc/architecture.md`. Plan: `doc/roadmap.md`. Kit format: `doc/configuration.md`.

## Rules
- Documentation and code describe kiti on its own terms; no references to other products it may resemble.
- **Simplicity first.** No speculative abstractions; add a trait when the second implementation arrives
  or when an external system must be mocked in tests.
- **Surgical changes.** Touch only what the task needs; match the surrounding style.
- **Typed config.** Models in `kiti-api` use `deny_unknown_fields`; semantic checks go in
  `kiti-config/src/validate.rs` with a stable finding `code`.
- After changing models: `cargo xtask schema` and commit `data/schemas/`.
- After adding or changing error codes: `cargo xtask codes` and commit `doc/errors.md`.
- Libraries return `thiserror` + `miette::Diagnostic` errors; only `cmd/kiti` formats them.
- No globals (two exceptions: the process-wide redaction set in `kiti_core::redact` and the per-thread
  nesting counter in `kiti_gotmpl::nesting`), no `chdir`, no relative-path assumptions: pass `Workspace`/paths explicitly.
- Security rules in `SECURITY.md` are non-negotiable.
- Verify with `cargo test --workspace` before claiming done.
