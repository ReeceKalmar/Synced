//! Journal immutable sibling uploads without adopting them as canonical revisions.
//! Reece Kalmar
//! Last modified: December 4 2026
use super::{FIELDS, Remote, Sync, hash};
use anyhow::{Context, Result, ensure};
use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};

/// The reserved ID is never replaced, even after an ambiguous create outcome.
#[derive(Deserialize, Serialize)]
pub(super) struct Intent {
    pub(super) id: String,
    canonical: String,
    parent: String,
    source: String,
    baseline: String,
    digest: String,
    verified: bool,
}
impl Intent {
    fn name(&self) -> String {
        format!(".synced-drive-conflict-{}", self.id)
    }
    fn matches(&self, r: &Remote) -> bool {
        r.id == self.id
            && r.name == self.name()
            && !r.mime_type.starts_with("application/vnd.google-apps.")
            && r.sha256_checksum.as_ref() == Some(&self.digest)
    }
    fn verify(&self, r: &Remote) -> Result<()> {
        ensure!(
            self.matches(r)
                && r.trashed == Some(false)
                && r.parents
                    .as_ref()
                    .is_some_and(|p| p.as_slice() == [self.parent.as_str()]),
            "sibling {} differs, moved or trashed; inspect manually",
            self.id
        );
        Ok(())
    }
}
impl Sync {
    /// Exclude only our precisely recognized sibling; unknown reserved names remain conflicts.
    pub(super) fn known_conflict_sibling(
        &self,
        name: &str,
        parent: &str,
        rs: Option<&Vec<Remote>>,
    ) -> bool {
        let Some(id) = name.strip_prefix(".synced-drive-conflict-") else {
            return false;
        };
        rs.is_some_and(|rs| {
            rs.len() == 1
                && self
                    .db
                    .conflict_copies
                    .values()
                    .any(|op| op.id == id && op.parent == parent && op.matches(&rs[0]))
        })
    }
    fn copy_metadata(&self, id: &str) -> Result<Option<Remote>> {
        let req = self
            .req(Method::GET, &format!("/drive/v3/files/{id}"))
            .query(&[("fields", FIELDS)]);
        match self.pace.send(req, true) {
            Ok(resp) => Ok(Some(resp.json()?)),
            Err(e)
                if e.downcast_ref::<reqwest::Error>().and_then(|e| e.status())
                    == Some(StatusCode::NOT_FOUND) =>
            {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }
    /// Bytes are an in-memory snapshot. Never address a write to the source or rebind its baseline.
    pub(super) fn conflict_copy(
        &mut self,
        key: &str,
        parent: &str,
        r: &Remote,
        b: &[u8],
    ) -> Result<()> {
        let digest = hash(b);
        let baseline = self.db.files[key].digest.clone();
        let op = hash(&serde_json::to_vec(&(
            &self.db.remote,
            parent,
            key,
            &r.id,
            &baseline,
            &digest,
        ))?);
        if self.dry {
            self.issue(
                key,
                "would preserve local edit as immutable Drive sibling; canonical unchanged",
            );
            return Ok(());
        }
        let now = self
            .copy_metadata(&r.id)?
            .context("canonical file no longer accessible")?;
        ensure!(
            now.id == r.id
                && now.name == r.name
                && now.mime_type == r.mime_type
                && now.trashed == Some(false)
                && now
                    .parents
                    .as_ref()
                    .is_some_and(|p| p.as_slice() == [parent]),
            "canonical file moved, trashed or changed type"
        );
        if !self.db.conflict_copies.contains_key(&op) {
            let id = self.generate_id()?;
            ensure!(
                id != r.id
                    && !self.db.conflict_copies.values().any(|v| v.id == id)
                    && !self.db.files.values().any(|v| v.id == id)
                    && !self.db.pending.values().any(|v| v == &id),
                "reserved ID already in use"
            );
            self.db.conflict_copies.insert(
                op.clone(),
                Intent {
                    id,
                    canonical: r.id.clone(),
                    source: key.into(),
                    parent: parent.into(),
                    digest,
                    baseline,
                    verified: false,
                },
            );
        }
        // Persist even when the previous save failed but the watch process kept its memory.
        self.save()?;
        let intent = &self.db.conflict_copies[&op];
        let id = &intent.id;
        let name = intent.name();
        if let Some(copy) = self.copy_metadata(id)? {
            intent.verify(&copy)?;
        } else {
            ensure!(
                !intent.verified,
                "verified sibling {id} missing; refusing to recreate"
            );
            let boundary = format!("sync-{}", intent.digest);
            let md = serde_json::json!({"id":id,"parents":[parent],"name":name});
            let mut body=format!("--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{md}\r\n--{boundary}\r\nContent-Type: application/octet-stream\r\n\r\n").into_bytes();
            body.extend_from_slice(b);
            body.extend(format!("\r\n--{boundary}--\r\n").bytes());
            let req = self
                .req(Method::POST, "/upload/drive/v3/files")
                .query(&[("uploadType", "multipart"), ("fields", FIELDS)])
                .header(
                    "Content-Type",
                    format!("multipart/related; boundary={boundary}"),
                )
                .body(body);
            let copy = match self.pace.send(req, false) {
                Ok(resp) => resp.json()?,
                Err(e)
                    if e.downcast_ref::<reqwest::Error>().and_then(|e| e.status())
                        == Some(StatusCode::CONFLICT) =>
                {
                    self.copy_metadata(id)?
                        .context("reserved ID conflict; inspect manually")?
                }
                Err(e) => return Err(e),
            };
            intent.verify(&copy)?;
        }
        if !intent.verified {
            self.db.conflict_copies.get_mut(&op).unwrap().verified = true;
            self.save()?;
        }
        self.issue(key,&format!("local edit preserved as Drive sibling {name:?}; canonical ID {:?} not overwritten; resolve manually",r.id));
        Ok(())
    }
}
