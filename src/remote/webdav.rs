//! WebDAV, over HTTP or HTTPS.
//!
//! A WebDAV site is a folder on a web server: the site's base path
//! ("/remote.php/dav/files/me") is put in front of every path the panes
//! use, each segment percent-encoded. Listings are PROPFIND requests read
//! by [`super::webdav_xml`]; the rest maps onto one HTTP method each (MKCOL,
//! DELETE, MOVE, GET, PUT).
//!
//! Credentials are only sent once the server asks for them: the first
//! request goes out bare, and its 401 says whether the server wants Basic
//! or Digest. That keeps a password from being sent in the clear to a
//! Digest-only server on plain HTTP. Redirects are followed by hand, and
//! only on the same origin, because reqwest would turn a redirected
//! PROPFIND into a GET and drop the credentials on the way.
//!
//! The HTTP side (sending, redirects, the console) is in
//! `webdav/request.rs`, signing in (Basic and Digest) in `webdav/auth.rs`,
//! refusals and failures as errors in `webdav/error.rs`, and downloads and
//! uploads in `webdav/transfer.rs`.

mod auth;
mod error;
mod request;
mod transfer;

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC};
use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::{Method, StatusCode};

use self::auth::Auth;
use self::request::{build_client, Failed, Req};
use super::tls::{self, Tls};
use super::webdav_xml;
use super::{
    path, AnyRead, AnyWrite, AuthMethod, Backend, Caps, ConnectSpec, Console, Entry, Error,
    ErrorKind, Progress, Prompter, Protocol, Result,
};
use crate::i18n::{i18n, i18n_f};

/// Everything but the unreserved characters is encoded in a path segment.
/// Leaving sub-delimiters such as `+` or `;` bare would be legal, but some
/// servers give them a meaning of their own.
const SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

pub struct WebDavBackend {
    client: reqwest::Client,
    console: Console,
    prompter: Arc<dyn Prompter>,
    host: String,
    /// "https://host:port", what every request URL starts with.
    origin: String,
    /// The decoded base path without a trailing slash, "" for the root.
    base: String,
    user: Option<String>,
    password: Option<String>,
    auth: Auth,
    timeout: Duration,
}

