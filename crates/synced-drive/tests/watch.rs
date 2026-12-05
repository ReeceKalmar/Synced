//! A polling pass must retry individual errors without starving healthy siblings.
//! Reece Kalmar
//! Last modified: December 4 2026
use std::{
    fs,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use tiny_http::{Response, Server};
/// Feed a corrupt response followed by a valid retry, also listing a sibling folder.
#[test]
fn watch_retries_without_starvation() {
    let server = Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.server_addr());
    thread::spawn(move || {
        let mut first = true;
        for req in server.incoming_requests() {
            let u = req.url();
            let body = if u.starts_with("/drive/v3/changes/startPageToken?") {
                r#"{"startPageToken":"initial"}"#
            } else if u.starts_with("/drive/v3/changes?") {
                r#"{"changes":[],"newStartPageToken":"initial"}"#
            } else if u.starts_with("/drive/v3/files/root?") {
                r#"{"id":"root","name":"My Drive","mimeType":"application/vnd.google-apps.folder","trashed":false}"#
            } else if u.starts_with("/drive/v3/about?") {
                r#"{"user":{"permissionId":"tester"}}"#
            } else if u.contains("%27subid%27") {
                r#"{"files":[]}"#
            } else if u.starts_with("/drive/v3/files?") {
                r#"{"files":[{"id":"a","name":"a","mimeType":"text/plain","sha256Checksum":"2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"},{"id":"subid","name":"sub","mimeType":"application/vnd.google-apps.folder"}]}"#
            } else if first {
                first = false;
                "corrupt"
            } else {
                "hello"
            };
            req.respond(Response::from_string(body)).unwrap();
        }
    });
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("local");
    fs::create_dir(&root).unwrap();
    let state = temp.path().join("state");
    let cmd = || {
        let mut c = Command::new(env!("CARGO_BIN_EXE_synced-drive"));
        c.env("SYNCED_DRIVE_TEST_SERVER", &url)
            .arg("--root")
            .arg(&root)
            .arg("--state-dir")
            .arg(&state);
        c
    };
    assert!(!cmd().arg("once").output().unwrap().status.success());
    assert!(!root.join("a").exists());
    assert!(root.join("sub").is_dir());
    let mut child = cmd()
        .args(["watch", "--interval", "1"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let until = Instant::now() + Duration::from_secs(4);
    while !root.join("a").exists() && Instant::now() < until {
        thread::sleep(Duration::from_millis(30));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(fs::read(root.join("a")).unwrap(), b"hello");
}
