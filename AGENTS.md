# Agent Notes

- Use `jj` for version control. Do not edit `flake.lock` manually or push without an explicit request.
- Never run Radicle mutation or publication commands without explicit operator authority.
- Verify changes with `cargo test --locked -p kiln-conformance`, crate unit tests, and `cargo clippy --all-targets -- -D warnings`.
