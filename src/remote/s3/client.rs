//! The HTTP side of the S3 backend: where a request goes, signing it,
//! sending it, and turning what comes back into a response or an
//! [`Error`].
//!
//! Every request passes through [`Client::execute`], which also handles
//! the things any request can run into: a certificate the user has not
//! trusted yet, a bucket that lives in another region than the one signed
//! for (learned once, remembered per bucket, and the request sent again),
//! and the occasional 500 or 503 that S3 asks clients to retry.

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use futures::StreamExt;
use reqwest::{Method, StatusCode};

use super::xml::{self, ErrorBody};
use crate::i18n::{i18n, i18n_f};
use crate::remote::s3_sign::{self, Credentials, EMPTY_SHA256, UNSIGNED_PAYLOAD};
use crate::remote::tls::{self, Tls};
use crate::remote::{Console, Error, ErrorKind, Progress, Prompter, Result};

/// What a request carries.
pub enum Payload {
    Empty,
    /// A small body held in memory (XML), hashed and signed.
    Bytes(Vec<u8>),
    /// A multipart upload part: in memory, so it can be sent again, and
    /// counted into the transfer's progress as the socket takes it.
    /// `counted` is how much of it the current attempt has counted, taken
    /// back off the progress if the part has to be sent again.
    Part {
        data: Arc<Vec<u8>>,
        progress: Progress,
        counted: Arc<AtomicU64>,
    },
    /// A body that can be sent only once, of the given length.
    Stream(Option<reqwest::Body>, u64),
}

impl Payload {
    /// Whether the request can be sent again after a failure.
    fn repeatable(&self) -> bool {
        !matches!(self, Payload::Stream(..))
    }
}

/// One S3 request.
pub struct Call {
    pub method: Method,
    pub bucket: Option<String>,
    /// The object key, without a leading slash; empty for the bucket itself.
    pub key: String,
    pub query: Vec<(String, String)>,
    /// Extra headers, all signed (S3 wants every `x-amz-*` header signed).
    pub headers: Vec<(String, String)>,
    pub payload: Payload,
    pub payload_hash: String,
    /// What the console shows for the request, when the method and path
    /// would not say enough ("UploadPart 3/8").
    pub label: Option<String>,
    /// The transfer this request belongs to, so a failure caused by its
    /// cancelling is reported as a cancel.
    pub progress: Option<Progress>,
}

impl Call {
    pub fn new(method: Method, bucket: Option<&str>, key: &str) -> Call {
        Call {
            method,
            bucket: bucket.map(str::to_string),
            key: key.to_string(),
            query: Vec::new(),
            headers: Vec::new(),
            payload: Payload::Empty,
            payload_hash: EMPTY_SHA256.to_string(),
            label: None,
            progress: None,
        }
    }

    pub fn query(mut self, k: &str, v: &str) -> Call {
        self.query.push((k.to_string(), v.to_string()));
        self
    }

    pub fn header(mut self, k: &str, v: &str) -> Call {
        self.headers.push((k.to_ascii_lowercase(), v.to_string()));
        self
    }

    pub fn body(mut self, data: Vec<u8>) -> Call {
        self.payload_hash = s3_sign::sha256_hex(&data);
        self.payload = Payload::Bytes(data);
        self
    }

    /// A body streamed once and not hashed beforehand.
    pub fn stream(mut self, body: reqwest::Body, len: u64, progress: &Progress) -> Call {
        self.payload = Payload::Stream(Some(body), len);
        self.payload_hash = UNSIGNED_PAYLOAD.to_string();
        self.progress = Some(progress.clone());
        self
    }

    pub fn part(mut self, data: Arc<Vec<u8>>, hash: String, progress: &Progress) -> Call {
        self.payload = Payload::Part {
            data,
            progress: progress.clone(),
            counted: Arc::new(AtomicU64::new(0)),
        };
        self.payload_hash = hash;
        self.progress = Some(progress.clone());
        self
    }

    pub fn label(mut self, label: String) -> Call {
        self.label = Some(label);
        self
    }

    /// The request as the console shows it: always path-style, whatever
    /// the addressing, so the bucket is visible.
    fn describe(&self) -> String {
        if let Some(l) = &self.label {
            return l.clone();
        }
        let mut path = String::from("/");
        if let Some(b) = &self.bucket {
            path.push_str(b);
            if !self.key.is_empty() {
                path.push('/');
                path.push_str(&self.key);
            }
        }
        let query = s3_sign::canonical_query(&self.query);
        if query.is_empty() {
            format!("{} {}", self.method, s3_sign::encode_path(&path))
        } else {
            format!("{} {}?{query}", self.method, s3_sign::encode_path(&path))
        }
    }
}

