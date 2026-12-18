---
name: rust-checks
description: Runs the checks of a Rust package or workspace (Cargo.toml). Use before committing Rust changes.
---

# Rust checks

1. Read AGENTS.md, README and the CI workflows first: their commands win over this list. Run from the folder that holds `Cargo.toml`.
2. Run `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, then `cargo test --locked`.
3. Respect `rust-version`: when it is declared and that toolchain is installed, run `cargo +<version> check --locked --all-targets`.
4. Ask before adding or upgrading a dependency. Update `Cargo.lock` only for an intended dependency change; run `cargo audit` then, if installed.
5. Return errors instead of panicking on input from outside the program; justify any new `unsafe`.
6. On Windows, tests that call Unix tools need them on PATH (for example Git for Windows `usr\bin`).
7. Report what ran and what failed or was skipped.
