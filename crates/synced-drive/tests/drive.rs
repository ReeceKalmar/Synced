//! Exercise the real CLI against an isolated Drive HTTP fixture.
//! Reece Kalmar
//! Last modified: December 4 2026
use std::{fs, process::Command, thread};
use tiny_http::{Response, Server};
/// Preview a remote file without writing, then download it and verify its baseline.
#[test]
fn preview_then_download() {
    let server = Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.server_addr());
    thread::spawn(move || {
        for req in server.incoming_requests() {
            let body = if req.url().starts_with("/drive/v3/files/root?") {
                r#"{"id":"root","name":"My Drive","mimeType":"application/vnd.google-apps.folder","trashed":false}"#
            } else if req.url().starts_with("/drive/v3/about?") {
                r#"{"user":{"permissionId":"tester"}}"#
            } else if req.url().starts_with("/drive/v3/files?") {
                r#"{"files":[{"name":"readme","id":"abc","mimeType":"text/plain","sha256Checksum":"2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"}]}"#
            } else if req.url() == "/drive/v3/files/abc?alt=media" {
                "hello"
            } else {
                panic!("unexpected {}", req.url())
            };
            req.respond(Response::from_string(body)).unwrap();
        }
    });
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let state = temp.path().join("state");
    fs::create_dir(&root).unwrap();
    let run = |dry: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_synced-drive"));
        cmd.env("SYNCED_DRIVE_TEST_SERVER", &url)
            .arg("--root")
            .arg(&root)
            .arg("--state-dir")
            .arg(&state)
            .arg("once");
        if dry {
            cmd.arg("--dry-run");
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    assert!(run(true).contains("download"));
    assert!(!state.exists());
    assert!(!root.join("readme").exists());
    run(false);
    assert_eq!(fs::read(root.join("readme")).unwrap(), b"hello");
    assert!(state.join("ledger.json").exists());
}
