# Implementation decisions

## December 4 2026

- Keep the personal style guide local. Rust formatting is enforced by the checked-in rustfmt configuration.
- Develop on `feat/folder-sync`; leave `main` unchanged pending review. Every push and pull request runs formatting, lint, regression tests and a release build on Linux. Passing checks do not deploy software.
- Exercise Drive behavior against isolated fixtures. Do not request wider account access or use personal files for testing. Record any live-account checks that still need a consenting tester.
- CI fetches the exact GitHub source archive: the runner's Git checkout could not resolve this repository's SHA-256 commit IDs. The replacement passed on commit `0f61e8d`.
- Use local content-addressed history and an independent, atomically replaced JSON sync ledger. A history commit is not an upload acknowledgement.
- Bind the ledger to the opened directory's device and inode. Reject a replacement mount or a legacy ledger without a verified identity. Inspect both trees before creating a new state directory.
- Do not PATCH an existing live Drive file until conditional media replacement has been verified against a disposable account. Fixture results alone are insufficient to risk overwriting an unrelated edit.
- Keep production OAuth settings separate from test endpoints. Access to an existing My Drive folder uses explicit desktop OAuth consent; no account was authorized during development. Refresh credentials require private Linux storage (0600); no keyring integration yet.
- Bound transfer size to 64 MiB per ordinary file for now. Report unsupported entries rather than silently deleting or converting them. A live Google interoperability check remains outstanding.

- Preserve changed local bytes as a separate Drive sibling keyed by a durable operation ID rather than replacing an existing remote file. Retry reuses that ID. Resolving the canonical file is manual. Never automatically remove conflict copies or displaced local files.
- Use inotify events and account-wide Drive change hints to schedule scans; restart establishes a fresh cursor and full scan. An hourly safety scan covers missed events. Windows-side edits under `/mnt/c` may not generate Linux notifications.
