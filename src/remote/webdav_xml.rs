//! WebDAV multistatus parsing, and the href and date handling around it.
//!
//! Servers disagree on everything a PROPFIND answer can vary in: the
//! namespace prefix (`D:`, `d:`, `a:`, `lp1:` for Apache's live properties,
//! or a default namespace with no prefix at all), absolute URLs or bare
//! paths in `href`, how much of a name they percent-encode, and the date
//! format. Matching on the resolved `DAV:` namespace rather than on prefixes
//! is what makes one parser work for all of them.

use quick_xml::events::Event;
use quick_xml::name::{Namespace, ResolveResult};
use quick_xml::NsReader;

use super::path;
use super::Entry;

const DAV: &[u8] = b"DAV:";

/// One `<response>` of a multistatus body, with the properties that came
/// back with a 2xx status.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DavResponse {
    /// The href exactly as the server sent it.
    pub href: String,
    /// `<resourcetype>` held `<collection/>`.
    pub is_collection: bool,
    /// `<resourcetype>` was reported at all, so its emptiness means "a file".
    pub has_resourcetype: bool,
    pub content_length: Option<u64>,
    /// Seconds since the Unix epoch, UTC.
    pub last_modified: Option<i64>,
    /// False when the response as a whole carried a non-2xx status (a
    /// member the server lists but cannot describe).
    pub ok: bool,
}

/// The properties a listing asks for. Asking for only these (rather than
/// `<allprop/>`) keeps Nextcloud and SharePoint from computing expensive
/// ones such as quota or checksums for every file.
pub const PROPFIND_BODY: &str = concat!(
    r#"<?xml version="1.0" encoding="utf-8"?>"#,
    r#"<D:propfind xmlns:D="DAV:"><D:prop>"#,
    r#"<D:resourcetype/><D:getcontentlength/><D:getlastmodified/>"#,
    r#"</D:prop></D:propfind>"#,
);

/// Which DAV: element the parser is inside, as far as it matters.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    None,
    Href,
    Status,
    PropstatStatus,
    ContentLength,
    LastModified,
}

/// The properties of one `<propstat>`, held until its status is known
/// (usually after the properties, but IIS sends it first). A propstat with
/// no status line at all is taken as a success.
#[derive(Default)]
struct Pending {
    is_collection: bool,
    has_resourcetype: bool,
    content_length: Option<u64>,
    last_modified: Option<i64>,
    ok: bool,
}

