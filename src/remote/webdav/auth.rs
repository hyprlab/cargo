//! Signing in, once a 401 has said how: Basic, or Digest (RFC 7616),
//! picked from the server's WWW-Authenticate challenges.

use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine;
use reqwest::header::HeaderValue;
use reqwest::{Method, Response};

use super::WebDavBackend;
use crate::i18n::i18n_f;
use crate::remote::{Error, Result};

/// What goes in the Authorization header, once the server has said.
pub enum Auth {
    /// Not asked for yet, or not needed.
    None,
    /// The whole header value, "Basic dXNlcjpwYXNz".
    Basic(String),
    Digest(Digest),
}

impl WebDavBackend {
    /// The Authorization header for a request, if the server has asked
    /// for one.
    pub(super) fn authorization(&mut self, method: &Method, target: &str) -> Option<HeaderValue> {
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
    pub(super) fn auth_note(&self) -> Option<&'static str> {
        match self.auth {
            Auth::None => None,
            Auth::Basic(_) => Some("Authorization: Basic ********"),
            Auth::Digest(_) => Some("Authorization: Digest ********"),
        }
    }

    /// Pick how to sign in from a 401's challenges. True when there is
    /// something new to try.
    pub(super) async fn answer_challenge(&mut self, resp: &Response) -> Result<bool> {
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
pub struct Digest {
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
}
