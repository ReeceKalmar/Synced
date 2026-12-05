# synced

Keep a Linux folder available offline, track its history, and reconcile it with a Google Drive folder. Local history needs no account. Drive commands can read and write real files when authorized.

## Try local history first

Build from the project directory on Linux or Arch WSL2. Use a dedicated test folder, not the source tree:

```sh
cargo build --release --workspace --locked
bin="$PWD/target/release/synced"
folder=$(mktemp -d)
"$bin" --root "$folder" init
printf 'first version\n' > "$folder/note.txt"
"$bin" --root "$folder" commit -m 'First version'
printf 'second version\n' > "$folder/note.txt"
"$bin" --root "$folder" diff
```

Use `log` to find commit IDs. `restore <commit> -- <file>` restores a file as a new commit; it refuses to discard uncommitted edits. See [offline history](crates/synced-cli/README.md) for storage and recovery details.

## Pair with Drive

Read the [Drive setup and safety guide](crates/synced-drive/README.md) before authorizing. Start with a dedicated My Drive folder, an empty local test directory and a dry run. Never select the entire account merely to try it out. Local commits and Drive acknowledgements are separate: taking a snapshot does not upload it. A conflict requires a decision; absence alone never authorizes deletion.

## Verify a change

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --release --workspace --locked
```

Tests use temporary folders and loopback HTTP fixtures, not personal Drive credentials. GitHub Actions runs these checks on pushes and pull requests. See the [design plan](docs/PLAN.md) for targets and the [decision log](docs/DECISIONS.md) for implementation tradeoffs.

### Watch a paired directory

After desktop authorization and `synced init` on the paired directory, preview `synced --root "$folder" drive --remote-folder-id "$folder_id" once --dry-run`. Replace `once --dry-run` with `watch` for continuous reconciliation. The [optional systemd user unit](contrib/systemd/synced-watch.service) is not installed automatically.

**Existing Drive files are not overwritten.** A local edit is uploaded as a separate conflict copy, once per distinct version. Resolve it manually against the canonical file. This is not transparent two-way replacement.