/// Parse a `207 Multi-Status` body.
pub fn parse_multistatus(xml: &[u8]) -> Result<Vec<DavResponse>, String> {
    let mut reader = NsReader::from_reader(xml);
    reader.config_mut().trim_text(true);
    let mut out = Vec::new();
    let mut buf = Vec::new();
    let mut current: Option<DavResponse> = None;
    let mut propstat: Option<Pending> = None;
    let mut in_resourcetype = false;
    let mut field = Field::None;
    let mut text = String::new();
    let mut saw_multistatus = false;

    loop {
        let (ns, event) = reader
            .read_resolved_event_into(&mut buf)
            .map_err(|e| e.to_string())?;
        let is_dav = matches!(ns, ResolveResult::Bound(Namespace(n)) if n == DAV);
        // An empty element gets no End event, so it must not open a text
        // field or the resourcetype scope.
        let is_empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(e) | Event::Empty(e) if is_dav => {
                let local = e.local_name();
                match local.as_ref() {
                    b"multistatus" => saw_multistatus = true,
                    b"response" => {
                        current = Some(DavResponse {
                            ok: true,
                            ..DavResponse::default()
                        })
                    }
                    b"propstat" => {
                        propstat = Some(Pending {
                            ok: true,
                            ..Pending::default()
                        })
                    }
                    b"resourcetype" => {
                        if let Some(p) = propstat.as_mut() {
                            p.has_resourcetype = true;
                        }
                        in_resourcetype = !is_empty;
                    }
                    b"collection" if in_resourcetype => {
                        if let Some(p) = propstat.as_mut() {
                            p.is_collection = true;
                        }
                    }
                    _ if is_empty => {}
                    b"href" if current.is_some() && propstat.is_none() => field = Field::Href,
                    b"status" if propstat.is_some() => field = Field::PropstatStatus,
                    b"status" if current.is_some() => field = Field::Status,
                    b"getcontentlength" if propstat.is_some() => field = Field::ContentLength,
                    b"getlastmodified" if propstat.is_some() => field = Field::LastModified,
                    _ => {}
                }
                text.clear();
            }
            Event::Start(_) | Event::Empty(_) => {}
            Event::Text(t) => {
                if field != Field::None {
                    let s = t.unescape().map_err(|e| e.to_string())?;
                    text.push_str(&s);
                }
            }
            Event::CData(t) => {
                if field != Field::None {
                    text.push_str(&String::from_utf8_lossy(&t.into_inner()));
                }
            }
            Event::End(e) if is_dav => {
                let local = e.local_name();
                match local.as_ref() {
                    b"href" | b"status" | b"getcontentlength" | b"getlastmodified" => {
                        let value = text.trim();
                        match field {
                            Field::Href => {
                                if let Some(r) = current.as_mut() {
                                    r.href = value.to_string();
                                }
                            }
                            Field::Status => {
                                if let Some(r) = current.as_mut() {
                                    r.ok = status_ok(value);
                                }
                            }
                            Field::PropstatStatus => {
                                if let Some(p) = propstat.as_mut() {
                                    p.ok = status_ok(value);
                                }
                            }
                            Field::ContentLength => {
                                if let Some(p) = propstat.as_mut() {
                                    p.content_length = value.parse().ok();
                                }
                            }
                            Field::LastModified => {
                                if let Some(p) = propstat.as_mut() {
                                    p.last_modified = parse_http_date(value);
                                }
                            }
                            Field::None => {}
                        }
                        field = Field::None;
                        text.clear();
                    }
                    b"resourcetype" => in_resourcetype = false,
                    b"propstat" => {
                        // Properties the server could not report come back
                        // in a propstat of their own with a 404 status;
                        // only the successful one describes the resource.
                        if let (Some(p), Some(r)) = (propstat.take(), current.as_mut()) {
                            if p.ok {
                                r.is_collection |= p.is_collection;
                                r.has_resourcetype |= p.has_resourcetype;
                                r.content_length = r.content_length.or(p.content_length);
                                r.last_modified = r.last_modified.or(p.last_modified);
                            }
                        }
                    }
                    b"response" => {
                        if let Some(r) = current.take() {
                            if !r.href.is_empty() {
                                out.push(r);
                            }
                        }
                    }
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    if !saw_multistatus {
        return Err("no DAV:multistatus element".into());
    }
    Ok(out)
}

/// "HTTP/1.1 200 OK" is a success; a missing or unreadable code is taken as
/// one too, since some servers leave the line out.
fn status_ok(line: &str) -> bool {
    line.split_whitespace()
        .nth(1)
        .and_then(|c| c.parse::<u16>().ok())
        .is_none_or(|c| (200..300).contains(&c))
}

/// A `getlastmodified` value as seconds since the epoch. RFC 1123 is what
/// the standard asks for; RFC 850, asctime and ISO 8601 turn up from
/// servers that build the value by hand.
pub fn parse_http_date(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(d) = chrono::DateTime::parse_from_rfc2822(s) {
        return Some(d.timestamp());
    }
    if let Ok(d) = chrono::DateTime::parse_from_rfc3339(s) {
        return Some(d.timestamp());
    }
    // The zone is GMT in every HTTP date, so it is dropped before the
    // naive formats.
    let bare = s
        .trim_end_matches("GMT")
        .trim_end_matches("UTC")
        .trim_end_matches('Z')
        .trim();
    for fmt in [
        "%A, %d-%b-%y %H:%M:%S",
        "%a, %d-%b-%Y %H:%M:%S",
        "%a %b %e %H:%M:%S %Y",
        "%a, %d %b %Y %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
    ] {
        if let Ok(d) = chrono::NaiveDateTime::parse_from_str(bare, fmt) {
            return Some(d.and_utc().timestamp());
        }
    }
    None
}

/// The decoded absolute path an href names. An href is either a full URL
/// ("https://host/dav/a%20b") or an absolute path ("/dav/a%20b"); either
/// way only the path matters, since a server only ever answers about
/// itself.
pub fn href_path(href: &str) -> String {
    let mut rest = href.trim();
    if let Some(i) = rest.find("://") {
        let after = &rest[i + 3..];
        rest = match after.find('/') {
            Some(j) => &after[j..],
            None => "/",
        };
    }
    // A query or fragment is not part of the resource's name.
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    let decoded = percent_encoding::percent_decode_str(rest)
        .decode_utf8_lossy()
        .into_owned();
    if decoded.starts_with('/') {
        decoded
    } else {
        format!("/{decoded}")
    }
}

/// Two server paths name the same resource: equal once normalized, which
/// makes a trailing slash or a doubled one irrelevant.
pub fn same_path(a: &str, b: &str) -> bool {
    path::normalize(a) == path::normalize(b)
}

/// The members of the folder at `dir` (a decoded server path, the base
/// included), from a Depth 1 answer. The folder's own entry is left out.
pub fn entries(responses: &[DavResponse], dir: &str) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    let mut own_seen = false;
    for r in responses {
        let p = href_path(&r.href);
        if !own_seen && is_own(&p, dir) {
            own_seen = true;
            continue;
        }
        if !r.ok {
            continue;
        }
        let name = path::name(&p).to_string();
        if name.is_empty() || name == "." || name == ".." {
            continue;
        }
        // The same member twice (a server listing both "a" and "a/") is
        // one entry.
        if out.iter().any(|e| e.name == name) {
            continue;
        }
        out.push(to_entry(r, name));
    }
    out
}

/// The folder's own response. Servers that normalize case (IIS) can echo
/// the folder in a different case than it was asked for.
fn is_own(p: &str, dir: &str) -> bool {
    same_path(p, dir) || path::normalize(p).to_lowercase() == path::normalize(dir).to_lowercase()
}

/// An entry from a response, named `name`.
pub fn to_entry(r: &DavResponse, name: String) -> Entry {
    // Without a resourcetype, a trailing slash on the href is the only
    // sign of a folder some minimal servers give.
    let is_dir = r.is_collection || (!r.has_resourcetype && r.href.ends_with('/'));
    Entry {
        name,
        is_dir,
        size: if is_dir { None } else { r.content_length },
        modified: r.last_modified,
        ..Entry::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const APACHE: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<D:multistatus xmlns:D="DAV:" xmlns:ns0="DAV:">
<D:response xmlns:lp1="DAV:" xmlns:lp2="http://apache.org/dav/props/">
<D:href>/dav/docs/</D:href>
<D:propstat>
<D:prop>
<lp1:resourcetype><D:collection/></lp1:resourcetype>
<lp1:getlastmodified>Tue, 05 Mar 2024 10:15:30 GMT</lp1:getlastmodified>
</D:prop>
<D:status>HTTP/1.1 200 OK</D:status>
</D:propstat>
<D:propstat>
<D:prop>
<D:getcontentlength/>
</D:prop>
<D:status>HTTP/1.1 404 Not Found</D:status>
</D:propstat>
</D:response>
<D:response xmlns:lp1="DAV:" xmlns:lp2="http://apache.org/dav/props/">
<D:href>/dav/docs/report%202024.pdf</D:href>
<D:propstat>
<D:prop>
<lp1:resourcetype/>
<lp1:getcontentlength>48213</lp1:getcontentlength>
<lp1:getlastmodified>Mon, 04 Mar 2024 08:00:00 GMT</lp1:getlastmodified>
</D:prop>
<D:status>HTTP/1.1 200 OK</D:status>
</D:propstat>
</D:response>
<D:response xmlns:lp1="DAV:" xmlns:lp2="http://apache.org/dav/props/">
<D:href>/dav/docs/sub/</D:href>
<D:propstat>
<D:prop>
<lp1:resourcetype><D:collection/></lp1:resourcetype>
<lp1:getlastmodified>Mon, 04 Mar 2024 08:00:00 GMT</lp1:getlastmodified>
</D:prop>
<D:status>HTTP/1.1 200 OK</D:status>
</D:propstat>
</D:response>
</D:multistatus>"#;

    const NEXTCLOUD: &str = r#"<?xml version="1.0"?>
<d:multistatus xmlns:d="DAV:" xmlns:s="http://sabredav.org/ns" xmlns:oc="http://owncloud.org/ns" xmlns:nc="http://nextcloud.org/ns"><d:response><d:href>/remote.php/dav/files/me/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype><d:getlastmodified>Wed, 06 Mar 2024 12:00:00 GMT</d:getlastmodified></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat><d:propstat><d:prop><d:getcontentlength/></d:prop><d:status>HTTP/1.1 404 Not Found</d:status></d:propstat></d:response><d:response><d:href>/remote.php/dav/files/me/Photos/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype><d:getlastmodified>Wed, 06 Mar 2024 12:00:00 GMT</d:getlastmodified></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat><d:propstat><d:prop><d:getcontentlength/></d:prop><d:status>HTTP/1.1 404 Not Found</d:status></d:propstat></d:response><d:response><d:href>/remote.php/dav/files/me/Caf%c3%a9%20menu.md</d:href><d:propstat><d:prop><d:resourcetype/><d:getcontentlength>1095</d:getcontentlength><d:getlastmodified>Thu, 07 Mar 2024 09:30:00 GMT</d:getlastmodified></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#;

    // nginx with the dav-ext module: absolute URLs are not used, but the
    // default namespace is, with no prefix at all.
    const NGINX: &str = r#"<?xml version="1.0" encoding="utf-8" ?>
<multistatus xmlns="DAV:">
<response><href>/files/</href><propstat><prop><resourcetype><collection/></resourcetype><getlastmodified>Fri, 08 Mar 2024 14:00:00 GMT</getlastmodified></prop><status>HTTP/1.1 200 OK</status></propstat></response>
<response><href>/files/notes.txt</href><propstat><prop><resourcetype></resourcetype><getcontentlength>12</getcontentlength><getlastmodified>Fri, 08 Mar 2024 14:01:00 GMT</getlastmodified></prop><status>HTTP/1.1 200 OK</status></propstat></response>
</multistatus>"#;

    // IIS: "a:" for DAV properties under a "D:" document, full URLs in
    // href, an upper-case host, and CDATA in one place.
    const IIS: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<D:multistatus xmlns:D="DAV:"><D:response><D:href>http://Server.example.com/Share/</D:href><D:propstat><D:status>HTTP/1.1 200 OK</D:status><D:prop xmlns:a="DAV:"><a:getcontentlength>0</a:getcontentlength><a:getlastmodified>Sat, 09 Mar 2024 16:00:00 GMT</a:getlastmodified><a:resourcetype><a:collection/></a:resourcetype></D:prop></D:propstat></D:response><D:response><D:href><![CDATA[http://Server.example.com/Share/Big%20File.iso]]></D:href><D:propstat><D:status>HTTP/1.1 200 OK</D:status><D:prop xmlns:a="DAV:"><a:getcontentlength>4700000000</a:getcontentlength><a:getlastmodified>Sat, 09 Mar 2024 16:05:00 GMT</a:getlastmodified><a:resourcetype/></D:prop></D:propstat></D:response></D:multistatus>"#;

    #[test]
    fn apache_with_live_property_prefixes() {
        let r = parse_multistatus(APACHE.as_bytes()).unwrap();
        assert_eq!(r.len(), 3);
        assert!(r[0].is_collection);
        let e = entries(&r, "/dav/docs");
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].name, "report 2024.pdf");
        assert!(!e[0].is_dir);
        assert_eq!(e[0].size, Some(48213));
        assert_eq!(e[0].modified, Some(1709539200));
        assert_eq!(e[0].permissions, None);
        assert_eq!(e[1].name, "sub");
        assert!(e[1].is_dir);
        assert_eq!(e[1].size, None);
    }

    #[test]
    fn nextcloud_lower_case_prefix_and_utf8_escapes() {
        let r = parse_multistatus(NEXTCLOUD.as_bytes()).unwrap();
        // The base asked for with a trailing slash, or without one.
        for dir in ["/remote.php/dav/files/me", "/remote.php/dav/files/me/"] {
            let e = entries(&r, dir);
            assert_eq!(e.len(), 2, "{dir}");
            assert_eq!(e[0].name, "Photos");
            assert!(e[0].is_dir);
            assert_eq!(e[1].name, "Café menu.md");
            assert_eq!(e[1].size, Some(1095));
        }
    }

    #[test]
    fn nginx_default_namespace() {
        let r = parse_multistatus(NGINX.as_bytes()).unwrap();
        let e = entries(&r, "/files/");
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].name, "notes.txt");
        assert!(!e[0].is_dir);
        assert_eq!(e[0].size, Some(12));
    }

    #[test]
    fn iis_full_urls_and_cdata() {
        let r = parse_multistatus(IIS.as_bytes()).unwrap();
        assert_eq!(r.len(), 2);
        let e = entries(&r, "/share");
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].name, "Big File.iso");
        assert_eq!(e[0].size, Some(4_700_000_000));
    }

    #[test]
    fn failed_member_and_not_multistatus() {
        let xml = r#"<D:multistatus xmlns:D="DAV:"><D:response><D:href>/x/</D:href><D:status>HTTP/1.1 200 OK</D:status></D:response><D:response><D:href>/x/locked</D:href><D:status>HTTP/1.1 403 Forbidden</D:status></D:response></D:multistatus>"#;
        let r = parse_multistatus(xml.as_bytes()).unwrap();
        assert!(!r[1].ok);
        assert!(entries(&r, "/x").is_empty());
        assert!(parse_multistatus(b"<html><body>Login</body></html>").is_err());
        assert!(parse_multistatus(b"<D:multistatus xmlns:D=\"DAV:\"><D:response>").is_ok());
    }

    #[test]
    fn foreign_namespace_with_dav_names_is_ignored() {
        let xml = r#"<D:multistatus xmlns:D="DAV:" xmlns:X="urn:x"><D:response><D:href>/a/f</D:href><D:propstat><D:prop><X:getcontentlength>99</X:getcontentlength><D:getcontentlength>5</D:getcontentlength><D:resourcetype/></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response></D:multistatus>"#;
        let r = parse_multistatus(xml.as_bytes()).unwrap();
        assert_eq!(r[0].content_length, Some(5));
    }

    #[test]
    fn hrefs() {
        assert_eq!(href_path("/a%20b/c"), "/a b/c");
        assert_eq!(href_path("https://h:8443/a/%C3%A9/"), "/a/é/");
        assert_eq!(href_path("http://h"), "/");
        assert_eq!(href_path("/a/b?x=1"), "/a/b");
        assert!(same_path("/a/b/", "/a/b"));
        assert!(!same_path("/a/b", "/a/c"));
    }

    #[test]
    fn dates() {
        assert_eq!(
            parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(784111777)
        );
        assert_eq!(
            parse_http_date("Sunday, 06-Nov-94 08:49:37 GMT"),
            Some(784111777)
        );
        assert_eq!(parse_http_date("Sun Nov  6 08:49:37 1994"), Some(784111777));
        assert_eq!(parse_http_date("1994-11-06T08:49:37Z"), Some(784111777));
        assert_eq!(parse_http_date(""), None);
        assert_eq!(parse_http_date("yesterday"), None);
    }
}
