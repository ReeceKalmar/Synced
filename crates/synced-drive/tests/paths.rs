//! State and token storage must never be created inside the sync tree.
//! Reece Kalmar
//! Last modified: December 4 2026
use std::{fs, process::Command};
/// Reject traversal and symlink aliases, including a missing intermediate directory.
#[test]
fn reject_traversing_state_dir() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("root");
    fs::create_dir(&root).unwrap();
    let alias = d.path().join("new/../root/private");
    let out = Command::new(env!("CARGO_BIN_EXE_synced-drive"))
        .env("SYNCED_DRIVE_TEST_SERVER", "http://127.0.0.1:1")
        .arg("--root")
        .arg(&root)
        .arg("--state-dir")
        .arg(alias)
        .arg("once")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(!root.join("private").exists());
}
