//! What went wrong, as an [`Error`]: a refusal by its status, a network
//! failure by its innermost cause, and an error page cut down to one line
//! for the console and the message.

use super::request::Failed;
use super::WebDavBackend;
use crate::i18n::{i18n, i18n_f};
use crate::remote::{Error, ErrorKind};

impl WebDavBackend {
    /// A refusal as an error, by status.
    /// `shown` is the path as the panes show it.
    pub(super) fn status_error(&self, f: Failed, shown: &str) -> Error {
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
    pub(super) fn net_error(&self, e: reqwest::Error) -> Error {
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
}

pub fn timed_out() -> Error {
    Error::connection(i18n("The server did not answer in time."))
}

/// An error body as one short line: markup, a page's head and its
/// scripts dropped, entities decoded, space collapsed.
pub fn snippet(body: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippets() {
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
