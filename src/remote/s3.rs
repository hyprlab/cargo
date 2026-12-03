//! Amazon S3 and the services that speak its API (MinIO, Backblaze B2,
//! Wasabi, DigitalOcean Spaces, Cloudflare R2).
//!
//! S3 has buckets of objects, not folders, so the pane's paths are mapped
//! onto it: "/" lists the buckets, and "/bucket/a/b" is the bucket plus
//! the key prefix "a/b/", listed with "/" as the delimiter so the keys
//! below it fold into folders. A folder made in the app is an empty
//! object named "a/b/" (the convention the AWS console uses), which keeps
//! an empty folder visible; a folder that holds files exists whether or
//! not it has one.
//!
//! The HTTP side (addressing, signing, region discovery, errors) is in
//! `s3/client.rs`, uploads in `s3/upload.rs`, response parsing in
//! `s3/xml.rs`, and Signature Version 4 itself in `s3_sign.rs`.

mod client;
#[cfg(test)]
mod live_tests;
mod upload;
mod xml;

use std::sync::Arc;

use async_trait::async_trait;
use reqwest::{Method, StatusCode};
use tokio::io::AsyncWriteExt;

use self::client::{failure, transport, Call, Client, Outcome};
use super::s3_sign::{self, Credentials};
use super::{AnyRead, AnyWrite, Backend, Caps, ConnectSpec, Console, Entry, Error, ErrorKind, Progress, Prompter, Result};
use crate::i18n::{i18n, i18n_f};

pub struct S3Backend {
    c: Client,
    home: String,
}

/// A pane path as a bucket and a key: "/" is (None, ""), "/b" is
/// (Some("b"), ""), "/b/x/y" is (Some("b"), "x/y").
fn split(path: &str) -> (Option<String>, String) {
    let normal = super::path::normalize(path);
    let rest = normal.trim_start_matches('/');
    if rest.is_empty() {
        return (None, String::new());
    }
    match rest.split_once('/') {
        Some((bucket, key)) => (Some(bucket.to_string()), key.to_string()),
        None => (Some(rest.to_string()), String::new()),
    }
}

/// A byte count for the console, in the decimal units GNOME shows.
pub(crate) fn human_size(n: u64) -> String {
    const UNITS: [&str; 5] = ["kB", "MB", "GB", "TB", "PB"];
    if n < 1000 {
        return format!("{n} B");
    }
    let mut v = n as f64;
    let mut unit = "B";
    for u in UNITS {
        if v < 1000.0 {
            break;
        }
        v /= 1000.0;
        unit = u;
    }
    format!("{v:.1} {unit}")
}

fn folder(name: &str, modified: Option<i64>) -> Entry {
    Entry {
        name: name.to_string(),
        is_dir: true,
        modified,
        ..Entry::default()
    }
}

fn exists() -> Error {
    Error::protocol(i18n("An item with that name already exists."))
}

fn needs_object(path: &str) -> Error {
    Error::unsupported(i18n_f(
        "“{path}” is not a file inside a bucket.",
        &[("path", path)],
    ))
}

impl S3Backend {
    pub async fn connect(spec: &ConnectSpec, console: Console, prompter: Arc<dyn Prompter>) -> Result<Self> {
        let endpoint = client::parse_endpoint(&spec.host, spec.port)?;
        if !endpoint.https {
            console.info(i18n("Using plain HTTP: requests and files are not encrypted"));
        }
        let creds = if spec.user.trim().is_empty() {
            console.info(i18n("No access key given; only public buckets can be read"));
            None
        } else {
            let secret = match spec.secret.clone().filter(|s| !s.is_empty()) {
                Some(s) => s,
                None => prompter
                    .ask_secret(&spec.host, &i18n("Secret access key"))
                    .await
                    .ok_or_else(|| Error::auth(i18n("No secret access key was given.")))?,
            };
            Some(Credentials {
                access_key: spec.user.trim().to_string(),
                secret_key: secret,
            })
        };
        let region = match spec.region.trim() {
            "" => client::region_from_host(&endpoint.host).unwrap_or_else(|| "us-east-1".into()),
            r => r.to_string(),
        };
        console.info(i18n_f("Signing for region {region}", &[("region", &region)]));
        let mut c = Client::new(
            endpoint,
            spec.path_style,
            creds,
            region,
            spec.verify_tls,
            spec.timeout(),
            console.clone(),
            prompter,
        )?;

        // ListBuckets proves the endpoint answers, the certificate is
        // trusted and the keys are right. A key limited to one bucket may
        // not list them, which is fine: the bucket can still be opened by
        // its path.
        let mut call = Call::new(Method::GET, None, "");
        match c.execute(&mut call).await? {
            Outcome::Ok(resp) => {
                let _ = resp.bytes().await;
            }
            Outcome::Failed { status, error } => {
                let e = failure(status, error.as_ref());
                if e.kind == ErrorKind::Auth {
                    return Err(e);
                }
                console.info(i18n_f(
                    "The buckets could not be listed ({error}); a bucket can still be opened by its path",
                    &[("error", &e.message)],
                ));
            }
        }

        // A site can start inside a bucket (its path field), for keys that
        // see only that bucket.
        let home = match spec.base_path.trim() {
            "" => "/".to_string(),
            p => super::path::normalize(p),
        };
        Ok(S3Backend { c, home })
    }

