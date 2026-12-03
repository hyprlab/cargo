//! The few XML documents S3 answers with, read into plain structs.
//!
//! The documents are small (a listing page holds at most a thousand keys),
//! so they are read into a little element tree first and picked apart
//! from there, which keeps each parser a handful of lines and indifferent
//! to element order and namespaces.

use quick_xml::events::Event;
use quick_xml::Reader;

/// An element: its local name, its text, and its child elements.
#[derive(Debug, Default)]
pub struct Node {
    pub name: String,
    pub text: String,
    pub children: Vec<Node>,
}

impl Node {
    pub fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }

    pub fn children<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> + 'a {
        self.children.iter().filter(move |c| c.name == name)
    }

    /// The text of the child `name`, if there is one.
    pub fn text_of(&self, name: &str) -> Option<&str> {
        self.child(name).map(|c| c.text.as_str())
    }
}

/// The document's root element.
pub fn parse(text: &str) -> Option<Node> {
    let mut reader = Reader::from_str(text);
    // Keys can start or end with spaces; trimming would change them.
    reader.config_mut().trim_text(false);
    let mut stack: Vec<Node> = vec![Node::default()];
    loop {
        match reader.read_event().ok()? {
            Event::Start(e) => stack.push(Node {
                name: String::from_utf8_lossy(e.local_name().as_ref()).into_owned(),
                ..Node::default()
            }),
            Event::Empty(e) => {
                let node = Node {
                    name: String::from_utf8_lossy(e.local_name().as_ref()).into_owned(),
                    ..Node::default()
                };
                stack.last_mut()?.children.push(node);
            }
            Event::End(_) => {
                let node = stack.pop()?;
                stack.last_mut()?.children.push(node);
            }
            Event::Text(t) => {
                let s = t.unescape().ok()?;
                stack.last_mut()?.text.push_str(&s);
            }
            Event::CData(t) => {
                stack.last_mut()?.text.push_str(&String::from_utf8_lossy(&t));
            }
            Event::Eof => break,
            _ => {}
        }
    }
    let mut doc = stack.pop()?;
    doc.children.pop()
}

/// An `<Error>` body.
#[derive(Debug, Default, Clone)]
pub struct ErrorBody {
    pub code: String,
    pub message: String,
    /// The region the bucket lives in, when the error is about signing for
    /// the wrong one.
    pub region: Option<String>,
}

