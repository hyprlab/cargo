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

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use futures::{SinkExt, StreamExt};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC};
use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::{Method, Response, StatusCode};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::tls::{self, Tls};
use super::webdav_xml::{self, PROPFIND_BODY};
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

/// How much of a file goes into the upload channel at a time.
const CHUNK: usize = 256 * 1024;

/// The most of a response body kept for a listing; a bigger one is a
/// server gone wrong, not a folder.
const MAX_XML: usize = 256 * 1024 * 1024;

/// How many redirects one request may follow.
const MAX_REDIRECTS: usize = 5;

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

/// What goes in the Authorization header, once the server has said.
enum Auth {
    /// Not asked for yet, or not needed.
    None,
    /// The whole header value, "Basic dXNlcjpwYXNz".
    Basic(String),
    Digest(Digest),
}

/// A request's outcome when the server said no: the status, and a short
/// version of what it said, for the message.
struct Failed {
    status: StatusCode,
    snippet: String,
}

/// What one call to [`WebDavBackend::send`] sends.
struct Req<'a> {
    method: Method,
    /// The decoded server path, the base included.
    server_path: &'a str,
    /// Ask for the folder form of the URL (a trailing slash), which nginx
    /// insists on for folders.
    dir: bool,
    headers: HeaderMap,
    body: Option<Vec<u8>>,
    /// Shown in brackets after the path in the console ("Depth: 1").
    note: String,
    /// A MOVE's destination, shown after an arrow in the console.
    to: Option<&'a str>,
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

    /// The Authorization header for a request, if the server has asked
    /// for one.
    fn authorization(&mut self, method: &Method, target: &str) -> Option<HeaderValue> {
        let value = match &mut self.auth {
            Auth::None => return None,
            Auth::Basic(v) => v.clone(),
            Auth::Digest(d) => d.respond(
                method.as_str(),
                target,
                self.user.as_deref().unwrap_or(""),
                self.password.as_deref().unwrap_or(""),
            ),
        };
        let mut v = HeaderValue::from_str(&value).ok()?;
        v.set_sensitive(true);
        Some(v)
    }

    /// How the console shows the credentials sent, never the credentials.
    fn auth_note(&self) -> Option<&'static str> {
        match self.auth {
            Auth::None => None,
            Auth::Basic(_) => Some("Authorization: Basic ********"),
            Auth::Digest(_) => Some("Authorization: Digest ********"),
        }
    }

    /// Send a request with a body held in memory, answering one auth
    /// challenge and following same-origin redirects. A 2xx or 207 comes
    /// back as the response, its body unread; anything else has been
    /// logged with a snippet of its body and comes back as [`Failed`].
    async fn send(&mut self, req: Req<'_>) -> Result<std::result::Result<Response, Failed>> {
        let mut target = Self::target(req.server_path, req.dir);
        let mut answered_challenge = false;
        let mut redirects = 0;
        loop {
            let auth = self.authorization(&req.method, &target);
            let mut note = req.note.clone();
            if answered_challenge {
                if let Some(a) = self.auth_note() {
                    note = if note.is_empty() {
                        a.to_string()
                    } else {
                        format!("{note}, {a}")
                    };
                }
            }
            let mut shown = decode(&target);
            if let Some(to) = req.to {
                shown = format!("{shown} → {to}");
            }
            self.log_sent(&req.method, &shown, &note);
            let mut rb = self
                .client
                .request(req.method.clone(), self.url(&target))
                .headers(req.headers.clone());
            if let Some(a) = auth {
                rb = rb.header(reqwest::header::AUTHORIZATION, a);
            }
            if let Some(body) = &req.body {
                rb = rb
                    .header(
                        reqwest::header::CONTENT_TYPE,
                        "application/xml; charset=utf-8",
                    )
                    .body(body.clone());
            }
            let resp = match tokio::time::timeout(self.timeout, rb.send()).await {
                Err(_) => return Err(timed_out()),
                Ok(r) => r.map_err(|e| self.net_error(e))?,
            };
            let status = resp.status();

            if status == StatusCode::UNAUTHORIZED && !answered_challenge {
                self.log_status(status, None);
                if self.answer_challenge(&resp).await? {
                    answered_challenge = true;
                    continue;
                }
                return Ok(Err(Failed {
                    status,
                    snippet: String::new(),
                }));
            }
            if status.is_redirection() && status != StatusCode::NOT_MODIFIED {
                self.log_status(status, None);
                let location = resp
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string();
                redirects += 1;
                if redirects > MAX_REDIRECTS {
                    return Err(Error::protocol(i18n(
                        "The server redirected too many times.",
                    )));
                }
                target = self.same_origin_target(&target, &location)?;
                continue;
            }
            if status.is_success() {
                self.log_status(status, None);
                return Ok(Ok(resp));
            }
            let snippet = self.error_snippet(resp).await;
            self.log_status(status, Some(&snippet));
            return Ok(Err(Failed { status, snippet }));
        }
    }

    /// Where a redirect points, as a request target on this server. A
    /// redirect elsewhere (often http to https) is not followed: the
    /// credentials were meant for this address, so the site should be
    /// changed instead.
    fn same_origin_target(&self, current: &str, location: &str) -> Result<String> {
        let here =
            url::Url::parse(&self.url(current)).map_err(|e| Error::protocol(e.to_string()))?;
        let there = here.join(location).map_err(|_| {
            Error::protocol(i18n_f(
                "The server sent an unreadable redirect: {location}",
                &[("location", location)],
            ))
        })?;
        if there.origin() != here.origin() {
            return Err(Error::protocol(i18n_f(
                "The server redirected to {url}. Change the site’s address to that one.",
                &[("url", there.as_str())],
            )));
        }
        Ok(there.path().to_string())
    }

    /// Pick how to sign in from a 401's challenges. True when there is
    /// something new to try.
    async fn answer_challenge(&mut self, resp: &Response) -> Result<bool> {
        let Some(user) = self.user.clone() else {
            return Ok(false);
        };
        let headers: Vec<String> = resp
            .headers()
            .get_all(reqwest::header::WWW_AUTHENTICATE)
            .iter()
            .filter_map(|v| v.to_str().ok().map(str::to_string))
            .collect();
        let challenges = parse_challenges(&headers);
        let basic = challenges.iter().any(|c| c.scheme == "basic");
        let digest = Digest::choose(&challenges);
        if !basic && digest.is_none() {
            let offered: Vec<&str> = challenges.iter().map(|c| c.scheme.as_str()).collect();
            if offered.is_empty() {
                return Ok(false);
            }
            return Err(Error::auth(i18n_f(
                "The server asks for a way of signing in Cargo does not support ({methods}).",
                &[("methods", &offered.join(", "))],
            )));
        }
        if self.password.is_none() {
            let prompt = i18n_f("Password for {user}", &[("user", &user)]);
            match self.prompter.ask_secret(&self.host, &prompt).await {
                Some(p) => self.password = Some(p),
                None => return Err(Error::cancelled()),
            }
        }
        let password = self.password.clone().unwrap_or_default();
        // Basic when it is offered: it survives a nonce going stale in the
        // middle of a streamed upload, which Digest cannot answer.
        self.auth = if basic {
            let token =
                base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"));
            Auth::Basic(format!("Basic {token}"))
        } else {
            Auth::Digest(digest.expect("checked above"))
        };
        Ok(true)
    }

    fn log_sent(&self, method: &Method, what: &str, note: &str) {
        if note.is_empty() {
            self.console.sent(format!("{method} {what}"));
        } else {
            self.console.sent(format!("{method} {what} ({note})"));
        }
    }

    fn log_status(&self, status: StatusCode, snippet: Option<&str>) {
        let line = format!(
            "{} {}",
            status.as_u16(),
            status.canonical_reason().unwrap_or("")
        );
        match snippet {
            Some(s) if !s.is_empty() => self.console.received(format!("{} ({s})", line.trim_end())),
            _ => self.console.received(line.trim_end().to_string()),
        }
    }

    /// The start of an error response's body as one line of plain text,
    /// tags stripped, for the console and the message.
    async fn error_snippet(&self, resp: Response) -> String {
        let body = match self.read_body(resp, 16 * 1024).await {
            Ok(b) => b,
            Err(_) => return String::new(),
        };
        snippet(&String::from_utf8_lossy(&body))
    }

    /// A response body, at most `limit` bytes of it, each read given the
    /// timeout (a long listing on a slow link is fine; a stall is not).
    async fn read_body(&self, resp: Response, limit: usize) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let mut stream = resp.bytes_stream();
        loop {
            let next = tokio::time::timeout(self.timeout, stream.next())
                .await
                .map_err(|_| timed_out())?;
            match next {
                None => break,
                Some(chunk) => {
                    let chunk = chunk.map_err(|e| self.net_error(e))?;
                    let room = limit.saturating_sub(out.len());
                    out.extend_from_slice(&chunk[..chunk.len().min(room)]);
                    if out.len() >= limit {
                        break;
                    }
                }
            }
        }
        Ok(out)
    }

    /// A PROPFIND of `server_path`, parsed.
    async fn propfind(
        &mut self,
        server_path: &str,
        dir: bool,
        depth: u8,
    ) -> Result<std::result::Result<Vec<webdav_xml::DavResponse>, Failed>> {
        let mut headers = HeaderMap::new();
        headers.insert("depth", HeaderValue::from(u32::from(depth)));
        let resp = self
            .send(Req {
                method: propfind_method(),
                server_path,
                dir,
                headers,
                body: Some(PROPFIND_BODY.as_bytes().to_vec()),
                note: format!("Depth: {depth}"),
                to: None,
            })
            .await?;
        let resp = match resp {
            Ok(r) => r,
            Err(f) => return Ok(Err(f)),
        };
        if resp.status() != StatusCode::MULTI_STATUS {
            // A 200 to a PROPFIND is a web page (a login form, a proxy's
            // notice), not a listing.
            return Err(Error::protocol(i18n_f(
                "The server does not offer WebDAV at {path}.",
                &[("path", server_path)],
            )));
        }
        let body = self.read_body(resp, MAX_XML).await?;
        webdav_xml::parse_multistatus(&body).map(Ok).map_err(|e| {
            self.console.error(format!("PROPFIND: {e}"));
            Error::protocol(i18n_f(
                "The server’s listing could not be read: {error}",
                &[("error", &e)],
            ))
        })
    }

    /// A refusal as an error, by status.
    /// `shown` is the path as the panes show it.
    fn status_error(&self, f: Failed, shown: &str) -> Error {
        let detail = if f.snippet.is_empty() {
            format!(
                "{} {}",
                f.status.as_u16(),
                f.status.canonical_reason().unwrap_or("")
            )
            .trim_end()
            .to_string()
        } else {
            f.snippet.clone()
        };
        match f.status.as_u16() {
            401 => {
                if self.user.is_none() {
                    Error::auth(i18n("The server needs a user name and password."))
                } else {
                    Error::auth(i18n("The server did not accept the user name or password."))
                }
            }
            403 => Error::new(
                ErrorKind::Permission,
                i18n_f("Permission denied: {path}", &[("path", shown)]),
            ),
            404 | 410 => Error::not_found(i18n_f(
                "{path} does not exist on the server.",
                &[("path", shown)],
            )),
            405 => Error::protocol(i18n_f(
                "The server does not allow this on {path}.",
                &[("path", shown)],
            )),
            409 => Error::not_found(i18n_f(
                "The folder holding {path} does not exist on the server.",
                &[("path", shown)],
            )),
            412 => Error::protocol(i18n_f(
                "{path} already exists on the server.",
                &[("path", shown)],
            )),
            413 => Error::protocol(i18n("The file is too large for the server.")),
            423 => Error::new(
                ErrorKind::Permission,
                i18n_f("{path} is locked on the server.", &[("path", shown)]),
            ),
            507 => Error::protocol(i18n("The server is out of space.")),
            500..=599 => Error::protocol(i18n_f(
                "The server failed: {detail}",
                &[("detail", &detail)],
            )),
            _ => Error::protocol(i18n_f(
                "The server refused: {detail}",
                &[("detail", &detail)],
            )),
        }
    }

    /// A network failure as an error.
    fn net_error(&self, e: reqwest::Error) -> Error {
        if e.is_timeout() {
            return timed_out();
        }
        // reqwest's own text is "error sending request for url (...)"; the
        // innermost cause ("Connection refused", "invalid peer
        // certificate") is what says what happened.
        let mut cause: &dyn std::error::Error = &e;
        while let Some(inner) = cause.source() {
            cause = inner;
        }
        let reason = cause.to_string();
        if e.is_connect() {
            Error::connection(i18n_f(
                "Could not connect to {host}: {reason}",
                &[("host", &self.host), ("reason", &reason)],
            ))
        } else {
            Error::connection(i18n_f(
                "The connection to {host} failed: {reason}",
                &[("host", &self.host), ("reason", &reason)],
            ))
        }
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
        progress.check()?;
        let sp = self.server_path(p);
        let shown = path::normalize(p);
        let mut headers = HeaderMap::new();
        let mut note = String::new();
        if offset > 0 {
            let range = format!("bytes={offset}-");
            note = format!("Range: {range}");
            headers.insert(
                reqwest::header::RANGE,
                HeaderValue::from_str(&range).expect("ASCII"),
            );
        }
        let res = self
            .send(Req {
                method: Method::GET,
                server_path: &sp,
                dir: false,
                headers,
                body: None,
                note,
                to: None,
            })
            .await?;
        let resp = match res {
            Ok(r) => r,
            Err(f) if f.status == StatusCode::RANGE_NOT_SATISFIABLE => {
                // Asked for bytes past the end: fine when the local copy is
                // already whole, as after a download stopped just before
                // it was marked finished.
                if let Ok(Some(e)) = self.stat(p).await {
                    if e.size == Some(offset) {
                        return Ok(());
                    }
                }
                return Err(Error::protocol(i18n_f(
                    "The local copy of {path} is already as long as the file on the server, or longer.",
                    &[("path", &shown)],
                )));
            }
            Err(f) => return Err(self.status_error(f, &shown)),
        };
        let mut skip = 0u64;
        if offset > 0 {
            if resp.status() == StatusCode::PARTIAL_CONTENT {
                let start = resp
                    .headers()
                    .get(reqwest::header::CONTENT_RANGE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(content_range_start);
                if start.is_some_and(|s| s != offset) {
                    return Err(Error::protocol(i18n(
                        "The server sent a different part of the file than asked for.",
                    )));
                }
            } else {
                self.console.info(i18n_f(
                    "The server sent the whole file; skipping the first {n} bytes",
                    &[("n", &offset.to_string())],
                ));
                skip = offset;
            }
        }
        let mut stream = resp.bytes_stream();
        loop {
            progress.check()?;
            let next = tokio::time::timeout(self.timeout, stream.next())
                .await
                .map_err(|_| timed_out())?;
            let Some(chunk) = next else { break };
            let chunk = chunk.map_err(|e| self.net_error(e))?;
            let mut data: &[u8] = &chunk;
            if skip > 0 {
                let n = (data.len() as u64).min(skip) as usize;
                data = &data[n..];
                skip -= n as u64;
            }
            if data.is_empty() {
                continue;
            }
            out.write_all(data).await.map_err(Error::local)?;
            progress.add(data.len() as u64);
        }
        out.flush().await.map_err(Error::local)?;
        if skip > 0 {
            return Err(Error::protocol(i18n(
                "The file on the server is shorter than the part already downloaded.",
            )));
        }
        Ok(())
    }

    async fn upload(
        &mut self,
        p: &str,
        offset: u64,
        input: AnyRead<'_>,
        size: u64,
        progress: &Progress,
    ) -> Result<()> {
        if offset > 0 {
            return Err(Error::unsupported(i18n(
                "WebDAV cannot resume an upload; the file has to be sent again from the start.",
            )));
        }
        progress.check()?;
        let sp = self.server_path(p);
        let shown = path::normalize(p);
        let target = Self::target(&sp, false);
        let auth = self.authorization(&Method::PUT, &target);
        self.log_sent(&Method::PUT, &sp, &human_size(size));

        // The input is borrowed and a request body must be 'static, so the
        // body is the receiving end of a channel this function fills while
        // the request is in flight.
        let (tx, rx) = futures::channel::mpsc::channel::<std::io::Result<Vec<u8>>>(4);
        let mut rb = self
            .client
            .put(self.url(&target))
            .header(reqwest::header::CONTENT_LENGTH, size)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream");
        if let Some(a) = auth {
            rb = rb.header(reqwest::header::AUTHORIZATION, a);
        }
        let send = rb.body(reqwest::Body::wrap_stream(rx)).send();
        let feed = feed(input, tx, size, progress, self.timeout);
        tokio::pin!(send);
        tokio::pin!(feed);
        let mut feed_done = false;
        let mut complete = false;
        // Servers may checksum or scan a large file before they answer.
        let answer_wait = (self.timeout * 3).max(Duration::from_secs(60));
        let result = loop {
            tokio::select! {
                // The feed first, so that a body fully handed over is
                // noticed before an answer that arrived at the same time.
                biased;
                f = &mut feed, if !feed_done => {
                    // A failed feed (cancelled, or the local file
                    // unreadable) ends the upload here; dropping the
                    // request aborts it.
                    complete = f?;
                    feed_done = true;
                }
                r = &mut send => break r,
                _ = tokio::time::sleep(answer_wait), if feed_done => return Err(timed_out()),
            }
        };
        let resp = result.map_err(|e| self.net_error(e))?;
        let status = resp.status();
        if status.is_success() {
            self.log_status(status, None);
            if !complete {
                // The server answered before taking the whole body.
                return Err(Error::protocol(i18n(
                    "The server answered before the whole file was sent.",
                )));
            }
            return Ok(());
        }
        let snippet = self.error_snippet(resp).await;
        self.log_status(status, Some(&snippet));
        let f = Failed { status, snippet };
        Err(match status.as_u16() {
            // A PUT under a missing folder.
            409 => Error::not_found(i18n_f(
                "The folder holding {path} does not exist on the server.",
                &[("path", &shown)],
            )),
            405 => Error::protocol(i18n_f(
                "{path} is a folder on the server.",
                &[("path", &shown)],
            )),
            _ => self.status_error(f, &shown),
        })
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

/// Hand `input` to the upload body in chunks, counting progress. True once
/// all `size` bytes are handed over; false when the request ended first
/// (its result then says why). An error on cancel, on a local read error,
/// or when the server has not taken a chunk for the whole timeout.
async fn feed(
    input: AnyRead<'_>,
    mut tx: futures::channel::mpsc::Sender<std::io::Result<Vec<u8>>>,
    size: u64,
    progress: &Progress,
    timeout: Duration,
) -> Result<bool> {
    let mut sent = 0u64;
    while sent < size {
        progress.check()?;
        let want = (size - sent).min(CHUNK as u64) as usize;
        let mut buf = vec![0u8; want];
        let n = input.read(&mut buf).await.map_err(Error::local)?;
        if n == 0 {
            return Err(Error::new(
                ErrorKind::Local,
                i18n("The file got shorter while it was being uploaded."),
            ));
        }
        buf.truncate(n);
        match tokio::time::timeout(timeout, tx.send(Ok(buf))).await {
            Err(_) => return Err(timed_out()),
            Ok(Err(_)) => return Ok(false),
            Ok(Ok(())) => {}
        }
        sent += n as u64;
        progress.add(n as u64);
    }
    // The channel closing ends the body.
    Ok(true)
}

fn build_client(tls: Option<&Tls>, timeout: Duration) -> Result<reqwest::Client> {
    // No overall timeout: it would cut off any transfer longer than it.
    // Stalls are caught per read instead.
    let mut builder = reqwest::Client::builder()
        .connect_timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("Cargo/", env!("CARGO_PKG_VERSION")))
        .pool_idle_timeout(Duration::from_secs(60));
    if let Some(tls) = tls {
        let mut config = (*tls.config).clone();
        // reqwest leaves ALPN to a preconfigured client config.
        config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        builder = builder.use_preconfigured_tls(config);
    }
    builder
        .build()
        .map_err(|e| Error::connection(e.to_string()))
}

fn propfind_method() -> Method {
    Method::from_bytes(b"PROPFIND").expect("a valid method")
}

fn timed_out() -> Error {
    Error::connection(i18n("The server did not answer in time."))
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

fn decode(target: &str) -> String {
    percent_encoding::percent_decode_str(target)
        .decode_utf8_lossy()
        .into_owned()
}

/// The first byte of a "bytes 100-999/1000" Content-Range.
fn content_range_start(v: &str) -> Option<u64> {
    let rest = v.trim().strip_prefix("bytes")?.trim();
    rest.split('-').next()?.trim().parse().ok()
}

/// An error body as one short line: markup, a page's head and its
/// scripts dropped, entities decoded, space collapsed.
fn snippet(body: &str) -> String {
    let lower = body.to_ascii_lowercase();
    let mut text = String::new();
    let mut i = 0;
    while i < body.len() {
        let rest = &lower[i..];
        // Skip what a browser would not show (the title repeats the
        // status line the console already has).
        let skipped = ["head", "script", "style", "title"].iter().find_map(|tag| {
            let open = format!("<{tag}");
            if rest.starts_with(&open) {
                let close = format!("</{tag}>");
                Some(
                    rest.find(&close)
                        .map_or(body.len(), |j| i + j + close.len()),
                )
            } else {
                None
            }
        });
        if let Some(next) = skipped {
            i = next;
            text.push(' ');
            continue;
        }
        if rest.starts_with('<') {
            i += rest.find('>').map_or(rest.len(), |j| j + 1);
            text.push(' ');
            continue;
        }
        let c = body[i..].chars().next().expect("not at the end");
        text.push(c);
        i += c.len_utf8();
    }
    let text = decode_entities(&text);
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut line = words.join(" ");
    if line.chars().count() > 160 {
        line = line.chars().take(159).collect::<String>() + "…";
    }
    line
}

/// The common named entities and every numeric one; others stay as they
/// are, which is readable enough in an error line.
fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest.find(';').filter(|&j| j <= 10);
        let decoded = end.and_then(|j| {
            let name = &rest[1..j];
            let c = match name {
                "lt" => Some('<'),
                "gt" => Some('>'),
                "amp" => Some('&'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                _ => {
                    let n = if let Some(h) = name.strip_prefix("#x").or(name.strip_prefix("#X")) {
                        u32::from_str_radix(h, 16).ok()
                    } else {
                        name.strip_prefix('#').and_then(|d| d.parse().ok())
                    };
                    n.and_then(char::from_u32)
                }
            };
            c.map(|c| (c, j))
        });
        match decoded {
            Some((c, j)) => {
                out.push(c);
                rest = &rest[j + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// A size for the console, in the decimal units GNOME shows.
fn human_size(n: u64) -> String {
    const UNITS: [&str; 5] = ["kB", "MB", "GB", "TB", "PB"];
    if n < 1000 {
        return format!("{n} bytes");
    }
    let mut v = n as f64 / 1000.0;
    let mut unit = 0;
    while v >= 1000.0 && unit < UNITS.len() - 1 {
        v /= 1000.0;
        unit += 1;
    }
    format!("{v:.1} {}", UNITS[unit])
}

/// One challenge of a WWW-Authenticate header.
#[derive(Debug, PartialEq)]
struct Challenge {
    /// Lower case.
    scheme: String,
    /// Parameter names lower case, values unquoted.
    params: Vec<(String, String)>,
}

impl Challenge {
    fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// Every challenge in a set of WWW-Authenticate values. One value can hold
/// several ("Basic realm=\"x\", Digest realm=\"x\", nonce=\"…\""), and a
/// comma separates both challenges and parameters, so a word not followed
/// by `=` is what starts a new challenge.
fn parse_challenges(values: &[String]) -> Vec<Challenge> {
    let mut out: Vec<Challenge> = Vec::new();
    for value in values {
        let s: Vec<char> = value.chars().collect();
        let mut i = 0;
        let skip_ws = |i: &mut usize| {
            while *i < s.len() && (s[*i].is_whitespace() || s[*i] == ',') {
                *i += 1;
            }
        };
        loop {
            skip_ws(&mut i);
            if i >= s.len() {
                break;
            }
            let start = i;
            while i < s.len() && !s[i].is_whitespace() && s[i] != '=' && s[i] != ',' {
                i += 1;
            }
            let word: String = s[start..i].iter().collect();
            let mut j = i;
            while j < s.len() && s[j] == ' ' {
                j += 1;
            }
            if j < s.len() && s[j] == '=' && !out.is_empty() {
                // A parameter of the current challenge.
                i = j + 1;
                while i < s.len() && s[i] == ' ' {
                    i += 1;
                }
                let mut v = String::new();
                if i < s.len() && s[i] == '"' {
                    i += 1;
                    while i < s.len() && s[i] != '"' {
                        if s[i] == '\\' && i + 1 < s.len() {
                            i += 1;
                        }
                        v.push(s[i]);
                        i += 1;
                    }
                    i += 1;
                } else {
                    while i < s.len() && s[i] != ',' && !s[i].is_whitespace() {
                        v.push(s[i]);
                        i += 1;
                    }
                }
                if let Some(c) = out.last_mut() {
                    c.params.push((word.to_ascii_lowercase(), v));
                }
            } else if j < s.len() && s[j] == '=' {
                // A token68 or junk before any scheme: skip it.
                i = j + 1;
            } else {
                out.push(Challenge {
                    scheme: word.to_ascii_lowercase(),
                    params: Vec::new(),
                });
            }
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum DigestAlgorithm {
    Md5,
    Md5Sess,
    Sha256,
    Sha256Sess,
}

/// Digest authentication (RFC 7616), with MD5 or SHA-256 and qop "auth".
#[derive(Debug)]
struct Digest {
    realm: String,
    nonce: String,
    opaque: Option<String>,
    algorithm: DigestAlgorithm,
    /// Whether the server offered qop="auth"; without it the older
    /// RFC 2069 form is used.
    qop_auth: bool,
    /// How many requests this nonce has signed.
    nc: u32,
}

impl Digest {
    /// The strongest Digest challenge Cargo can answer.
    fn choose(challenges: &[Challenge]) -> Option<Digest> {
        let mut best: Option<Digest> = None;
        for c in challenges.iter().filter(|c| c.scheme == "digest") {
            let algorithm = match c
                .param("algorithm")
                .unwrap_or("MD5")
                .to_ascii_uppercase()
                .as_str()
            {
                "MD5" => DigestAlgorithm::Md5,
                "MD5-SESS" => DigestAlgorithm::Md5Sess,
                "SHA-256" => DigestAlgorithm::Sha256,
                "SHA-256-SESS" => DigestAlgorithm::Sha256Sess,
                _ => continue,
            };
            let qop = c.param("qop");
            let qop_auth = qop.is_some_and(|q| q.split(',').any(|v| v.trim() == "auth"));
            // auth-int alone would need the body hashed, which a streamed
            // upload cannot give.
            if qop.is_some() && !qop_auth {
                continue;
            }
            let (Some(realm), Some(nonce)) = (c.param("realm"), c.param("nonce")) else {
                continue;
            };
            let d = Digest {
                realm: realm.to_string(),
                nonce: nonce.to_string(),
                opaque: c.param("opaque").map(str::to_string),
                algorithm,
                qop_auth,
                nc: 0,
            };
            let better = match &best {
                None => true,
                Some(b) => {
                    matches!(b.algorithm, DigestAlgorithm::Md5 | DigestAlgorithm::Md5Sess)
                        && matches!(
                            d.algorithm,
                            DigestAlgorithm::Sha256 | DigestAlgorithm::Sha256Sess
                        )
                }
            };
            if better {
                best = Some(d);
            }
        }
        best
    }

    fn hash(&self, s: &str) -> String {
        use sha2::Digest as _;
        match self.algorithm {
            DigestAlgorithm::Md5 | DigestAlgorithm::Md5Sess => {
                hex::encode(md5::Md5::digest(s.as_bytes()))
            }
            DigestAlgorithm::Sha256 | DigestAlgorithm::Sha256Sess => {
                hex::encode(sha2::Sha256::digest(s.as_bytes()))
            }
        }
    }

    /// The Authorization value for one request.
    fn respond(&mut self, method: &str, uri: &str, user: &str, password: &str) -> String {
        self.nc += 1;
        let nc = format!("{:08x}", self.nc);
        let cnonce = cnonce();
        let mut ha1 = self.hash(&format!("{user}:{}:{password}", self.realm));
        if matches!(
            self.algorithm,
            DigestAlgorithm::Md5Sess | DigestAlgorithm::Sha256Sess
        ) {
            ha1 = self.hash(&format!("{ha1}:{}:{cnonce}", self.nonce));
        }
        let ha2 = self.hash(&format!("{method}:{uri}"));
        let response = if self.qop_auth {
            self.hash(&format!("{ha1}:{}:{nc}:{cnonce}:auth:{ha2}", self.nonce))
        } else {
            self.hash(&format!("{ha1}:{}:{ha2}", self.nonce))
        };
        let algorithm = match self.algorithm {
            DigestAlgorithm::Md5 => "MD5",
            DigestAlgorithm::Md5Sess => "MD5-sess",
            DigestAlgorithm::Sha256 => "SHA-256",
            DigestAlgorithm::Sha256Sess => "SHA-256-sess",
        };
        let q = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        let mut v = format!(
            "Digest username=\"{}\", realm=\"{}\", nonce=\"{}\", uri=\"{}\", algorithm={algorithm}, response=\"{response}\"",
            q(user),
            q(&self.realm),
            q(&self.nonce),
            q(uri),
        );
        if self.qop_auth {
            v.push_str(&format!(", qop=auth, nc={nc}, cnonce=\"{cnonce}\""));
        }
        if let Some(o) = &self.opaque {
            v.push_str(&format!(", opaque=\"{}\"", q(o)));
        }
        v
    }
}

/// A client nonce. It only has to differ between requests, so the clock
/// and a counter hashed together are enough.
fn cnonce() -> String {
    use sha2::Digest as _;
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let h = sha2::Sha256::digest(format!("{now}:{n}:{}", std::process::id()).as_bytes());
    hex::encode(&h[..8])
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

    #[test]
    fn challenges() {
        let c = parse_challenges(&[
            r#"Basic realm="files", Digest realm="a, b", nonce="n1", qop="auth,auth-int", algorithm=MD5"#.into(),
            r#"Digest realm="x", nonce="n2", algorithm=SHA-256, qop="auth""#.into(),
            "Negotiate".into(),
        ]);
        assert_eq!(c.len(), 4);
        assert_eq!(c[0].scheme, "basic");
        assert_eq!(c[1].param("realm"), Some("a, b"));
        assert_eq!(c[1].param("qop"), Some("auth,auth-int"));
        assert_eq!(c[3].scheme, "negotiate");
        let d = Digest::choose(&c).unwrap();
        assert_eq!(d.algorithm, DigestAlgorithm::Sha256);
        assert_eq!(d.nonce, "n2");
    }

    #[test]
    fn digest_matches_rfc_2617_example() {
        // The worked example of RFC 2617 section 3.5.
        let mut d = Digest {
            realm: "testrealm@host.com".into(),
            nonce: "dcd98b7102dd2f0e8b11d0f600bfb0c093".into(),
            opaque: Some("5ccc069c403ebaf9f0171e9517f40e41".into()),
            algorithm: DigestAlgorithm::Md5,
            qop_auth: true,
            nc: 0,
        };
        let ha1 = d.hash("Mufasa:testrealm@host.com:Circle Of Life");
        let ha2 = d.hash("GET:/dir/index.html");
        let r = d.hash(&format!("{ha1}:{}:00000001:0a4f113b:auth:{ha2}", d.nonce));
        assert_eq!(r, "6629fae49393a05397450978507c4ef1");
        let header = d.respond("GET", "/dir/index.html", "Mufasa", "Circle Of Life");
        assert!(header.starts_with("Digest username=\"Mufasa\""));
        assert!(header.contains("nc=00000001"));
        assert!(header.contains("opaque=\"5ccc069c403ebaf9f0171e9517f40e41\""));
    }

    #[test]
    fn small_helpers() {
        assert_eq!(content_range_start("bytes 100-199/200"), Some(100));
        assert_eq!(content_range_start("bytes */200"), None);
        assert_eq!(human_size(999), "999 bytes");
        assert_eq!(human_size(1_200_000), "1.2 MB");
        assert_eq!(
            snippet("<?xml version=\"1.0\"?><d:error><s:message>Parent node does not exist</s:message></d:error>"),
            "Parent node does not exist"
        );
        assert_eq!(
            snippet("<html><head><title>404 Not Found</title></head><body><h1>Not Found</h1><p>a &gt; b</p></body></html>"),
            "Not Found a > b"
        );
        assert_eq!(
            decode_entities("&#x27;x&#39; &amp; &bogus; & y"),
            "'x' & &bogus; & y"
        );
    }
}