    async fn list_buckets(&mut self) -> Result<Vec<Entry>> {
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let mut call = Call::new(Method::GET, None, "");
            if let Some(t) = &token {
                call = call.query("continuation-token", t);
            }
            let text = self.c.send_text(call).await?;
            let (buckets, next) = xml::parse_buckets(&text)
                .ok_or_else(|| Error::protocol(i18n("The server's bucket list could not be read.")))?;
            out.extend(buckets.into_iter().map(|b| folder(&b.name, b.created)));
            match next {
                Some(t) if token.as_deref() != Some(t.as_str()) => token = Some(t),
                _ => return Ok(out),
            }
        }
    }

    /// One ListObjectsV2 page of the keys under `prefix`; with `delimit`,
    /// keys below the next "/" fold into common prefixes.
    async fn list_page(
        &mut self,
        bucket: &str,
        prefix: &str,
        delimit: bool,
        max_keys: Option<u32>,
        token: Option<&str>,
    ) -> Result<xml::ObjectPage> {
        let mut call = Call::new(Method::GET, Some(bucket), "")
            .query("list-type", "2")
            .query("prefix", prefix)
            .query("encoding-type", "url");
        if delimit {
            call = call.query("delimiter", "/");
        }
        if let Some(n) = max_keys {
            call = call.query("max-keys", &n.to_string());
        }
        if let Some(t) = token {
            call = call.query("continuation-token", t);
        }
        let text = self.c.send_text(call).await?;
        xml::parse_objects(&text).ok_or_else(|| Error::protocol(i18n("The server's listing could not be read.")))
    }

    /// Every key under `prefix`, however many pages that takes.
    async fn all_keys(&mut self, bucket: &str, prefix: &str) -> Result<Vec<xml::Object>> {
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let page = self.list_page(bucket, prefix, false, None, token.as_deref()).await?;
            out.extend(page.objects);
            match page.next_token {
                Some(t) => token = Some(t),
                None => return Ok(out),
            }
        }
    }

    /// Whether anything is stored under `prefix` (which ends in "/").
    async fn has_children(&mut self, bucket: &str, prefix: &str) -> Result<bool> {
        let page = self.list_page(bucket, prefix, true, Some(1), None).await?;
        Ok(!page.objects.is_empty() || !page.prefixes.is_empty())
    }

    async fn head_object(&mut self, bucket: &str, key: &str) -> Result<Option<Entry>> {
        let mut call = Call::new(Method::HEAD, Some(bucket), key);
        match self.c.execute(&mut call).await? {
            Outcome::Ok(resp) => {
                let h = resp.headers();
                let size = h
                    .get("content-length")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.trim().parse().ok());
                let modified = h
                    .get("last-modified")
                    .and_then(|v| v.to_str().ok())
                    .and_then(xml::parse_http_date);
                Ok(Some(Entry {
                    name: super::path::name(key).to_string(),
                    size,
                    modified,
                    ..Entry::default()
                }))
            }
            Outcome::Failed { status, .. } if status == StatusCode::NOT_FOUND => Ok(None),
            Outcome::Failed { status, error } => Err(failure(status, error.as_ref())),
        }
    }

    async fn copy_object(&mut self, from_bucket: &str, from_key: &str, to_bucket: &str, to_key: &str) -> Result<()> {
        let source = s3_sign::encode_path(&format!("{from_bucket}/{from_key}"));
        let call = Call::new(Method::PUT, Some(to_bucket), to_key)
            .header("x-amz-copy-source", &source)
            .label(format!(
                "CopyObject {source} → {}",
                s3_sign::encode_path(&format!("{to_bucket}/{to_key}"))
            ));
        self.c.send_text(call).await.map(|_| ())
    }

    async fn delete_object(&mut self, bucket: &str, key: &str) -> Result<()> {
        let resp = self.c.send(Call::new(Method::DELETE, Some(bucket), key)).await?;
        let _ = resp.bytes().await;
        Ok(())
    }
}

#[async_trait]
impl Backend for S3Backend {
    fn caps(&self) -> Caps {
        Caps {
            chmod: false,
            set_mtime: false,
            resume_download: true,
            resume_upload: false,
            real_folders: false,
        }
    }

