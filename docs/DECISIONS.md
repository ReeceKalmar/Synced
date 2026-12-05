# Implementation decisions

## December 4 2026

- Keep the personal style guide local. Rust formatting is enforced by the checked-in rustfmt configuration.
- Develop on `feat/folder-sync`; leave `main` unchanged pending review. Every push and pull request runs formatting, lint, regression tests and a release build on Linux. Passing checks do not deploy software.
- Exercise Drive behavior against isolated fixtures. Do not request wider account access or use personal files for testing. Record any live-account checks that still need a consenting tester.
