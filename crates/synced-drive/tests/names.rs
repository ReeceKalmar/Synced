//! Reject ambiguous local names even on a case-sensitive filesystem.
//! Reece Kalmar
//! Last modified: December 4 2026
use std::{fs, process::Command, thread};
use tiny_http::{Response, Server};
/// Preview must flag case collisions instead of proposing two uploads.
#[test]
fn case_collision() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("root");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("A"), "1").unwrap();
    fs::write(root.join("a"), "2").unwrap();
    let server = Server::http("127.0.0.1:0").unwrap();
    let host = format!("http://{}", server.server_addr());
    thread::spawn(move || {
        for req in server.incoming_requests() {
            let body = if req.url().starts_with("/drive/v3/files/root?") {
                r#"{"id":"root","name":"root","mimeType":"application/vnd.google-apps.folder","trashed":false}"#
            } else if req.url().starts_with("/drive/v3/about?") {
                r#"{"user":{"permissionId":"tester"}}"#
            } else {
                r#"{"files":[]}"#
            };
            req.respond(Response::from_string(body)).unwrap();
        }
    });
    let out = Command::new(env!("CARGO_BIN_EXE_synced-drive"))
        .env("SYNCED_DRIVE_TEST_SERVER", host)
        .arg("--root")
        .arg(root)
        .args(["once", "--dry-run"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("case collision")
    );
}
