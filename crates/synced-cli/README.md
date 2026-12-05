# `synced`: offline folder history

<!-- Describe local history and its Drive integration. Reece Kalmar. Last modified: December 4 2026. -->

Run these commands from the exact folder to track, or supply `--root /absolute/folder`. The command does not search parent directories. It needs Linux with `/proc` mounted, not a Drive account. Use a native Linux filesystem that supports directory fsync, file locking and `renameat2` no-replace.

```sh
synced init
synced status
synced commit -m 'before editing'
synced log
synced diff                  # HEAD to disk
synced diff "$old"           # old commit to disk
synced diff "$old" "$new"    # two commits
synced restore "$old" -- notes/report.txt
```

`init` starts empty history and rejects reinitialization. `status` prints `A`, `M`, `D` or `clean`; directories, including empty ones, are tracked. `commit` snapshots regular-file bytes and directory names, prints the full commit ID, and refuses an unchanged tree. `log` lists full IDs newest first, followed by Unix nanoseconds, origin and quoted message. Use full IDs from `commit` or `log`, not abbreviations. `diff` prints unified hunks for UTF-8 text up to 1 MiB; larger, NUL-containing or non-UTF-8 files get before/after sizes and BLAKE3 digests. Clean and dirty status both exit 0; operational errors exit 1 and argument errors exit 2.

`restore` copies one regular file present in the source commit. It refuses dirty or untracked destinations; there is no force switch. A file removed in a later **commit** can be brought back, but an uncommitted deletion is a local edit. Successful restore creates a new child of the current HEAD, leaving unrelated edits unstaged. It does not prune unrelated files, restore a whole directory, or replay deletions. Ordinary files are restored with private permissions; this is byte history, not a backup of modes, ownership, xattrs or timestamps.

## Storage and failure behavior

Private state lives outside the tree in `$XDG_STATE_HOME/synced/history-v1` (default `~/.local/state/synced/history-v1`). Each root key binds its physical path, device and inode. Moving or replacing the root does not silently adopt another folder’s history. Keep this directory private; it contains copies of file contents. There is no automatic pruning. A local snapshot is not proof of a Drive upload.

- `blobs/` contains streamed file contents keyed by BLAKE3. `trees/` stores sorted, length-prefixed raw name bytes, type tags, optional file sizes and binary child IDs. `commits/` contains JSON records with tree, parent, origin, time and message. Metadata hashes include a versioned domain prefix; identical objects are shared.
- Each invocation locks the per-root state directory. Objects are synced before publication, and HEAD is replaced atomically only after its commit is durable. A failed scan may leave unused objects, not a partially published snapshot. Commits scan live files, not a filesystem-wide point-in-time image. Pause other writers for a coherent cross-file snapshot.
- Directory handles pin each parent; child opens refuse symlinks, including links supplied in `--root`. A symlink or special file causes a scan to stop rather than silently omitting it. Path components `..` are refused. Do not place the state directory inside the tracked root.
- Restore verifies stored bytes before installation. Existing files move without clobbering to a new private sibling directory, `.synced-drive-restore-*/<original name>`. The retained inode stays reachable even if an editor writes through its old file descriptor later. An editor that replaces the public path by rename is making a new local edit. These recovery entries are local-only and never automatically deleted. Worktree installation and HEAD publication are **not** a single transaction: interruption can leave restored bytes dirty against the prior HEAD, a missing public path with the displaced file in its recovery directory, or a reserved staging file. Inspect `status` and keep any unexpected staging file until compared; do not blindly retry after a crash. No daemon or crash replay is included.

## Drive integration

Build `cargo build --release -p synced-cli` and use the same `synced` executable for both history and Drive:

```sh
# From the paired directory, initialize history once.
synced init
synced drive --remote-folder-id "$folder_id" auth
synced drive --remote-folder-id "$folder_id" once --dry-run
synced drive --remote-folder-id "$folder_id" once
synced drive --remote-folder-id "$folder_id" watch --interval 60
```

See the [Drive guide](../synced-drive/README.md) for credentials and transfer limitations. `auth` and `--dry-run` need no history. Before applying a pass, `synced` requires initialized history and locks it. If a snapshot fails (for example, an unsupported symlink), the pass does not transfer files. A changed tree creates a `pre-sync` or `post-sync` commit; successful changes from a partially failed pass are recorded too. An unchanged tree adds no commit. The history lock is released between watch passes so `restore` cannot race another integrated operation. Do not run the standalone adapter concurrently on the same tree.

History excludes the entire `.synced-drive-*` namespace at every depth, including recovery, backup and temporary entries. Do not use these names for ordinary user files. Inspect recovery directories manually after interruption. Neither a manual commit nor a restore advances the Drive ledger. Restoring an old version creates a new local commit; if the remote endpoint still matches the agreed baseline, the next safe update sends the restored bytes once. Production overwrites remain disabled until Drive conditional writes are verified; the end-to-end acceptance test uses only a loopback fixture.