/// What came back: a success, or the server's refusal with whatever it
/// said about it.
pub enum Outcome {
    Ok(reqwest::Response),
    Failed {
        status: StatusCode,
        error: Option<ErrorBody>,
    },
}

/// Where a bucket was found to live.
#[derive(Clone, Debug)]
struct Place {
    region: String,
    /// The endpoint to use for it, when not the configured one (an AWS
    /// bucket in another region than the endpoint's).
    host: Option<String>,
}

pub struct Client {
    http: reqwest::Client,
    /// None over plain HTTP.
    tls: Option<Tls>,
    verify_tls: bool,
    https: bool,
    /// The endpoint's host name, without a port.
    host: String,
    /// The port, when not the scheme's default.
    port: Option<u16>,
    path_style: bool,
    /// None signs nothing: anonymous access to public buckets.
    creds: Option<Credentials>,
    /// The region signed for when a bucket's own is not known.
    pub region: String,
    places: HashMap<String, Place>,
    /// Buckets whose region has been checked before a one-shot upload.
    checked: HashSet<String>,
    timeout: Duration,
    pub console: Console,
    prompter: Arc<dyn Prompter>,
}

/// The endpoint a site's host field names.
pub struct Endpoint {
    pub https: bool,
    pub host: String,
    pub port: Option<u16>,
}

/// Read the site's host field. A host written as `http://name[:port]` is
/// an escape hatch for local test servers (MinIO and the like on a
/// developer's machine): plain HTTP, no TLS. Anything else is HTTPS, with
/// an `https://` prefix tolerated. A port in the field wins over the
/// site's port; plain HTTP without either uses 80.
pub fn parse_endpoint(field: &str, spec_port: u16) -> Result<Endpoint> {
    let field = field.trim().trim_end_matches('/');
    let (https, rest) = if let Some(r) = strip_prefix_ci(field, "http://") {
        (false, r)
    } else if let Some(r) = strip_prefix_ci(field, "https://") {
        (true, r)
    } else {
        (true, field)
    };
    let scheme = if https { "https" } else { "http" };
    let url = url::Url::parse(&format!("{scheme}://{rest}"))
        .ok()
        .filter(|u| u.host_str().is_some_and(|h| !h.is_empty()))
        .ok_or_else(|| {
            Error::connection(i18n_f("“{host}” is not a valid server name.", &[("host", field)]))
        })?;
    let host = url.host_str().unwrap_or_default().to_string();
    let default = if https { 443 } else { 80 };
    let port = match url.port() {
        Some(p) => p,
        None if spec_port != 0 => spec_port,
        None => default,
    };
    Ok(Endpoint {
        https,
        host,
        port: (port != default).then_some(port),
    })
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    (s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix)).then(|| &s[prefix.len()..])
}

/// The region an endpoint's name gives away, for a site that leaves the
/// region empty: `s3.eu-west-1.amazonaws.com`, `s3.us-west-004.backblazeb2.com`,
/// `s3.eu-central-1.wasabisys.com`, `nyc3.digitaloceanspaces.com`, and
/// Cloudflare R2's "auto".
pub fn region_from_host(host: &str) -> Option<String> {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let host = host.to_ascii_lowercase();
    if host.ends_with(".r2.cloudflarestorage.com") {
        return Some("auto".into());
    }
    if host.ends_with(".digitaloceanspaces.com") {
        let labels: Vec<&str> = host.split('.').collect();
        // "bucket.nyc3.digitaloceanspaces.com" or "nyc3.digitaloceanspaces.com".
        return labels.get(labels.len().checked_sub(3)?).map(|s| s.to_string());
    }
    let re = RE.get_or_init(|| regex::Regex::new(r"^(?:s3[.-])?([a-z]{2}(?:-[a-z]+)+-\d+)$").expect("a valid pattern"));
    host.split('.').find_map(|label| {
        let label = label.strip_prefix("s3-").unwrap_or(label);
        re.captures(label).map(|c| c[1].to_string())
    })
}

fn is_aws(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    h.ends_with(".amazonaws.com") || h.ends_with(".amazonaws.com.cn")
}