impl WebDavBackend {
    pub async fn connect(
        spec: &ConnectSpec,
        console: Console,
        prompter: Arc<dyn Prompter>,
    ) -> Result<Self> {
        let secure = spec.protocol() == Protocol::WebDavs;
        let anonymous = spec.auth == AuthMethod::Anonymous || spec.user.is_empty();
        let base = normalize_base(&spec.base_path);
        let host = spec.host.trim().to_string();
        if host.is_empty() {
            return Err(Error::connection(i18n("No server address was given.")));
        }
        let host_in_url = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]")
        } else {
            host.clone()
        };
        let origin = format!(
            "{}://{}:{}",
            if secure { "https" } else { "http" },
            host_in_url,
            spec.port()
        );
        loop {
            let tls = secure.then(|| Tls::for_host(&host, spec.verify_tls));
            let client = build_client(tls.as_ref(), spec.timeout())?;
            let mut me = WebDavBackend {
                client,
                console: console.clone(),
                prompter: prompter.clone(),
                host: host.clone(),
                origin: origin.clone(),
                base: base.clone(),
                user: (!anonymous).then(|| spec.user.clone()),
                password: if anonymous { None } else { spec.secret.clone() },
                auth: Auth::None,
                timeout: spec.timeout(),
            };
            match me.check_base().await {
                Ok(()) => return Ok(me),
                Err(e) => {
                    let rejected = tls.as_ref().and_then(Tls::take_rejection);
                    let Some(rejected) = rejected else {
                        return Err(e);
                    };
                    if tls::ask_to_trust(&host, &rejected, prompter.as_ref(), &console).await {
                        // The pin is saved; a new client picks it up.
                        continue;
                    }
                    return Err(Error::new(
                        ErrorKind::Untrusted,
                        i18n("The server’s certificate was not trusted."),
                    ));
                }
            }
        }
    }

    /// Check the address and the credentials with a PROPFIND of the base
    /// folder, which also proves the server speaks WebDAV there.
    async fn check_base(&mut self) -> Result<()> {
        let base = self.server_path("/");
        let res = self.propfind(&base, true, 0).await?;
        let base = path::normalize(&base);
        match res {
            Ok(responses) => {
                if let Some(r) = responses.first() {
                    if r.has_resourcetype && !r.is_collection {
                        return Err(Error::protocol(i18n_f(
                            "{path} on the server is a file, not a folder.",
                            &[("path", &base)],
                        )));
                    }
                }
                Ok(())
            }
            Err(f) => Err(match f.status {
                StatusCode::NOT_FOUND => Error::not_found(i18n_f(
                    "The folder {path} does not exist on the server.",
                    &[("path", &base)],
                )),
                StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED => {
                    Error::protocol(i18n_f(
                        "The server does not offer WebDAV at {path}.",
                        &[("path", &base)],
                    ))
                }
                _ => self.status_error(f, &base),
            }),
        }
    }

    /// The decoded path on the server for a pane path.
    fn server_path(&self, p: &str) -> String {
        let p = path::normalize(p);
        if self.base.is_empty() {
            p
        } else if p == "/" {
            format!("{}/", self.base)
        } else {
            format!("{}{}", self.base, p)
        }
    }

    /// The request target for a decoded server path, each segment encoded.
    fn target(server_path: &str, dir: bool) -> String {
        let mut out = String::new();
        for seg in server_path.split('/').filter(|s| !s.is_empty()) {
            out.push('/');
            out.extend(percent_encoding::utf8_percent_encode(seg, SEGMENT));
        }
        if out.is_empty() || dir {
            out.push('/');
        }
        out
    }

    fn url(&self, target: &str) -> String {
        format!("{}{}", self.origin, target)
    }

    /// Delete `server_path`, as a folder (with the trailing slash nginx
    /// needs) or a file.
    async fn delete(&mut self, server_path: &str, shown: &str, dir: bool) -> Result<()> {
        let res = self
            .send(Req {
                method: Method::DELETE,
                server_path,
                dir,
                headers: HeaderMap::new(),
                body: None,
                note: String::new(),
                to: None,
            })
            .await?;
        match res {
            Ok(_) => Ok(()),
            Err(f) => Err(self.status_error(f, shown)),
        }
    }

    /// MOVE one path to another, without overwriting.
    async fn move_to(
        &mut self,
        from: &str,
        to: &str,
        dir: bool,
    ) -> Result<std::result::Result<(), Failed>> {
        let destination = self.url(&Self::target(to, dir));
        let mut headers = HeaderMap::new();
        headers.insert(
            "destination",
            HeaderValue::from_str(&destination).map_err(|e| Error::protocol(e.to_string()))?,
        );
        headers.insert("overwrite", HeaderValue::from_static("F"));
        let res = self
            .send(Req {
                method: Method::from_bytes(b"MOVE").expect("a valid method"),
                server_path: from,
                dir,
                headers,
                body: None,
                note: String::new(),
                to: Some(to),
            })
            .await?;
        Ok(res.map(|_| ()))
    }
}

#[async_trait]
impl Backend for WebDavBackend {
    fn caps(&self) -> Caps {
        Caps {
            chmod: false,
            set_mtime: false,
            resume_download: true,
            resume_upload: false,
            real_folders: true,
        }
    }

    async fn home(&mut self) -> Result<String> {
        Ok("/".into())
    }

    async fn list(&mut self, p: &str) -> Result<Vec<Entry>> {
        let sp = self.server_path(p);
        let shown = path::normalize(p);
        match self.propfind(&sp, true, 1).await? {
            Ok(responses) => Ok(webdav_xml::entries(&responses, &sp)),
            Err(f) => Err(self.status_error(f, &shown)),
        }
    }

    async fn stat(&mut self, p: &str) -> Result<Option<Entry>> {
        let sp = self.server_path(p);
        let shown = path::normalize(p);
        match self.propfind(&sp, false, 0).await? {
            Ok(responses) => Ok(responses
                .iter()
                .find(|r| r.ok)
                .map(|r| webdav_xml::to_entry(r, path::name(p).to_string()))),
            Err(f) if f.status == StatusCode::NOT_FOUND => Ok(None),
            Err(f) => Err(self.status_error(f, &shown)),
        }
    }

    async fn mkdir(&mut self, p: &str) -> Result<()> {
        let sp = self.server_path(p);
        let shown = path::normalize(p);
        let res = self
            .send(Req {
                method: Method::from_bytes(b"MKCOL").expect("a valid method"),
                server_path: &sp,
                dir: true,
                headers: HeaderMap::new(),
                body: None,
                note: String::new(),
                to: None,
            })
            .await?;
        match res {
            Ok(_) => Ok(()),
            // MKCOL on something that exists is "not allowed".
            Err(f) if f.status == StatusCode::METHOD_NOT_ALLOWED => Err(Error::protocol(i18n_f(
                "{path} already exists on the server.",
                &[("path", &shown)],
            ))),
            Err(f) => Err(self.status_error(f, &shown)),
        }
    }

