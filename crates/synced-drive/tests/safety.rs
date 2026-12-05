//! Verify pagination, collisions, and conditional-update failures at the CLI boundary.
//! Reece Kalmar
//! Last modified: December 4 2026
use std::{
    fs,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};
use tiny_http::{Header, Response, Server};
/// A duplicate on a subsequent page must prevent adoption or upload.
#[test]
fn paged_duplicate() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("root");
    fs::create_dir(&root).unwrap();
    let state = d.path().join("state");
    let server = Server::http("127.0.0.1:0").unwrap();
    let host = format!("http://{}", server.server_addr());
    let second = Arc::new(AtomicBool::new(false));
    let seen = second.clone();
    thread::spawn(move || {
        for q in server.incoming_requests() {
            let u = q.url();
            let body = if u.starts_with("/drive/v3/files/root?") {
                r#"{"id":"root","name":"My Drive","mimeType":"application/vnd.google-apps.folder","trashed":false}"#
            } else if u.starts_with("/drive/v3/about?") {
                r#"{"user":{"permissionId":"tester"}}"#
            } else if u.contains("pageToken=next") {
                seen.store(true, Ordering::Release);
                r#"{"files":[{"id":"two","name":"dup","mimeType":"text/plain"}]}"#
            } else {
                r#"{"nextPageToken":"next","files":[{"id":"one","name":"dup","mimeType":"text/plain"}]}"#
            };
            q.respond(Response::from_string(body)).unwrap();
        }
    });
    let out = Command::new(env!("CARGO_BIN_EXE_synced-drive"))
        .env("SYNCED_DRIVE_TEST_SERVER", host)
        .arg("--root")
        .arg(&root)
        .arg("--state-dir")
        .arg(&state)
        .arg("once")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(second.load(Ordering::Acquire));
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("duplicate remote name")
    );
    assert_eq!(fs::read_dir(root).unwrap().count(), 0);
}
/// Adopt identical bytes, then reject a stale PATCH and retain a durable retry record.
#[test]
fn verified_conditional_fixture_rejects_stale_update() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("root");
    fs::create_dir(&root).unwrap();
    let state = d.path().join("state");
    fs::write(root.join("file"), "hello").unwrap();
    let server = Server::http("127.0.0.1:0").unwrap();
    let host = format!("http://{}", server.server_addr());
    thread::spawn(move || {
        for req in server.incoming_requests() {
            let u = req.url();
            let meta = r#"{"id":"id","parents":["root"],"trashed":false,"name":"file","mimeType":"text/plain","sha256Checksum":"2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"}"#;
            let resp = if u.starts_with("/drive/v3/files/root?") {
                Response::from_string(
                    r#"{"id":"root","name":"My Drive","mimeType":"application/vnd.google-apps.folder","trashed":false}"#,
                )
            } else if u.starts_with("/drive/v3/about?") {
                Response::from_string(r#"{"user":{"permissionId":"tester"}}"#)
            } else if u.starts_with("/drive/v3/files?") {
                Response::from_string(format!("{{\"files\":[{meta}]}}"))
            } else if u.starts_with("/drive/v3/files/id?") {
                let mut resp = Response::from_string(meta);
                resp.add_header(Header::from_bytes("ETag", "\"r1\"").unwrap());
                resp
            } else {
                assert_eq!(req.method(), &tiny_http::Method::Patch);
                assert!(
                    req.headers()
                        .iter()
                        .any(|h| h.field.equiv("If-Match") && h.value.as_str() == "\"r1\"")
                );
                Response::from_string("").with_status_code(412)
            };
            req.respond(resp).unwrap();
        }
    });
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_synced-drive"))
            .env("SYNCED_DRIVE_TEST_SERVER", &host)
            .env("SYNCED_DRIVE_TEST_VERIFIED_IF_MATCH", "1")
            .arg("--root")
            .arg(&root)
            .arg("--state-dir")
            .arg(&state)
            .arg("once")
            .output()
            .unwrap()
    };
    assert!(run().status.success());
    fs::write(root.join("file"), "new").unwrap();
    assert!(!run().status.success());
    let db: serde_json::Value =
        serde_json::from_slice(&fs::read(state.join("ledger.json")).unwrap()).unwrap();
    assert_eq!(db["retries"]["file"]["attempts"], 1);
    assert_eq!(
        db["files"]["file"]["digest"],
        "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
    );
    assert_eq!(fs::read(root.join("file")).unwrap(), b"new");
}
