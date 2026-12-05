# synced

A Linux folder synchronizer for Google Drive, written in Rust. This workspace currently contains the decision rule for existing files, not a working Drive client. It never touches a Drive account.

From Arch WSL2:

```sh
cd ~/Synced
cargo test --workspace --locked
```

- `crates/synced-core/src/`: pure sync decisions
- `crates/synced-core/tests/`: user-visible decision examples
- `docs/PLAN.md`: design, failure handling and build order
- `docs/DECISIONS.md`: implementation choices and verification policy