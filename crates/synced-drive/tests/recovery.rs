//! Exercise interrupted replacements and Drive throttling.
//! Reece Kalmar
//! Last modified: December 4 2026
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, os::unix::fs::MetadataExt, process::Command, thread};
use tiny_http::{Response, Server};

/// Replay the gap between moving a verified baseline and installing its successor.
#[test]
fn restores_interrupted_replacement_before_replanning() {
    let server = Server::http("127.0.0.1:0").unwrap();
    let host = format!("http://{}", server.server_addr());
    let old = format!("{:x}", Sha256::digest(b"old"));
    let new = format!("{:x}", Sha256::digest(b"new"));
    let checksum = new.clone();
    thread::spawn(move || {
        for req in server.incoming_requests() {
            let body = if req.url().contains("/about?") {
                json!({"user":{"permissionId":"user"}}).to_string()
            } else if req.url().contains("/root?") {
                json!({"id":"root","name":"root","mimeType":"application/vnd.google-apps.folder","trashed":false}).to_string()
            } else if req.url().contains("alt=media") {
                "new".into()
            } else {
                json!({"files":[{"id":"one","name":"note","mimeType":"text/plain","sha256Checksum":checksum}]}).to_string()
            };
            req.respond(Response::from_string(body)).unwrap();
        }
    });
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("root");
    let state = temp.path().join("state");
    let backup = dir.join(".synced-drive-backup-example");
    fs::create_dir_all(&backup).unwrap();
    fs::create_dir(&state).unwrap();
    fs::write(backup.join("note"), "old").unwrap();
    let ledger = state.join("ledger.json");
    let meta = dir.metadata().unwrap();
    fs::write(&ledger,json!({"root":dir,"root_dev":meta.dev(),"root_ino":meta.ino(),"remote":format!("{host}/root"),"account":"user","files":{"note":{"id":"one","digest":old}},"pending":{},"replacements":{"note":{"backup":".synced-drive-backup-example","id":"one","before":old,"after":new}}}).to_string()).unwrap();
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_synced-drive"))
            .env("SYNCED_DRIVE_TEST_SERVER", &host)
            .arg("--root")
            .arg(&dir)
            .arg("--state-dir")
            .arg(&state)
            .arg("once")
            .output()
            .unwrap()
    };
    // A concurrent writer owns the visible path; neither file may be overwritten.
    fs::write(dir.join("note"), "independent edit").unwrap();
    let unchanged = fs::read(&ledger).unwrap();
    assert!(!run().status.success());
    assert_eq!(fs::read(dir.join("note")).unwrap(), b"independent edit");
    assert_eq!(fs::read(backup.join("note")).unwrap(), b"old");
    fs::remove_file(dir.join("note")).unwrap();
    // Reject an untrusted backup before trying to restore the public name.
    fs::write(backup.join("note"), "unexpected").unwrap();
    assert!(!run().status.success());
    assert!(!dir.join("note").exists());
    fs::write(backup.join("note"), "old").unwrap();
    fs::write(&ledger, unchanged).unwrap();
    let output = run();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::read(dir.join("note")).unwrap(), b"new");
    assert_eq!(fs::read(backup.join("note")).unwrap(), b"old");
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(ledger).unwrap()).unwrap()["replacements"],
        json!({})
    );
    assert!(run().status.success());
}

/// Retry throttled reads without replaying a mutating request.
#[test]
fn rate_limited_read_recovers_in_one_pass() {
    let server = Server::http("127.0.0.1:0").unwrap();
    let host = format!("http://{}", server.server_addr());
    thread::spawn(move || {
        for (index, req) in server.incoming_requests().enumerate() {
            let response = if index == 0 {
                Response::from_string("")
                    .with_status_code(429)
                    .with_header(tiny_http::Header::from_bytes("Retry-After", "0").unwrap())
            } else {
                let body = if req.url().contains("/about?") {
                    json!({"user":{"permissionId":"user"}})
                } else if req.url().contains("/root?") {
                    json!({"id":"root","name":"root","mimeType":"application/vnd.google-apps.folder","trashed":false})
                } else {
                    json!({"files":[]})
                };
                Response::from_string(body.to_string())
            };
            req.respond(response).unwrap();
        }
    });
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    fs::create_dir(&root).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_synced-drive"))
        .env("SYNCED_DRIVE_TEST_SERVER", host)
        .arg("--root")
        .arg(root)
        .arg("--state-dir")
        .arg(temp.path().join("state"))
        .arg("once")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