/// Whether `bucket` can be put in the host name. A bucket with dots would
/// not match the endpoint's wildcard certificate, and one with characters
/// DNS refuses has no host name at all.
fn dns_safe(bucket: &str) -> bool {
    !bucket.is_empty()
        && bucket
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

impl Client {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        endpoint: Endpoint,
        path_style: bool,
        creds: Option<Credentials>,
        region: String,
        verify_tls: bool,
        timeout: Duration,
        console: Console,
        prompter: Arc<dyn Prompter>,
    ) -> Result<Client> {
        let tls = endpoint
            .https
            .then(|| Tls::for_host(&endpoint.host, verify_tls));
        let http = build_http(tls.as_ref(), timeout)?;
        Ok(Client {
            http,
            tls,
            verify_tls,
            https: endpoint.https,
            host: endpoint.host,
            port: endpoint.port,
            path_style,
            creds,
            region,
            places: HashMap::new(),
            checked: HashSet::new(),
            timeout,
            console,
            prompter,
        })
    }

    /// The region `bucket` is signed for.
    pub fn region_for(&self, bucket: Option<&str>) -> String {
        bucket
            .and_then(|b| self.places.get(b))
            .map(|p| p.region.clone())
            .unwrap_or_else(|| self.region.clone())
    }

    /// Send `call` and hand back a success, or the error it came to.
    pub async fn send(&mut self, call: Call) -> Result<reqwest::Response> {
        let mut call = call;
        match self.execute(&mut call).await? {
            Outcome::Ok(r) => Ok(r),
            Outcome::Failed { status, error } => Err(failure(status, error.as_ref())),
        }
    }

    /// Send `call` and read the whole answer as text. Some S3 calls
    /// (CopyObject, CompleteMultipartUpload) can fail after answering 200,
    /// with the error in the body, so the body is checked for one.
    pub async fn send_text(&mut self, call: Call) -> Result<String> {
        let resp = self.send(call).await?;
        let text = resp.text().await.map_err(|e| transport(&e))?;
        if let Some(err) = xml::parse_error(&text) {
            self.console.received(format!("{}: {}", err.code, err.message));
            return Err(failure(StatusCode::OK, Some(&err)));
        }
        Ok(text)
    }

    /// Learn `bucket`'s region before a request that cannot be sent twice.
    pub async fn ensure_region(&mut self, bucket: &str) -> Result<()> {
        if self.places.contains_key(bucket) || self.checked.contains(bucket) {
            return Ok(());
        }
        let mut call = Call::new(Method::HEAD, Some(bucket), "");
        // Only learning the region matters; a refusal here is left for
        // the real request to report.
        self.execute(&mut call).await?;
        self.checked.insert(bucket.to_string());
        Ok(())
    }

    /// Send `call`, coping with untrusted certificates, wrong regions and
    /// passing server trouble, and report every attempt to the console.
    pub async fn execute(&mut self, call: &mut Call) -> Result<Outcome> {
        let mut asked_trust = false;
        let mut moved_region = false;
        let mut server_retries = 0u32;
        loop {
            let sent = self.attempt(call).await;
            let resp = match sent {
                Ok(r) => r,
                Err(e) => {
                    if let Some(rejected) = self.tls.as_ref().and_then(Tls::take_rejection) {
                        if asked_trust || !call.payload.repeatable() {
                            return Err(untrusted());
                        }
                        asked_trust = true;
                        if !tls::ask_to_trust(&self.host, &rejected, self.prompter.as_ref(), &self.console).await {
                            return Err(untrusted());
                        }
                        self.rebuild()?;
                        continue;
                    }
                    if call.progress.as_ref().is_some_and(Progress::cancelled) {
                        self.console.info(i18n("Cancelled"));
                        return Err(Error::cancelled());
                    }
                    let err = transport(&e);
                    self.console.error(err.message.clone());
                    return Err(err);
                }
            };
            let status = resp.status();
            if status.is_success() || status == StatusCode::NOT_MODIFIED {
                self.console.received(status_line(status));
                return Ok(Outcome::Ok(resp));
            }
            let header_region = resp
                .headers()
                .get("x-amz-bucket-region")
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            let text = if call.method == Method::HEAD {
                String::new()
            } else {
                resp.text().await.unwrap_or_default()
            };
            let error = xml::parse_error(&text);
            match &error {
                Some(e) if !e.message.is_empty() => {
                    self.console
                        .received(format!("{}: {}: {}", status_line(status), e.code, e.message))
                }
                Some(e) => self.console.received(format!("{}: {}", status_line(status), e.code)),
                None => self.console.received(status_line(status)),
            }
            if !moved_region && call.payload.repeatable() {
                if let Some(region) = wrong_region(status, error.as_ref(), header_region.as_deref()) {
                    if region != self.region_for(call.bucket.as_deref()) {
                        moved_region = true;
                        self.move_to(call.bucket.as_deref(), &region);
                        continue;
                    }
                }
            }
            if status.is_server_error() && server_retries < 2 && call.payload.repeatable() {
                server_retries += 1;
                self.console.info(i18n("The server is busy; trying again"));
                tokio::time::sleep(Duration::from_millis(500 * u64::from(server_retries))).await;
                continue;
            }
            return Ok(Outcome::Failed { status, error });
        }
    }

    /// Sign for `region` from now on, for `bucket` or (without one) for
    /// everything else.
    fn move_to(&mut self, bucket: Option<&str>, region: &str) {
        match bucket {
            Some(b) => {
                self.console.info(i18n_f(
                    "The bucket “{bucket}” is in region {region}; signing for that region from now on",
                    &[("bucket", b), ("region", region)],
                ));
                // AWS answers for a bucket only from its own region's
                // endpoint once path-style or a regional endpoint is in
                // play; other services keep a single endpoint.
                let host = self.regional_host(region);
                self.places.insert(
                    b.to_string(),
                    Place {
                        region: region.to_string(),
                        host,
                    },
                );
            }
            None => {
                self.console.info(i18n_f(
                    "The server expects region {region}; signing for that region from now on",
                    &[("region", region)],
                ));
                self.region = region.to_string();
            }
        }
    }

    /// Remember a new bucket's region, so the first request to it is
    /// signed right.
    pub fn set_place(&mut self, bucket: &str, region: &str) {
        if region != self.region {
            let host = self.regional_host(region);
            self.places.insert(
                bucket.to_string(),
                Place {
                    region: region.to_string(),
                    host,
                },
            );
        }
    }

    /// AWS's endpoint for `region`, when the site is on AWS.
    fn regional_host(&self, region: &str) -> Option<String> {
        if !is_aws(&self.host) {
            return None;
        }
        Some(if self.host.to_ascii_lowercase().ends_with(".cn") {
            format!("s3.{region}.amazonaws.com.cn")
        } else {
            format!("s3.{region}.amazonaws.com")
        })
    }

    fn rebuild(&mut self) -> Result<()> {
        if self.tls.is_some() {
            // Built afresh so the newly trusted fingerprint is pinned.
            self.tls = Some(Tls::for_host(&self.host, self.verify_tls));
        }
        self.http = build_http(self.tls.as_ref(), self.timeout)?;
        Ok(())
    }

    /// Where a request about `bucket` and `key` goes: the region to sign
    /// for, the authority (host and any port), and the encoded path.
    /// Virtual-hosted (`bucket.host/key`) unless the site asks for path
    /// style or the bucket cannot be a host name.
    fn locate(&self, bucket: Option<&str>, key: &str) -> (String, String, String) {
        let place = bucket.and_then(|b| self.places.get(b));
        let region = place.map(|p| p.region.clone()).unwrap_or_else(|| self.region.clone());
        let base_host = place
            .and_then(|p| p.host.clone())
            .unwrap_or_else(|| self.host.clone());
        let (host, path) = match bucket {
            None => (base_host, "/".to_string()),
            Some(b) if self.path_style || self.is_ip() || !dns_safe(b) => {
                let path = if key.is_empty() { b.to_string() } else { format!("{b}/{key}") };
                (base_host, s3_sign::encode_path(&path))
            }
            Some(b) => (format!("{b}.{base_host}"), s3_sign::encode_path(key)),
        };
        let authority = match self.port {
            Some(p) => format!("{host}:{p}"),
            None => host,
        };
        (region, authority, path)
    }

    /// One try at `call`: address it, sign it, log it and send it.
    async fn attempt(&mut self, call: &mut Call) -> reqwest::Result<reqwest::Response> {
        let (region, authority, path) = self.locate(call.bucket.as_deref(), &call.key);
        let query = s3_sign::canonical_query(&call.query);
        let scheme = if self.https { "https" } else { "http" };
        let url = if query.is_empty() {
            format!("{scheme}://{authority}{path}")
        } else {
            format!("{scheme}://{authority}{path}?{query}")
        };

        let now = chrono::Utc::now();
        let mut signed = vec![
            ("host".to_string(), authority.clone()),
            ("x-amz-date".to_string(), s3_sign::amz_date(now)),
            ("x-amz-content-sha256".to_string(), call.payload_hash.clone()),
        ];
        signed.extend(call.headers.iter().cloned());

        self.console.sent(call.describe());

        let mut req = self.http.request(call.method.clone(), &url);
        // reqwest writes the Host header itself, from the same authority.
        for (k, v) in signed.iter().filter(|(k, _)| k != "host") {
            req = req.header(k.as_str(), v.as_str());
        }
        if let Some(creds) = &self.creds {
            let auth = s3_sign::authorization(
                creds,
                &region,
                "s3",
                now,
                &s3_sign::Request {
                    method: call.method.as_str(),
                    path: &path,
                    query: &call.query,
                    headers: &signed,
                    payload_hash: &call.payload_hash,
                },
            );
            req = req.header("authorization", auth);
        }
        req = match &mut call.payload {
            Payload::Empty => {
                if matches!(call.method, Method::PUT | Method::POST) {
                    // S3 refuses a PUT or POST without a length (411).
                    req.header("content-length", "0")
                } else {
                    req
                }
            }
            Payload::Bytes(data) => req.body(data.clone()),
            Payload::Part {
                data,
                progress,
                counted,
            } => {
                // A part sent again is counted again; take the last try's
                // share back off first.
                let before = counted.swap(0, Ordering::Relaxed);
                progress.bytes.fetch_sub(before, Ordering::Relaxed);
                req.header("content-length", data.len().to_string())
                    .body(counted_body(data.clone(), progress.clone(), counted.clone()))
            }
            Payload::Stream(body, len) => {
                let len = *len;
                match body.take() {
                    Some(b) => req.header("content-length", len.to_string()).body(b),
                    None => req.header("content-length", "0"),
                }
            }
        };
        req.send().await
    }

    fn is_ip(&self) -> bool {
        self.host.trim_matches(|c| c == '[' || c == ']').parse::<IpAddr>().is_ok()
            || self.host.eq_ignore_ascii_case("localhost")
    }
}

