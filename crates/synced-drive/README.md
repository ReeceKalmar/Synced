# synced-drive

<!-- Reece Kalmar | Last modified: December 4 2026 -->

Reconcile an existing Linux directory with one **My Drive** folder. Start with a dry run against a dedicated folder; `root` selects your entire My Drive. A first run merges existing folders and can copy files in either direction. It is not a mirror or a backup service.

## Run

Build with `cargo build -p synced-drive --release` at the workspace root, then use `target/release/synced-drive`:

```sh
bin=target/release/synced-drive
pair=(--root "$HOME/Documents/paired" --remote-folder-id 'FOLDER_ID' --state-dir "$HOME/.local/state/synced-drive/documents")
"$bin" "${pair[@]}" auth
"$bin" "${pair[@]}" once --dry-run
"$bin" "${pair[@]}" once
"$bin" "${pair[@]}" watch --interval 60
```

Enable the Google Drive API for your Google Cloud project and configure an installed **Desktop** OAuth client. Set `SYNCED_DRIVE_CLIENT_ID` and, for clients requiring it, `SYNCED_DRIVE_CLIENT_SECRET` in the environment before `auth`. Open the printed URL in a browser that can reach the client's loopback port. The client checks OAuth state and exchanges a PKCE code for an offline grant with the full Drive scope (needed to access pre-existing files). Revoke access in your Google account when no longer needed. Never post credentials or the browser callback URL. Alternatively supply a short-lived `SYNCED_DRIVE_ACCESS_TOKEN`; externally supplied tokens cannot be refreshed by the CLI.

`auth` writes a **plaintext, mode 0600** refresh credential to `oauth.json`; this is not an OS keyring. Use a private Linux filesystem for both data and state, not a shared or Windows-mounted directory. Omit `--state-dir` to use `~/.local/state/synced-drive/<hash of canonical root>`. State must be outside the paired directory; use exactly one state directory and one synchronizer per local root. `once` (alias `one-shot`) returns nonzero for conflicts or errors. `watch` coalesces Linux inotify events and polls Drive changes at `--interval` seconds. Empty polls skip the tree walk and history snapshots. Any account-wide change can trigger a full scan. A restart takes a fresh baseline. Watcher failure falls back to periodic scans; a quiet pair also gets an hourly safety scan. Use a native Linux directory: Windows-side writes under `/mnt/c` may not generate events. Ctrl-C stops the watcher. `--dry-run` reads file data, metadata and credentials but never writes files, Drive objects, credentials or ledger. For wholly new directories it previews the directory operation, not every descendant.

## How the client decides

| Observation | Result |
|---|---|
| Same bytes or same-name folders | Adopt matching SHA-256 or merge folders by verified ID. |
| New ordinary file/folder on only one side | Copy/create it, recursively for folders. |
| Both present, different, no agreed baseline | Report a conflict; do not pick a winner. |
| Only remote changed since agreement | Download and verify the edit, retaining the previous local file. |
| Local changed since agreement, with or without a concurrent remote edit | Preserve local bytes in a new Drive sibling; report conflict, retain the canonical file and its baseline. |
| Duplicate/case-colliding names or changed ID/type | Report; do not choose a winner. |
| Previously paired path missing on one side | Neither delete the survivor nor recreate the missing side. |

Resolve content conflicts by making the two sides agree deliberately, then run `once` again. There is no remote delete, trash, move, rename or force-overwrite command. A move may appear as a new local path and a missing old path; automatic rename reconciliation is not supported.

**Production never updates existing Drive media.** A metadata ETag is not proof that the media endpoint enforces `If-Match`. For an edited paired file, look in the same Drive folder for `.synced-drive-conflict-<id>`; `once` reports that name and the original ID and exits nonzero. This is a copy, not a merge or a new revision of the original. The original may have been edited independently. Before resolving, compare the current local file, original and sibling. Save the versions you need, then deliberately make the canonical object and local file agree. The next pass adopts matching bytes; the client does not remove the sibling.

