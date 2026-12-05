//! Installed-application OAuth with PKCE and a one-use loopback redirect.
//! Reece Kalmar
//! Last modified: December 4 2026
use super::{Result, save};
use anyhow::{Context, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::{Url, blocking::Client};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::Path,
    time::Duration,
};
/// Private refresh credentials, bound to the issuer that created them.
#[derive(Serialize, Deserialize)]
struct Credentials {
    /// Token endpoint (never accept a different issuer).
    issuer: String,
    /// Desktop OAuth application ID.
    client_id: String,
    /// Desktop app secret, if supplied.
    client_secret: String,
    /// Offline grant.
    refresh_token: String,
}
/// Generate a fresh CSRF nonce or PKCE verifier from the system RNG.
fn nonce() -> Result<String> {
    let mut b = [0u8; 32];
    File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(URL_SAFE_NO_PAD.encode(b))
}
/// Complete interactive OAuth, printing only the authorization URL to stdout.
pub(super) fn login(
    http: &Client,
    state: &Path,
    issuer: &str,
    auth: &str,
    fixture: bool,
) -> Result<()> {
    let (id_var, secret_var, token_file) = if fixture {
        (
            "SYNCED_DRIVE_TEST_CLIENT_ID",
            "SYNCED_DRIVE_TEST_CLIENT_SECRET",
            "test-oauth.json",
        )
    } else {
        (
            "SYNCED_DRIVE_CLIENT_ID",
            "SYNCED_DRIVE_CLIENT_SECRET",
            "oauth.json",
        )
    };
    let id =
        env::var(id_var).with_context(|| format!("set {id_var} for a desktop OAuth client"))?;
    let secret = env::var(secret_var).unwrap_or_default();
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let cb = format!("http://127.0.0.1:{}/", listener.local_addr()?.port());
    let verifier = nonce()?;
    let csrf = nonce()?;
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let mut url = Url::parse(auth)?;
    url.query_pairs_mut().extend_pairs([
        ("client_id", id.as_str()),
        ("redirect_uri", &cb),
        ("response_type", "code"),
        ("scope", "https://www.googleapis.com/auth/drive"),
        ("access_type", "offline"),
        ("prompt", "consent"),
        ("state", &csrf),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
    ]);
    println!("{url}");
    std::io::stdout().flush()?;
    let (mut sock, _) = listener.accept()?;
    sock.set_read_timeout(Some(Duration::from_secs(15)))?;
    let mut first = String::new();
    BufReader::new((&sock).take(8192)).read_line(&mut first)?;
    let mut fields = first.split_whitespace();
    ensure!(fields.next() == Some("GET"), "invalid redirect");
    let target = fields
        .next()
        .filter(|s| s.starts_with("/?"))
        .context("invalid callback target")?;
    let redirect = Url::parse(&cb)?.join(target)?;
    let mut params = redirect.query_pairs();
    ensure!(
        params.clone().any(|(k, v)| k == "state" && v == csrf),
        "OAuth state mismatch"
    );
    let code = params
        .find(|(k, _)| k == "code")
        .context("no authorization code")?
        .1;
    sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 26\r\nConnection: close\r\n\r\nReturn to the sync client.")?;
    let mut form = vec![
        ("client_id", id.as_str()),
        ("grant_type", "authorization_code"),
        ("code", code.as_ref()),
        ("redirect_uri", &cb),
        ("code_verifier", &verifier),
    ];
    if !secret.is_empty() {
        form.push(("client_secret", &secret));
    }
    let value: serde_json::Value = http
        .post(issuer)
        .form(&form)
        .send()?
        .error_for_status()?
        .json()?;
    let refresh_token = value["refresh_token"]
        .as_str()
        .context("no refresh token issued")?
        .to_string();
    save(
        &state.join(token_file),
        &Credentials {
            issuer: issuer.into(),
            client_id: id,
            client_secret: secret,
            refresh_token,
        },
    )
}
/// Obtain a new short-lived access token without changing disk state.
pub(super) fn refresh(http: &Client, state: &Path, issuer: &str) -> Result<String> {
    let c: Credentials = serde_json::from_reader(
        File::open(state.join("oauth.json"))
            .context("run auth first, or supply SYNCED_DRIVE_ACCESS_TOKEN")?,
    )?;
    ensure!(c.issuer == issuer, "credential issuer mismatch");
    let mut form = vec![
        ("grant_type", "refresh_token"),
        ("client_id", &c.client_id),
        ("refresh_token", &c.refresh_token),
    ];
    if !c.client_secret.is_empty() {
        form.push(("client_secret", &c.client_secret));
    }
    let v: serde_json::Value = http
        .post(issuer)
        .form(&form)
        .send()?
        .error_for_status()?
        .json()?;
    Ok(v["access_token"]
        .as_str()
        .context("no access token issued")?
        .into())
}