/// A part's bytes as a stream the socket pulls from, counting each chunk
/// into the progress as it goes and stopping when the transfer is
/// cancelled.
fn counted_body(data: Arc<Vec<u8>>, progress: Progress, counted: Arc<AtomicU64>) -> reqwest::Body {
    const CHUNK: usize = 64 * 1024;
    let len = data.len();
    let stream = futures::stream::iter((0..len).step_by(CHUNK)).map(move |start| {
        if progress.cancelled() {
            return Err(std::io::Error::other("cancelled"));
        }
        let end = (start + CHUNK).min(len);
        let n = (end - start) as u64;
        progress.add(n);
        counted.fetch_add(n, Ordering::Relaxed);
        Ok::<_, std::io::Error>(data[start..end].to_vec())
    });
    reqwest::Body::wrap_stream(stream)
}

fn build_http(tls: Option<&Tls>, timeout: Duration) -> Result<reqwest::Client> {
    let mut b = reqwest::Client::builder()
        .user_agent(concat!("Cargo/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(timeout)
        .read_timeout(timeout)
        .http1_only()
        .pool_idle_timeout(Duration::from_secs(50));
    if let Some(tls) = tls {
        let mut config = (*tls.config).clone();
        // S3 speaks HTTP/1.1; saying so up front keeps a server that
        // offers HTTP/2 from picking it.
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        b = b.use_preconfigured_tls(config);
    }
    b.build()
        .map_err(|e| Error::connection(i18n_f("Could not set up HTTPS: {error}", &[("error", &e.to_string())])))
}

/// The region a refusal says the bucket is in, when the refusal is about
/// the region: a 301 PermanentRedirect, a 400 AuthorizationHeaderMalformed,
/// a 307 TemporaryRedirect, or a bare HEAD answer with the region header.
fn wrong_region(status: StatusCode, error: Option<&ErrorBody>, header: Option<&str>) -> Option<String> {
    let about_region = match error {
        Some(e) => matches!(
            e.code.as_str(),
            "PermanentRedirect" | "AuthorizationHeaderMalformed" | "TemporaryRedirect" | "IllegalLocationConstraintException"
        ),
        None => matches!(status.as_u16(), 301 | 307 | 400),
    };
    if !about_region {
        return None;
    }
    error
        .and_then(|e| e.region.clone())
        .or_else(|| header.map(str::to_string))
        .filter(|r| !r.is_empty())
}

pub fn status_line(status: StatusCode) -> String {
    match status.canonical_reason() {
        Some(reason) => format!("{} {reason}", status.as_u16()),
        None => status.as_u16().to_string(),
    }
}

fn untrusted() -> Error {
    Error::new(
        ErrorKind::Untrusted,
        i18n("The server's certificate was not trusted, so the connection was not made."),
    )
}

/// A network failure in words: the innermost cause says the most
/// ("connection refused") where reqwest's own message only names the URL.
pub fn transport(e: &reqwest::Error) -> Error {
    if e.is_timeout() {
        return Error::connection(i18n("The server did not answer in time."));
    }
    let mut cause: &dyn std::error::Error = e;
    while let Some(inner) = cause.source() {
        cause = inner;
    }
    let detail = cause.to_string();
    if e.is_connect() {
        Error::connection(i18n_f("Could not connect: {error}", &[("error", &detail)]))
    } else {
        Error::connection(i18n_f("The connection failed: {error}", &[("error", &detail)]))
    }
}

/// A refusal as an [`Error`], sorted by what the user can do about it.
pub fn failure(status: StatusCode, error: Option<&ErrorBody>) -> Error {
    let message = error.map(|e| e.message.clone()).unwrap_or_default();
    let detail = |fallback: String| if message.is_empty() { fallback } else { message.clone() };
    if let Some(e) = error {
        match e.code.as_str() {
            "InvalidAccessKeyId" => {
                return Error::auth(i18n("The server does not know this access key ID."));
            }
            "SignatureDoesNotMatch" => {
                return Error::auth(i18n(
                    "The secret access key does not match the access key ID (the server could not verify the request signature).",
                ));
            }
            "InvalidToken" | "ExpiredToken" | "TokenRefreshRequired" => {
                return Error::auth(detail(i18n("The credentials have expired.")));
            }
            "AccessDenied" | "AllAccessDisabled" | "AccountProblem" | "InvalidObjectState" => {
                return Error::new(
                    ErrorKind::Permission,
                    i18n_f("Access denied: {message}", &[("message", &detail(e.code.clone()))]),
                );
            }
            "NoSuchBucket" => {
                return Error::not_found(i18n("There is no bucket with that name."));
            }
            "NoSuchKey" | "NoSuchUpload" => {
                return Error::not_found(i18n("No such file or folder."));
            }
            "RequestTimeTooSkewed" => {
                return Error::protocol(i18n(
                    "This computer's clock is too far from the server's; correct the time and try again.",
                ));
            }
            "BucketNotEmpty" => return Error::protocol(i18n("The bucket is not empty.")),
            "BucketAlreadyExists" => {
                return Error::protocol(i18n(
                    "That bucket name is already taken; bucket names are shared by every account on the service.",
                ));
            }
            "BucketAlreadyOwnedByYou" => {
                return Error::protocol(i18n("You already have a bucket with that name."));
            }
            "InvalidBucketName" => {
                return Error::protocol(i18n(
                    "That is not a valid bucket name: use 3 to 63 lowercase letters, digits, dots and hyphens.",
                ));
            }
            "EntityTooLarge" => {
                return Error::protocol(detail(i18n("The file is too large for this operation.")));
            }
            "" => {}
            code => {
                let text = if message.is_empty() {
                    code.to_string()
                } else {
                    format!("{code}: {message}")
                };
                return match status.as_u16() {
                    403 => Error::new(ErrorKind::Permission, text),
                    404 => Error::not_found(text),
                    _ => Error::protocol(text),
                };
            }
        }
    }
    match status.as_u16() {
        401 => Error::auth(i18n("The server turned down the credentials.")),
        403 => Error::new(ErrorKind::Permission, i18n("Access denied.")),
        404 => Error::not_found(i18n("No such file or folder.")),
        _ => Error::protocol(i18n_f(
            "The server answered {status}.",
            &[("status", &status_line(status))],
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_host_field() {
        let e = parse_endpoint("s3.amazonaws.com", 0).unwrap();
        assert!(e.https);
        assert_eq!(e.host, "s3.amazonaws.com");
        assert_eq!(e.port, None);
        let e = parse_endpoint("http://127.0.0.1:9000", 0).unwrap();
        assert!(!e.https);
        assert_eq!((e.host.as_str(), e.port), ("127.0.0.1", Some(9000)));
        let e = parse_endpoint("HTTP://localhost/", 9000).unwrap();
        assert_eq!((e.https, e.port), (false, Some(9000)));
        let e = parse_endpoint("http://minio.lan", 0).unwrap();
        assert_eq!(e.port, None);
        let e = parse_endpoint("https://s3.example.com", 8443).unwrap();
        assert_eq!(e.port, Some(8443));
        assert!(parse_endpoint("", 0).is_err());
    }

    #[test]
    fn guesses_regions_from_endpoints() {
        assert_eq!(region_from_host("s3.amazonaws.com"), None);
        assert_eq!(region_from_host("s3.eu-west-1.amazonaws.com").as_deref(), Some("eu-west-1"));
        assert_eq!(region_from_host("s3-ap-southeast-2.amazonaws.com").as_deref(), Some("ap-southeast-2"));
        assert_eq!(region_from_host("s3.dualstack.us-gov-west-1.amazonaws.com").as_deref(), Some("us-gov-west-1"));
        assert_eq!(region_from_host("s3.us-west-004.backblazeb2.com").as_deref(), Some("us-west-004"));
        assert_eq!(region_from_host("s3.eu-central-1.wasabisys.com").as_deref(), Some("eu-central-1"));
        assert_eq!(region_from_host("nyc3.digitaloceanspaces.com").as_deref(), Some("nyc3"));
        assert_eq!(region_from_host("abc123.r2.cloudflarestorage.com").as_deref(), Some("auto"));
        assert_eq!(region_from_host("127.0.0.1"), None);
    }

    #[test]
    fn learns_regions_only_from_region_errors() {
        let malformed = ErrorBody {
            code: "AuthorizationHeaderMalformed".into(),
            region: Some("eu-west-1".into()),
            ..ErrorBody::default()
        };
        assert_eq!(
            wrong_region(StatusCode::BAD_REQUEST, Some(&malformed), None).as_deref(),
            Some("eu-west-1")
        );
        let redirect = ErrorBody {
            code: "PermanentRedirect".into(),
            ..ErrorBody::default()
        };
        assert_eq!(
            wrong_region(StatusCode::MOVED_PERMANENTLY, Some(&redirect), Some("ap-south-1")).as_deref(),
            Some("ap-south-1")
        );
        assert_eq!(wrong_region(StatusCode::MOVED_PERMANENTLY, None, Some("us-west-2")).as_deref(), Some("us-west-2"));
        assert_eq!(wrong_region(StatusCode::FORBIDDEN, None, Some("us-west-2")), None);
    }

    #[test]
    fn sorts_failures() {
        let e = |code: &str| ErrorBody {
            code: code.into(),
            message: "m".into(),
            ..ErrorBody::default()
        };
        assert_eq!(failure(StatusCode::FORBIDDEN, Some(&e("InvalidAccessKeyId"))).kind, ErrorKind::Auth);
        assert_eq!(failure(StatusCode::FORBIDDEN, Some(&e("SignatureDoesNotMatch"))).kind, ErrorKind::Auth);
        assert_eq!(failure(StatusCode::FORBIDDEN, Some(&e("AccessDenied"))).kind, ErrorKind::Permission);
        assert_eq!(failure(StatusCode::NOT_FOUND, Some(&e("NoSuchKey"))).kind, ErrorKind::NotFound);
        assert_eq!(failure(StatusCode::NOT_FOUND, Some(&e("NoSuchBucket"))).kind, ErrorKind::NotFound);
        assert_eq!(failure(StatusCode::NOT_FOUND, None).kind, ErrorKind::NotFound);
        assert_eq!(failure(StatusCode::CONFLICT, Some(&e("Odd"))).message, "Odd: m");
    }

    #[test]
    fn describes_calls_path_style() {
        let c = Call::new(Method::GET, Some("bucket"), "")
            .query("list-type", "2")
            .query("prefix", "a/");
        assert_eq!(c.describe(), "GET /bucket?list-type=2&prefix=a%2F");
        let c = Call::new(Method::DELETE, Some("b"), "x y/z+1");
        assert_eq!(c.describe(), "DELETE /b/x%20y/z%2B1");
        assert_eq!(Call::new(Method::GET, None, "").describe(), "GET /");
    }

    fn test_client(host_field: &str, path_style: bool) -> Client {
        Client::new(
            parse_endpoint(host_field, 0).unwrap(),
            path_style,
            Some(Credentials {
                access_key: "AKID".into(),
                secret_key: "secret".into(),
            }),
            "us-east-1".into(),
            true,
            Duration::from_secs(5),
            Console::new("test"),
            Arc::new(crate::runtime::FixedPrompter {
                trust: false,
                secret: None,
            }),
        )
        .unwrap()
    }

    #[test]
    fn addresses_buckets() {
        let c = test_client("s3.amazonaws.com", false);
        let at = |b: Option<&str>, k: &str| {
            let (_, authority, path) = c.locate(b, k);
            (authority, path)
        };
        assert_eq!(at(None, ""), ("s3.amazonaws.com".into(), "/".into()));
        assert_eq!(
            at(Some("my-bucket"), "a b/c+d"),
            ("my-bucket.s3.amazonaws.com".into(), "/a%20b/c%2Bd".into())
        );
        // Dots would break the wildcard certificate: path style.
        assert_eq!(at(Some("my.bucket"), "k"), ("s3.amazonaws.com".into(), "/my.bucket/k".into()));

        let c = test_client("http://127.0.0.1:9000", false);
        assert_eq!(c.locate(Some("b"), "k").1, "127.0.0.1:9000");
        assert_eq!(c.locate(Some("b"), "k").2, "/b/k");

        let c = test_client("minio.lan:9000", true);
        assert_eq!(c.locate(Some("b"), "").1, "minio.lan:9000");
        assert_eq!(c.locate(Some("b"), "").2, "/b");
    }

    /// A stand-in server that insists bucket "b1" is signed for
    /// eu-central-1 (as AWS does, with AuthorizationHeaderMalformed) and
    /// answers a HEAD of "b2" with a bare 301 and the region header.
    /// Records each request as "METHOD path region".
    async fn region_server() -> (u16, Arc<std::sync::Mutex<Vec<String>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { return };
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match sock.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&buf).to_string();
                let mut first = head.lines().next().unwrap_or("").split(' ');
                let method = first.next().unwrap_or("").to_string();
                let path = first.next().unwrap_or("").to_string();
                let region = head
                    .lines()
                    .find(|l| l.to_ascii_lowercase().starts_with("authorization:"))
                    .and_then(|l| l.split('/').nth(2))
                    .unwrap_or("")
                    .to_string();
                log.lock().unwrap().push(format!("{method} {path} {region}"));
                let reply = if path.starts_with("/b1") && region != "eu-central-1" {
                    let body = "<Error><Code>AuthorizationHeaderMalformed</Code><Message>wrong region</Message>\
                                <Region>eu-central-1</Region></Error>";
                    format!(
                        "HTTP/1.1 400 Bad Request\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                } else if path.starts_with("/b2") && region != "ap-south-1" {
                    "HTTP/1.1 301 Moved Permanently\r\nx-amz-bucket-region: ap-south-1\r\n\
                     Content-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_string()
                } else {
                    "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
                };
                let _ = sock.write_all(reply.as_bytes()).await;
            }
        });
        (port, seen)
    }

    #[tokio::test]
    async fn learns_bucket_regions_and_retries() {
        let (port, seen) = region_server().await;
        let mut c = test_client(&format!("http://127.0.0.1:{port}"), true);

        c.send(Call::new(Method::GET, Some("b1"), "").query("list-type", "2"))
            .await
            .unwrap();
        c.send(Call::new(Method::GET, Some("b1"), "k")).await.unwrap();
        c.ensure_region("b2").await.unwrap();
        assert_eq!(c.region_for(Some("b2")), "ap-south-1");
        // Other buckets keep the site's region.
        c.send(Call::new(Method::GET, Some("b3"), "")).await.unwrap();

        assert_eq!(
            *seen.lock().unwrap(),
            vec![
                "GET /b1?list-type=2 us-east-1",
                "GET /b1?list-type=2 eu-central-1",
                "GET /b1/k eu-central-1",
                "HEAD /b2 us-east-1",
                "HEAD /b2 ap-south-1",
                "GET /b3 us-east-1",
            ]
        );
    }
}