The ledger binds each copy to its source path, canonical ID, parent, agreed digest and captured local digest. It saves a [pre-generated Drive ID](https://developers.google.com/workspace/drive/api/reference/rest/v3/files/generateIds) before [creating the file](https://developers.google.com/workspace/drive/api/reference/rest/v3/files/create). A retry checks that ID, name, parent, type, trash state and SHA-256 rather than trusting the name or allocating another ID. Changed bytes get a different ID; identical retries do not keep adding copies. A verified sibling that disappears during an unresolved edit is not recreated. Restore it from trash if appropriate, or resolve the canonical and local versions deliberately. Unexpected reserved names, altered copies and duplicate names require inspection.

“Immutable” describes **this client's writes**, not a Drive retention policy. Other users or apps can edit, move, trash or delete either file. Siblings consume quota, remain visible in Drive and are excluded from the paired local tree. The journal stores identities and digests, not upload bytes: edits never successfully sent before a crash cannot be recovered from it. There is no atomic snapshot across Drive, the local filesystem and the ledger. Drive permits duplicate names. No automatic merge, sibling pruning or guarantee against external deletion is provided.

Local downloads use a verified same-directory temporary file and no-clobber installation. Before replacing a known local version, move the old entry into `.synced-drive-backup-*/<original name>` in its parent. Recheck its digest and retain it permanently; a concurrent creator cannot be overwritten. After a crash, rerun `once` with the same state and root. The journal verifies the recorded backup before restoring a missing public path without clobbering a new file, or verifies a completed replacement. If identities or digests disagree, stop and inspect the public file, backup and `.synced-drive-tmp-*` files; preserve all versions before manual recovery. Never clean these entries until you have verified the retained bytes. POSIX permissions, timestamps, ownership, ACLs and extended attributes are not synchronized; new downloads are private files. Do not relocate directories while a scan runs; this is not a filesystem snapshot.

The ledger binds the Drive account permission ID and endpoint/folder selection to the canonical local path and its Linux device/inode. A replaced root directory is not the same pair, even at the same path. A mismatch or legacy ledger lacking this identity fails closed: preserve state and backups, verify both trees, and use a separate new state directory only for an intentional fresh pairing.

The account/folder/root-bound `ledger.json` records agreed IDs and digests, pending create IDs and per-path retry diagnostics. State replacement uses fsync and atomic rename; a writer lock excludes a second process using the same state. A retry always re-lists, re-hashes and re-plans; successful siblings can progress after a failed file. Retry by rerunning `once`, or let `watch` retry at its configured interval. Authentication/listing failures are printed and retried by polling, not retained per path. Keep the ledger (and its backups) private and never reset it as a conflict-resolution shortcut.

## Scope and verification

Linux with `/proc`, regular UTF-8 filenames, native case-sensitive filesystem, ordinary My Drive binary files with SHA-256 metadata, maximum **64 MiB per file**. No Google-native documents, shortcuts, shared drives, special files, symlinks, resumable transfers, Drive revision-history integration or Unicode normalization. Reserved `.synced-drive-*` local artifacts are excluded; conflicting remote names are reported. Full-tree scans hash local bytes; memory use and request count make this unsuitable for large collections.

`cargo test -p synced-drive` drives the real executable against ephemeral loopback HTTP servers and temporary Linux directories, including the OAuth callback. No Google credentials or personal Drive are required. `SYNCED_DRIVE_TEST_SERVER` is for isolated tests only: it accepts IPv4 loopback HTTP and uses a dummy API token. Fixture `auth` reads only `SYNCED_DRIVE_TEST_CLIENT_ID` and optional `SYNCED_DRIVE_TEST_CLIENT_SECRET`, writes `test-oauth.json`, and uses loopback authorization/token endpoints. Use disposable credentials and a private temporary state directory, never real OAuth values. Ordinary fixtures use the production sibling policy. Only the separate conditional-write fixture sets `SYNCED_DRIVE_TEST_VERIFIED_IF_MATCH=1`; the production endpoint cannot opt in. No live Drive account or production media precondition has been tested.