pub fn parse_error(text: &str) -> Option<ErrorBody> {
    let root = parse(text)?;
    if root.name != "Error" {
        return None;
    }
    Some(ErrorBody {
        code: root.text_of("Code").unwrap_or_default().to_string(),
        message: root.text_of("Message").unwrap_or_default().to_string(),
        region: root
            .text_of("Region")
            .filter(|r| !r.is_empty())
            .map(str::to_string),
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Bucket {
    pub name: String,
    pub created: Option<i64>,
}

/// A ListBuckets page and its continuation token.
pub fn parse_buckets(text: &str) -> Option<(Vec<Bucket>, Option<String>)> {
    let root = parse(text)?;
    let buckets = root
        .child("Buckets")
        .map(|b| {
            b.children("Bucket")
                .map(|b| Bucket {
                    name: b.text_of("Name").unwrap_or_default().to_string(),
                    created: b.text_of("CreationDate").and_then(parse_iso8601),
                })
                .filter(|b| !b.name.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let token = root
        .text_of("ContinuationToken")
        .filter(|t| !t.is_empty())
        .map(str::to_string);
    Some((buckets, token))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Object {
    pub key: String,
    pub size: u64,
    pub modified: Option<i64>,
}

/// One ListObjectsV2 page.
#[derive(Debug, Default)]
pub struct ObjectPage {
    pub objects: Vec<Object>,
    pub prefixes: Vec<String>,
    pub next_token: Option<String>,
}

/// A ListObjectsV2 page. Keys and prefixes were asked for with
/// `encoding-type=url` (so a key with characters XML 1.0 cannot carry
/// still arrives), and are decoded here.
pub fn parse_objects(text: &str) -> Option<ObjectPage> {
    let root = parse(text)?;
    if root.name != "ListBucketResult" {
        return None;
    }
    let url_encoded = root.text_of("EncodingType") == Some("url");
    let decode = |s: &str| {
        if url_encoded {
            decode_key(s)
        } else {
            s.to_string()
        }
    };
    let objects = root
        .children("Contents")
        .map(|c| Object {
            key: decode(c.text_of("Key").unwrap_or_default()),
            size: c.text_of("Size").and_then(|s| s.trim().parse().ok()).unwrap_or(0),
            modified: c.text_of("LastModified").and_then(parse_iso8601),
        })
        .collect();
    let prefixes = root
        .children("CommonPrefixes")
        .filter_map(|p| p.text_of("Prefix"))
        .map(decode)
        .collect();
    let truncated = root.text_of("IsTruncated").is_some_and(|t| t.trim() == "true");
    let next_token = root
        .text_of("NextContinuationToken")
        .filter(|t| truncated && !t.is_empty())
        .map(str::to_string);
    Some(ObjectPage {
        objects,
        prefixes,
        next_token,
    })
}

/// A key from a listing made with `encoding-type=url`. S3 encodes these
/// the way HTML forms are, so a `+` stands for a space and a real plus
/// arrives as `%2B` (the AWS SDKs decode them the same way).
pub fn decode_key(s: &str) -> String {
    let spaced = s.replace('+', " ");
    percent_encoding::percent_decode_str(&spaced)
        .decode_utf8_lossy()
        .into_owned()
}

/// The UploadId of a CreateMultipartUpload answer.
pub fn parse_upload_id(text: &str) -> Option<String> {
    parse(text)?
        .text_of("UploadId")
        .filter(|t| !t.is_empty())
        .map(str::to_string)
}

/// The body of a CompleteMultipartUpload request.
pub fn complete_body(etags: &[String]) -> String {
    let mut s = String::from("<CompleteMultipartUpload xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">");
    for (i, etag) in etags.iter().enumerate() {
        s.push_str(&format!(
            "<Part><PartNumber>{}</PartNumber><ETag>{}</ETag></Part>",
            i + 1,
            quick_xml::escape::escape(etag.as_str())
        ));
    }
    s.push_str("</CompleteMultipartUpload>");
    s
}

/// The body of a CreateBucket request outside us-east-1.
pub fn create_bucket_body(region: &str) -> String {
    format!(
        "<CreateBucketConfiguration xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">\
         <LocationConstraint>{}</LocationConstraint></CreateBucketConfiguration>",
        quick_xml::escape::escape(region)
    )
}

/// An ISO 8601 time as S3 writes it ("2009-10-12T17:50:30.000Z"), as
/// seconds since the epoch.
pub fn parse_iso8601(s: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(s.trim())
        .ok()
        .map(|t| t.timestamp())
}

/// An HTTP date ("Wed, 12 Oct 2009 17:50:00 GMT"), as seconds since the
/// epoch.
pub fn parse_http_date(s: &str) -> Option<i64> {
    let s = s.trim();
    if let Ok(t) = chrono::DateTime::parse_from_rfc2822(s) {
        return Some(t.timestamp());
    }
    // chrono refuses a date whose weekday is wrong, which some servers
    // (and AWS's own examples) get wrong; the weekday adds nothing.
    let rest = s.split_once(", ").map_or(s, |(_, r)| r);
    let rest = rest.strip_suffix(" GMT").unwrap_or(rest);
    chrono::NaiveDateTime::parse_from_str(rest, "%d %b %Y %H:%M:%S")
        .ok()
        .map(|t| t.and_utc().timestamp())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_an_error() {
        let e = parse_error(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Error><Code>AuthorizationHeaderMalformed</Code>\
             <Message>the region &apos;us-east-1&apos; is wrong</Message><Region>eu-west-1</Region></Error>",
        )
        .unwrap();
        assert_eq!(e.code, "AuthorizationHeaderMalformed");
        assert_eq!(e.message, "the region 'us-east-1' is wrong");
        assert_eq!(e.region.as_deref(), Some("eu-west-1"));
        assert!(parse_error("<ListBucketResult/>").is_none());
        assert!(parse_error("not xml at all <").is_none());
    }

    #[test]
    fn reads_buckets() {
        let (b, token) = parse_buckets(
            r#"<ListAllMyBucketsResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">
            <Owner><ID>x</ID></Owner><Buckets>
            <Bucket><Name>one</Name><CreationDate>2019-12-11T23:32:47+00:00</CreationDate></Bucket>
            <Bucket><Name>two.dots</Name><CreationDate>2009-10-12T17:50:30.000Z</CreationDate></Bucket>
            </Buckets></ListAllMyBucketsResult>"#,
        )
        .unwrap();
        assert_eq!(b.len(), 2);
        assert_eq!(b[0].name, "one");
        assert_eq!(b[1].created, Some(1255369830));
        assert_eq!(token, None);
    }

    #[test]
    fn reads_an_object_page() {
        let page = parse_objects(
            r#"<?xml version="1.0" encoding="UTF-8"?>
            <ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">
            <Name>b</Name><Prefix>a%2F</Prefix><KeyCount>3</KeyCount><MaxKeys>1000</MaxKeys>
            <Delimiter>%2F</Delimiter><IsTruncated>true</IsTruncated><EncodingType>url</EncodingType>
            <NextContinuationToken>tok&amp;en</NextContinuationToken>
            <Contents><Key>a%2F</Key><Size>0</Size><LastModified>2024-01-02T03:04:05.000Z</LastModified></Contents>
            <Contents><Key>a%2Fhello+world%2B1.txt</Key><Size>12</Size><LastModified>2024-01-02T03:04:05.000Z</LastModified></Contents>
            <CommonPrefixes><Prefix>a%2F%C3%A9t%C3%A9%2F</Prefix></CommonPrefixes>
            </ListBucketResult>"#,
        )
        .unwrap();
        assert_eq!(page.objects.len(), 2);
        assert_eq!(page.objects[1].key, "a/hello world+1.txt");
        assert_eq!(page.objects[1].size, 12);
        assert_eq!(page.objects[1].modified, Some(1704164645));
        assert_eq!(page.prefixes, vec!["a/été/".to_string()]);
        assert_eq!(page.next_token.as_deref(), Some("tok&en"));
    }

    #[test]
    fn keeps_spaces_in_keys() {
        let page = parse_objects(
            "<ListBucketResult><Contents><Key> spaced </Key><Size>1</Size></Contents></ListBucketResult>",
        )
        .unwrap();
        assert_eq!(page.objects[0].key, " spaced ");
    }

    #[test]
    fn writes_request_bodies() {
        let body = complete_body(&["\"abc\"".into(), "\"def\"".into()]);
        assert!(body.contains("<Part><PartNumber>2</PartNumber><ETag>&quot;def&quot;</ETag></Part>"));
        assert!(create_bucket_body("eu-west-1").contains("<LocationConstraint>eu-west-1<"));
        assert_eq!(parse_http_date("Mon, 12 Oct 2009 17:50:00 GMT"), Some(1255369800));
        assert_eq!(parse_http_date("Wed, 12 Oct 2009 17:50:00 GMT"), Some(1255369800));
    }
}