    async fn home(&mut self) -> Result<String> {
        Ok(self.home.clone())
    }

    async fn list(&mut self, path: &str) -> Result<Vec<Entry>> {
        let (bucket, key) = split(path);
        let Some(bucket) = bucket else {
            return self.list_buckets().await;
        };
        let prefix = if key.is_empty() { String::new() } else { format!("{key}/") };
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let page = self.list_page(&bucket, &prefix, true, None, token.as_deref()).await?;
            for p in page.prefixes {
                let name = p.strip_prefix(prefix.as_str()).unwrap_or(&p).trim_end_matches('/');
                // A key with doubled slashes ("a//b") makes a prefix with
                // an empty name; there is nothing to show for it.
                if !name.is_empty() {
                    out.push(folder(name, None));
                }
            }
            for o in page.objects {
                let name = o.key.strip_prefix(prefix.as_str()).unwrap_or(&o.key);
                // The folder's own marker object ("a/b/") is the folder,
                // not something in it.
                if name.is_empty() {
                    continue;
                }
                out.push(Entry {
                    name: name.to_string(),
                    size: Some(o.size),
                    modified: o.modified,
                    ..Entry::default()
                });
            }
            match page.next_token {
                Some(t) => token = Some(t),
                None => return Ok(out),
            }
        }
    }

    async fn stat(&mut self, path: &str) -> Result<Option<Entry>> {
        let (bucket, key) = split(path);
        let Some(bucket) = bucket else {
            return Ok(Some(folder("/", None)));
        };
        if key.is_empty() {
            let mut call = Call::new(Method::HEAD, Some(&bucket), "");
            return match self.c.execute(&mut call).await? {
                Outcome::Ok(_) => Ok(Some(folder(&bucket, None))),
                Outcome::Failed { status, .. } if status == StatusCode::NOT_FOUND => Ok(None),
                Outcome::Failed { status, error } => Err(failure(status, error.as_ref())),
            };
        }
        // S3 answers 403 rather than 404 for a missing key when the key
        // may not list the bucket, so a refusal is checked as a folder too
        // before it is reported.
        let refused = match self.head_object(&bucket, &key).await {
            Ok(Some(e)) => return Ok(Some(e)),
            Ok(None) => None,
            Err(e) if e.kind == ErrorKind::Permission => Some(e),
            Err(e) => return Err(e),
        };
        if self.has_children(&bucket, &format!("{key}/")).await? {
            return Ok(Some(folder(super::path::name(&key), None)));
        }
        match refused {
            Some(e) => Err(e),
            None => Ok(None),
        }
    }

    async fn mkdir(&mut self, path: &str) -> Result<()> {
        let (bucket, key) = split(path);
        let Some(bucket) = bucket else {
            return Err(exists());
        };
        if key.is_empty() {
            let region = self.c.region.clone();
            let mut call = Call::new(Method::PUT, Some(&bucket), "");
            // us-east-1 is the default and must not be named; R2's "auto"
            // is not a location either.
            if region != "us-east-1" && region != "auto" {
                call = call.body(xml::create_bucket_body(&region).into_bytes());
            }
            let resp = self.c.send(call).await?;
            let _ = resp.bytes().await;
            self.c.set_place(&bucket, &region);
            return Ok(());
        }
        let resp = self
            .c
            .send(Call::new(Method::PUT, Some(&bucket), &format!("{key}/")))
            .await?;
        let _ = resp.bytes().await;
        Ok(())
    }

    async fn remove_file(&mut self, path: &str) -> Result<()> {
        let (bucket, key) = split(path);
        match bucket {
            Some(b) if !key.is_empty() => self.delete_object(&b, &key).await,
            _ => Err(needs_object(path)),
        }
    }

    async fn remove_dir(&mut self, path: &str) -> Result<()> {
        let (bucket, key) = split(path);
        let Some(bucket) = bucket else {
            return Err(Error::new(ErrorKind::Permission, i18n("The top level cannot be removed.")));
        };
        if key.is_empty() {
            let resp = self.c.send(Call::new(Method::DELETE, Some(&bucket), "")).await?;
            let _ = resp.bytes().await;
            return Ok(());
        }
        // Deleting only the marker of a folder that still holds files
        // would leave it in place, so say so instead, as a file system
        // would.
        let prefix = format!("{key}/");
        let page = self.list_page(&bucket, &prefix, true, Some(2), None).await?;
        if !page.prefixes.is_empty() || page.objects.iter().any(|o| o.key != prefix) {
            return Err(Error::protocol(i18n("The folder is not empty.")));
        }
        // S3 answers a delete of a missing key with success, so a folder
        // without a marker needs no special case.
        self.delete_object(&bucket, &prefix).await
    }

    async fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        let (fb, fk) = split(from);
        let (tb, tk) = split(to);
        let (Some(fb), Some(tb)) = (fb, tb) else {
            return Err(needs_object(from));
        };
        if fk.is_empty() || tk.is_empty() {
            return Err(Error::unsupported(i18n("Buckets cannot be renamed.")));
        }
        if fb == tb && fk == tk {
            return Ok(());
        }
        if fb == tb && tk.starts_with(&format!("{fk}/")) {
            return Err(Error::protocol(i18n("A folder cannot be moved into itself.")));
        }
        if self.stat(to).await?.is_some() {
            return Err(exists());
        }
        // A file: copy it, then delete the original. (CopyObject takes
        // objects up to 5 GB; a larger one is refused by the server.)
        if self.head_object(&fb, &fk).await?.is_some() {
            self.copy_object(&fb, &fk, &tb, &tk).await?;
            return self.delete_object(&fb, &fk).await;
        }
        // A folder is every key under its prefix. All are copied before
        // any is deleted, so a failure part way leaves the original whole.
        let from_prefix = format!("{fk}/");
        let to_prefix = format!("{tk}/");
        let keys = self.all_keys(&fb, &from_prefix).await?;
        if keys.is_empty() {
            return Err(Error::not_found(i18n("No such file or folder.")));
        }
        self.c.console.info(i18n_f(
            "Moving {n} objects one by one, as S3 cannot rename",
            &[("n", &keys.len().to_string())],
        ));
        for o in &keys {
            let rest = &o.key[from_prefix.len()..];
            self.copy_object(&fb, &o.key, &tb, &format!("{to_prefix}{rest}")).await?;
        }
        for o in &keys {
            self.delete_object(&fb, &o.key).await?;
        }
        Ok(())
    }

    async fn download(&mut self, path: &str, offset: u64, out: AnyWrite<'_>, progress: &Progress) -> Result<()> {
        let (bucket, key) = split(path);
        let Some(bucket) = bucket.filter(|_| !key.is_empty()) else {
            return Err(needs_object(path));
        };
        let mut call = Call::new(Method::GET, Some(&bucket), &key);
        if offset > 0 {
            call = call.header("range", &format!("bytes={offset}-")).label(format!(
                "GET {} (Range: bytes={offset}-)",
                s3_sign::encode_path(&format!("{bucket}/{key}"))
            ));
        }
        let mut resp = match self.c.execute(&mut call).await? {
            Outcome::Ok(r) => r,
            // Resuming a file that is already whole asks for a range past
            // its end.
            Outcome::Failed { status, .. } if offset > 0 && status == StatusCode::RANGE_NOT_SATISFIABLE => {
                return Ok(());
            }
            Outcome::Failed { status, error } => return Err(failure(status, error.as_ref())),
        };
        // A server that ignores Range sends the whole object; skip what
        // is already here.
        let mut skip = if offset > 0 && resp.status() != StatusCode::PARTIAL_CONTENT {
            offset
        } else {
            0
        };
        loop {
            progress.check()?;
            let Some(chunk) = resp.chunk().await.map_err(|e| transport(&e))? else {
                break;
            };
            let mut data: &[u8] = &chunk;
            if skip > 0 {
                let n = skip.min(data.len() as u64) as usize;
                data = &data[n..];
                skip -= n as u64;
            }
            out.write_all(data).await.map_err(Error::local)?;
            progress.add(data.len() as u64);
        }
        out.flush().await.map_err(Error::local)
    }

    async fn upload(
        &mut self,
        path: &str,
        offset: u64,
        input: AnyRead<'_>,
        size: u64,
        progress: &Progress,
    ) -> Result<()> {
        if offset > 0 {
            return Err(Error::unsupported(i18n(
                "S3 cannot add to an existing object; the upload has to start over.",
            )));
        }
        let (bucket, key) = split(path);
        let Some(bucket) = bucket.filter(|_| !key.is_empty()) else {
            return Err(needs_object(path));
        };
        upload::upload(&mut self.c, &bucket, &key, input, size, progress).await
    }

    async fn disconnect(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_paths_into_bucket_and_key() {
        assert_eq!(split("/"), (None, String::new()));
        assert_eq!(split("/b"), (Some("b".into()), String::new()));
        assert_eq!(split("/b/"), (Some("b".into()), String::new()));
        assert_eq!(split("/b/a/c d"), (Some("b".into()), "a/c d".into()));
    }

    #[test]
    fn writes_sizes_for_the_console() {
        assert_eq!(human_size(12), "12 B");
        assert_eq!(human_size(12_300_000), "12.3 MB");
        assert_eq!(human_size(16 * 1024 * 1024), "16.8 MB");
    }
}