    async fn remove_file(&mut self, p: &str) -> Result<()> {
        let sp = self.server_path(p);
        let shown = path::normalize(p);
        self.delete(&sp, &shown, false).await
    }

    async fn remove_dir(&mut self, p: &str) -> Result<()> {
        let sp = self.server_path(p);
        let shown = path::normalize(p);
        // DELETE on a collection takes everything in it with it, while this
        // call promises to remove an empty folder only, so look first.
        match self.propfind(&sp, true, 1).await? {
            Ok(responses) => {
                if !webdav_xml::entries(&responses, &sp).is_empty() {
                    return Err(Error::protocol(i18n_f(
                        "The folder {path} is not empty.",
                        &[("path", &shown)],
                    )));
                }
            }
            Err(f) => return Err(self.status_error(f, &shown)),
        }
        self.delete(&sp, &shown, true).await
    }

    async fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        let from_sp = self.server_path(from);
        let to_sp = self.server_path(to);
        let from_shown = path::normalize(from);
        let to_shown = path::normalize(to);
        let failed = match self.move_to(&from_sp, &to_sp, false).await? {
            Ok(()) => return Ok(()),
            Err(f) => f,
        };
        match failed.status.as_u16() {
            412 => Err(Error::protocol(i18n_f(
                "Could not rename: {path} already exists.",
                &[("path", &to_shown)],
            ))),
            // nginx refuses to move a folder named without its trailing
            // slash with a 409; other servers mean a missing parent.
            409 => {
                let is_dir = matches!(self.stat(from).await, Ok(Some(e)) if e.is_dir);
                if is_dir {
                    match self.move_to(&from_sp, &to_sp, true).await? {
                        Ok(()) => return Ok(()),
                        Err(f) if f.status == StatusCode::PRECONDITION_FAILED => {
                            return Err(Error::protocol(i18n_f(
                                "Could not rename: {path} already exists.",
                                &[("path", &to_shown)],
                            )))
                        }
                        Err(f) => return Err(self.status_error(f, &to_shown)),
                    }
                }
                Err(self.status_error(failed, &to_shown))
            }
            _ => Err(self.status_error(failed, &from_shown)),
        }
    }

    async fn download(
        &mut self,
        p: &str,
        offset: u64,
        out: AnyWrite<'_>,
        progress: &Progress,
    ) -> Result<()> {
        self.get_file(p, offset, out, progress).await
    }

    async fn upload(
        &mut self,
        p: &str,
        offset: u64,
        input: AnyRead<'_>,
        size: u64,
        progress: &Progress,
    ) -> Result<()> {
        self.put_file(p, offset, input, size, progress).await
    }

    async fn keepalive(&mut self) -> Result<()> {
        let base = self.server_path("/");
        match self
            .send(Req {
                method: Method::OPTIONS,
                server_path: &base,
                dir: true,
                headers: HeaderMap::new(),
                body: None,
                note: String::new(),
                to: None,
            })
            .await?
        {
            Ok(_) => Ok(()),
            Err(f) => Err(self.status_error(f, &base)),
        }
    }

    async fn disconnect(&mut self) {
        // HTTP has nothing to sign out of; dropping the client closes its
        // pooled connections.
    }
}

/// The base path decoded, with a leading slash and no trailing one ("" for
/// the server's root). It may arrive encoded (pasted from a browser) or
/// not; decoding both ways gives the same path.
fn normalize_base(base: &str) -> String {
    let decoded = percent_encoding::percent_decode_str(base.trim())
        .decode_utf8_lossy()
        .into_owned();
    let n = path::normalize(&decoded);
    if n == "/" {
        String::new()
    } else {
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_encode_each_segment() {
        assert_eq!(
            WebDavBackend::target("/a b/ç%#?", false),
            "/a%20b/%C3%A7%25%23%3F"
        );
        assert_eq!(WebDavBackend::target("/dav/x", true), "/dav/x/");
        assert_eq!(WebDavBackend::target("/", false), "/");
        assert_eq!(WebDavBackend::target("", true), "/");
    }

    #[test]
    fn bases() {
        assert_eq!(normalize_base(""), "");
        assert_eq!(normalize_base("/"), "");
        assert_eq!(
            normalize_base("/remote.php/dav/files/me/"),
            "/remote.php/dav/files/me"
        );
        assert_eq!(normalize_base("dav/My%20Files"), "/dav/My Files");
    }
}
