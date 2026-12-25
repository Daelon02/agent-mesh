# Contributing to Agent Mesh

Thank you for considering contributing to **Agent Mesh**! Every pull request is reviewed by the repository maintainer (`@Daelon02`) before merging into `main`.

## Workflow

1. Fork the repository and create a topic branch from `main` (e.g. `feat/my-feature` or `fix/my-bug`).
2. Keep pull requests focused and scoped to a single concern.
3. Add or update unit/integration tests for any behavioral change.
4. Run the full local verification suite before opening a PR.
5. Open a Pull Request targeting `main` and fill out the PR checklist.

Direct pushes and merges to `main` are protected and require passing CI checks plus maintainer approval.

## Code Standards & Invariants

Agent Mesh enforces strict Rust safety and reliability rules across the entire workspace:

- **No `unsafe` code:** `unsafe_code = "forbid"`.
- **No panicking shortcuts:** `unwrap_used = "deny"`, `expect_used = "deny"`, `panic = "deny"` (including in tests). Return structured `AppError` results and propagate with `?`.
- **No secrets in code, SQLite, URLs, or logs:** Credentials, tokens, API keys, and private keys must only live in the OS Keyring (`SecretStore`) or explicit runtime environment variables.
- **Parameterized SQL only:** All `sqlx` queries must be parameterized.
- **Never edit or renumber existing SQL migrations:** Existing files in `migrations/` are immutable. Always create a new migration with the next sequential version number.
- **Minimize dependencies:** Check existing workspace crates and enable only the Cargo features strictly required.

## Verification Checklist

Run all of the following before submitting a pull request:

```bash
cargo fmt --all -- --check
cargo build --release
cargo clippy --workspace --tests -- -D warnings
cargo test --release
```

## Licensing

By submitting a contribution to this repository, you agree that your contribution is dual-licensed under the [MIT License](LICENSE-MIT) and the [Apache License, Version 2.0](LICENSE-APACHE), without any additional terms or conditions.
