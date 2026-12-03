//! Sending a request: credentials once the server has asked for them,
//! same-origin redirects followed by hand, each exchange shown in the
//! console, and response bodies read with a limit and a timeout.

use std::time::Duration;

use futures::StreamExt;
use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::{Method, Response, StatusCode};

use super::error::{snippet, timed_out};
use super::WebDavBackend;
use crate::i18n::{i18n, i18n_f};
use crate::remote::tls::Tls;
use crate::remote::webdav_xml::{self, PROPFIND_BODY};
use crate::remote::{Error, Result};

/// The most of a response body kept for a listing; a bigger one is a
/// server gone wrong, not a folder.
const MAX_XML: usize = 256 * 1024 * 1024;

/// How many redirects one request may follow.
const MAX_REDIRECTS: usize = 5;

/// A request's outcome when the server said no: the status, and a short
/// version of what it said, for the message.
pub struct Failed {
    pub status: StatusCode,
    pub snippet: String,
}

/// What one call to [`WebDavBackend::send`] sends.
pub struct Req<'a> {
    pub method: Method,
    /// The decoded server path, the base included.
    pub server_path: &'a str,
    /// Ask for the folder form of the URL (a trailing slash), which nginx
    /// insists on for folders.
    pub dir: bool,
    pub headers: HeaderMap,
    pub body: Option<Vec<u8>>,
    /// Shown in brackets after the path in the console ("Depth: 1").
    pub note: String,
    /// A MOVE's destination, shown after an arrow in the console.
    pub to: Option<&'a str>,
}

impl WebDavBackend {
    /// Send a request with a body held in memory, answering one auth
    /// challenge and following same-origin redirects. A 2xx or 207 comes
    /// back as the response, its body unread; anything else has been
    /// logged with a snippet of its body and comes back as [`Failed`].
    pub(super) async fn send(
        &mut self,
        req: Req<'_>,
    ) -> Result<std::result::Result<Response, Failed>> {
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

    pub(super) fn log_sent(&self, method: &Method, what: &str, note: &str) {
        if note.is_empty() {
            self.console.sent(format!("{method} {what}"));
        } else {
            self.console.sent(format!("{method} {what} ({note})"));
        }
    }

    pub(super) fn log_status(&self, status: StatusCode, snippet: Option<&str>) {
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
    pub(super) async fn error_snippet(&self, resp: Response) -> String {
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
    pub(super) async fn propfind(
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
}

pub fn build_client(tls: Option<&Tls>, timeout: Duration) -> Result<reqwest::Client> {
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

fn decode(target: &str) -> String {
    percent_encoding::percent_decode_str(target)
        .decode_utf8_lossy()
        .into_owned()
}
