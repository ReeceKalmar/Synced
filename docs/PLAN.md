# synced: implementation plan

## Contract and first release

Pair one existing local directory on a native Linux filesystem with one selected My Drive folder. Regular files stay fully available offline; a sync pass never evicts them. Support nested and empty directories. Start with an explicit one-shot command; no daemon or Google credentials required to develop the core. Shared drives, native Google document exports, symlinks, devices, Git compatibility and cloud backup of local history are out of scope initially. Report unsupported entries rather than silently omitting or deleting them.

Acceptance scenario: Drive changes notes.txt from A to B. Pull B once, disconnect, restart and replay the local write notification. The local file still contains B and the next connected pass transfers no bytes. Edit B locally to C: upload once. Restore A from history: record a new commit and upload once; B and C remain recoverable.

## Identity and storage

Use Drive file IDs for identity, not names; maintain parent ID, relative path, last agreed content ID and observed Drive version in SQLite. Use BLAKE3 over streamed bytes for local blobs; digest hints from Drive may use another algorithm and must never be compared directly. Cache verified local digest by remote ID and version. Timestamps are scan hints, not proof. Store objects, refs, SQLite and operation journal in private per-root Linux state outside the watched tree. Lock per root. Keep OAuth credentials separate in the OS keyring.

Store immutable blobs by hash. Trees use sorted, length-prefixed raw name bytes, type and child IDs; commits reference root tree, parent, timestamp, origin and message. Domain-separate and version the encodings. Write and verify objects before transactionally advancing the head. Never discard an object referenced by a commit. Track empty directories explicitly. Keep the last shared sync baseline separate from history HEAD: a local commit is not proof of upload.

## Reconciliation and crash recovery

For an existing file compare last shared bytes, local bytes and remote bytes. Equal endpoints: keep; only local changed: upload; only remote changed: download; both diverged: preserve both and report conflict. No baseline: copy a one-sided discovery, adopt equal files, flag distinct same-path files. Duplicate Drive names or unrepresentable names block only affected entries. Refuse paths escaping the root, including symlink traversal.

Persist operation intent with expected old and new identities. Stage downloads on the destination filesystem in a reserved location excluded from scanning; verify, fsync, recheck destination, atomically install, fsync parent, then finalize baseline. Serialize local application; preserve displaced content if a writer races installation. Never infer user intent from a watcher event alone. Replay incomplete intents by inspecting actual bytes before retrying; never blindly repeat a remote create after a lost response. Recheck remote version before writes; validate available conditional-write semantics in a sandbox before enabling unattended overwrites.

An incomplete listing, missing mount, permission failure or temporary absence is unknown, not deletion. Only a confirmed deletion of a previously synced item may propose a tombstone. Initially require explicit approval and use trash, not permanent delete. Delete/edit and rename/name collisions preserve data. Resolve remote moves by stable ID; ambiguous local moves remain proposals, not automatic destructive operations.

## Delivery order and exit tests

1. **Offline history (`synced-core`, then `synced-cli`).** Implement `init`, `status`, `commit`, `log`, `diff`, `restore <commit> -- <path>`. Use unified text diffs; report before/after size and digest for binary files. Restore refuses dirty destinations by default and creates a new commit. Test deduplication, deterministic trees, binary round trips, missing objects and failed commits without head movement.
2. **Local engine (`synced-state`, `synced-engine`).** Implement index, intents, dry-run and one-shot apply against a Rust filesystem test adapter. Count real reads/writes in integration tests. Run the acceptance scenario above, interrupt before and after rename, replay events twice, simulate offline edits and disk-full failures. Require zero redundant transfers on an unchanged second pass.
3. **Drive adapter (`synced-drive`).** Implement OAuth installed-app loopback, folder selection by ID, pagination, bounded retries with jitter, resumable uploads and redacted logs. Validate least-privilege access to an existing selected folder before requesting wider scope. Capture a start token before crawling, then drain changes; advance the cursor only after work is durably recorded. Test token expiry, repeated pages, ambiguous creates, revoked access and rate limits offline; then verify against a user-approved disposable Drive folder. Never test against personal data by default.
4. **Continuous operation.** Add a Linux watcher that queues rescans, coalesces bursts and falls back to full scans after overflow; poll Drive changes and reconcile on restart. Add a systemd user service only after repeated kill/restart, concurrent edit, and offline recovery tests preserve all versions. Validate on native Linux and the WSL Linux filesystem separately; do not assume equivalent watcher behavior under /mnt/c.

Add crates only at their first working milestone. Keep the CLI thin and the engine independent of OAuth. Before release decide retention quotas, conflict-resolution UX and supported OAuth scope; never silently prune history or increase permissions.

Drive change feed reference: https://developers.google.com/workspace/drive/api/guides/manage-changes

## Delivery status

Implemented: offline history and restore, one-shot and watched reconciliation, conflict preservation, crash replay for downloads, bounded request retries, unified CLI and an optional systemd user service. See the crate READMEs for exact commands. Deferred: unattended canonical Drive replacement, resumable large-file transfers, OS keyring integration, and verification against a disposable live Drive account.
