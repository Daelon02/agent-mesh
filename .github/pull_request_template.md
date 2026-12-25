## Summary

<!-- Briefly describe what this PR changes and why. -->

## Related Issue

<!-- Fixes #... -->

## Verification

- [ ] `cargo fmt --all -- --check` passes
- [ ] `cargo clippy --workspace --tests -- -D warnings` passes
- [ ] `cargo test --release` passes
- [ ] No `unsafe`, `unwrap()`, `expect()`, or `panic!()` introduced
- [ ] No hardcoded secrets, tokens, or credentials in code, SQLite, or logs
- [ ] Existing files in `migrations/` were not modified or renumbered
