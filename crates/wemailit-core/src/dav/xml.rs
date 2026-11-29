//! XML for DAV: a small, bounded reader of the server's answers into a tree
//! of [`Element`]s, the `multistatus` view of such a tree, and the request
//! bodies WeMailIt sends.
//!
//! The reader is `quick-xml`'s namespace-aware [`NsReader`] (already in the
//! workspace's build through Tauri's `plist`; pure Rust, no other
//! dependencies). On top of it:
//!
//! - a `<!DOCTYPE …>` refuses the document, so no DTD, no external or
//!   internal entities, nothing fetched and nothing expanded;
//! - only the five predefined entities and character references are
//!   resolved; any other `&name;` refuses the document;
//! - the document must be UTF-8 (a BOM is dropped; a declaration naming
//!   another encoding refuses it);
//! - at most [`MAX_DEPTH`] levels, [`MAX_ELEMENTS`] elements and
//!   [`MAX_ATTRIBUTES`] attributes per element; the input itself is bounded by
//!   the response cap of the request that brought it;
//! - names are matched by namespace and local name, never by prefix, so
//!   `D:`, `d:`, `a:` or a default namespace all read the same.
//!
//! Text is kept as the server wrote it (character references resolved, line
//! ends **not** normalised), so item data in a `multiget` answer reaches the
//! store byte for byte as it was in the XML.

use std::fmt::Write as _;

use quick_xml::events::Event;
use quick_xml::name::ResolveResult;
use quick_xml::reader::NsReader;

/// `DAV:` (RFC 4918).
pub(crate) const NS_DAV: &str = "DAV:";
/// `CalDAV` (RFC 4791).
pub(crate) const NS_CALDAV: &str = "urn:ietf:params:xml:ns:caldav";
/// `CardDAV` (RFC 6352).
pub(crate) const NS_CARDDAV: &str = "urn:ietf:params:xml:ns:carddav";
/// The calendar server namespace of `getctag`.
pub(crate) const NS_CALSERVER: &str = "http://calendarserver.org/ns/";
/// Apple's iCal namespace of `calendar-color`.
pub(crate) const NS_APPLE_ICAL: &str = "http://apple.com/ns/ical/";

/// Deepest element nesting read (a `multistatus` needs about ten).
pub(crate) const MAX_DEPTH: usize = 32;
/// Most elements in one document: 16 per `<response>` at
/// [`MAX_RESPONSES`] (a listing member takes 7 to 11).
pub(crate) const MAX_ELEMENTS: usize = 16 * MAX_RESPONSES;
/// Most attributes kept per element (more refuse the document).
pub(crate) const MAX_ATTRIBUTES: usize = 32;
/// Most `<response>` entries read from one `multistatus`: a full listing of
/// a collection at [`super::MAX_ITEMS_PER_COLLECTION`], the collection
/// itself, and a few more.
pub(crate) const MAX_RESPONSES: usize = super::MAX_ITEMS_PER_COLLECTION + 16;

/// The namespaces WeMailIt reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ns {
    Dav,
    CalDav,
    CardDav,
    CalServer,
    AppleIcal,
    /// Any other namespace, or none.
    Other,
}

impl Ns {
    fn of(namespace: &str) -> Self {
        match namespace {
            NS_DAV => Self::Dav,
            NS_CALDAV => Self::CalDav,
            NS_CARDDAV => Self::CardDav,
            NS_CALSERVER => Self::CalServer,
            NS_APPLE_ICAL => Self::AppleIcal,
            _ => Self::Other,
        }
    }
}

/// One element: its namespace, local name, unprefixed attributes, text
/// (all text directly inside it, joined) and children.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Element {
    pub ns: Ns,
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub text: String,
    pub children: Vec<Element>,
}

impl Element {
    /// Whether this is `ns:name`.
    pub fn is(&self, ns: Ns, name: &str) -> bool {
        self.ns == ns && self.name == name
    }

    /// The first child `ns:name`.
    pub fn child(&self, ns: Ns, name: &str) -> Option<&Element> {
        self.children.iter().find(|c| c.is(ns, name))
    }

    /// Every child `ns:name`.
    pub fn children_named<'a>(
        &'a self,
        ns: Ns,
        name: &'a str,
    ) -> impl Iterator<Item = &'a Element> + 'a {
        self.children.iter().filter(move |c| c.is(ns, name))
    }

    /// The value of the unprefixed attribute `name`.
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// The text without surrounding white space.
    pub fn trimmed(&self) -> &str {
        self.text.trim()
    }
}

/// Why a document was refused. Engine text only: nothing of the document is
/// quoted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum XmlProblem {
    Malformed,
    Doctype,
    Entity,
    Encoding,
    TooDeep,
    TooMany,
    Empty,
    NotMultistatus,
}

impl XmlProblem {
    /// A fixed description for logs and errors.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Malformed => "the DAV server's XML is malformed",
            Self::Doctype => {
                "the DAV server's XML has a document type (DTD), which WeMailIt refuses"
            }
            Self::Entity => "the DAV server's XML uses an entity WeMailIt does not expand",
            Self::Encoding => "the DAV server's XML is not UTF-8",
            Self::TooDeep => "the DAV server's XML is nested too deeply",
            Self::TooMany => "the DAV server's XML has more elements than WeMailIt reads",
            Self::Empty => "the DAV server's answer has no XML",
            Self::NotMultistatus => "the DAV server's answer is not a multistatus",
        }
    }
}

impl From<XmlProblem> for crate::error::Error {
    fn from(problem: XmlProblem) -> Self {
        Self::Protocol(problem.describe().to_owned())
    }
}

/// The five entities XML predefines.
fn predefined(name: &str) -> Option<char> {
    Some(match name {
        "lt" => '<',
        "gt" => '>',
        "amp" => '&',
        "apos" => '\'',
        "quot" => '"',
        _ => return None,
    })
}

fn element_of(
    resolved: &ResolveResult<'_>,
    start: &quick_xml::events::BytesStart<'_>,
) -> Result<Element, XmlProblem> {
    let ns = match resolved {
        ResolveResult::Bound(namespace) => Ns::of(namespace.0),
        ResolveResult::Unbound | ResolveResult::Unknown(_) => Ns::Other,
    };
    let mut attrs = Vec::new();
    for attr in start.attributes() {
        let attr = attr.map_err(|_| XmlProblem::Malformed)?;
        let key: &str = attr.key.as_ref();
        if key.contains(':') || key == "xmlns" {
            continue;
        }
        if attrs.len() == MAX_ATTRIBUTES {
            return Err(XmlProblem::TooMany);
        }
        let value = attr
            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
            .map_err(|_| XmlProblem::Entity)?;
        attrs.push((key.to_owned(), value.into_owned()));
    }
    Ok(Element {
        ns,
        name: start.local_name().into_inner().to_owned(),
        attrs,
        text: String::new(),
        children: Vec::new(),
    })
}

/// Reads a whole document into its root element, under the limits of the
/// module docs.
#[allow(clippy::too_many_lines)] // one arm per event kind, kept together
pub(crate) fn parse(bytes: &[u8]) -> Result<Element, XmlProblem> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let text = std::str::from_utf8(bytes).map_err(|_| XmlProblem::Encoding)?;
    // XML has no U+0000 and the store cannot keep it ([`crate::nul_text`]); a
    // server that sends one anyway (in a name, an item's data) gets U+FFFD.
    // `&#0;` is refused by the parser.
    let text = crate::nul_text::clean_str(text);
    let text: &str = &text;
    if text.trim().is_empty() {
        return Err(XmlProblem::Empty);
    }
    let mut reader = NsReader::from_str(text);
    {
        let config = reader.config_mut();
        config.check_end_names = true;
        config.expand_empty_elements = false;
        config.trim_text(false);
    }
    let mut stack: Vec<Element> = Vec::new();
    let mut root: Option<Element> = None;
    let mut count = 0usize;
    // Attaches a finished element to its parent, or makes it the root.
    let attach = |stack: &mut Vec<Element>, root: &mut Option<Element>, done: Element| match stack
        .last_mut()
    {
        Some(parent) => {
            parent.children.push(done);
            Ok(())
        }
        None if root.is_none() => {
            *root = Some(done);
            Ok(())
        }
        None => Err(XmlProblem::Malformed),
    };
    loop {
        let (resolved, event) = reader
            .read_resolved_event()
            .map_err(|_| XmlProblem::Malformed)?;
        match event {
            Event::DocType(_) => return Err(XmlProblem::Doctype),
            Event::Decl(decl) => {
                if let Some(encoding) = decl.encoding() {
                    let encoding = encoding.map_err(|_| XmlProblem::Malformed)?;
                    let encoding = encoding.to_ascii_lowercase();
                    if encoding != "utf-8" && encoding != "utf8" {
                        return Err(XmlProblem::Encoding);
                    }
                }
            }
            Event::PI(_) | Event::Comment(_) => {}
            Event::Start(start) => {
                count += 1;
                if count > MAX_ELEMENTS {
                    return Err(XmlProblem::TooMany);
                }
                if stack.len() >= MAX_DEPTH {
                    return Err(XmlProblem::TooDeep);
                }
                if root.is_some() {
                    return Err(XmlProblem::Malformed);
                }
                let element = element_of(&resolved, &start)?;
                stack.push(element);
            }
            Event::Empty(start) => {
                count += 1;
                if count > MAX_ELEMENTS {
                    return Err(XmlProblem::TooMany);
                }
                if stack.len() >= MAX_DEPTH {
                    return Err(XmlProblem::TooDeep);
                }
                let element = element_of(&resolved, &start)?;
                attach(&mut stack, &mut root, element)?;
            }
            Event::End(_) => {
                let done = stack.pop().ok_or(XmlProblem::Malformed)?;
                attach(&mut stack, &mut root, done)?;
            }
            Event::Text(t) => {
                let t = t.into_inner();
                match stack.last_mut() {
                    Some(current) => current.text.push_str(&t),
                    None if t.trim().is_empty() => {}
                    None => return Err(XmlProblem::Malformed),
                }
            }
            Event::CData(t) => match stack.last_mut() {
                Some(current) => current.text.push_str(&t.into_inner()),
                None => return Err(XmlProblem::Malformed),
            },
            Event::GeneralRef(r) => {
                let ch = if r.is_char_ref() {
                    r.resolve_char_ref()
                        .ok()
                        .flatten()
                        .ok_or(XmlProblem::Malformed)?
                } else {
                    predefined(&r).ok_or(XmlProblem::Entity)?
                };
                match stack.last_mut() {
                    Some(current) => current.text.push(ch),
                    None => return Err(XmlProblem::Malformed),
                }
            }
            Event::Eof => break,
        }
    }
    if !stack.is_empty() {
        return Err(XmlProblem::Malformed);
    }
    root.ok_or(XmlProblem::Empty)
}

// ------------------------------------------------------------ multistatus

/// One `<response>` of a `multistatus`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResponseEntry {
    /// The `<href>`s, as the server wrote them (trimmed).
    pub hrefs: Vec<String>,
    /// The response-level `<status>` (for example 404 for a removed member
    /// in a `sync-collection` answer).
    pub status: Option<u16>,
    /// The `<propstat>`s: their status and `<prop>`.
    pub propstats: Vec<(u16, Element)>,
}

impl ResponseEntry {
    /// The property `ns:name` from a `2xx` propstat.
    pub fn prop(&self, ns: Ns, name: &str) -> Option<&Element> {
        self.propstats
            .iter()
            .filter(|(status, _)| (200..300).contains(status))
            .find_map(|(_, prop)| prop.child(ns, name))
    }

    /// Takes the property `ns:name` out of a `2xx` propstat (so its text,
    /// item data in a multiget answer, is moved rather than copied).
    pub fn take_prop(&mut self, ns: Ns, name: &str) -> Option<Element> {
        self.propstats
            .iter_mut()
            .filter(|(status, _)| (200..300).contains(status))
            .find_map(|(_, prop)| {
                let at = prop.children.iter().position(|c| c.is(ns, name))?;
                Some(prop.children.swap_remove(at))
            })
    }
}

/// A `multistatus` answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Multistatus {
    pub responses: Vec<ResponseEntry>,
    /// The top-level `<sync-token>` of a `sync-collection` answer.
    pub sync_token: Option<String>,
}

/// The code of an HTTP status line (`HTTP/1.1 404 Not Found`).
fn status_code(line: &str) -> Option<u16> {
    let mut parts = line.split_whitespace();
    let proto = parts.next()?;
    if !proto.starts_with("HTTP/") {
        return None;
    }
    let code = parts.next()?;
    if code.len() != 3 {
        return None;
    }
    code.parse().ok().filter(|c| (100..600).contains(c))
}

/// Reads a `multistatus` answer off the async workers (a blocking thread),
/// taking the body so it is dropped as soon as it is parsed. The caller's
/// deadline still ends the operation: a parse that outlives it finishes on
/// its thread (bounded by the limits above) and its result is dropped.
pub(crate) async fn multistatus_owned(body: Vec<u8>) -> crate::error::Result<Multistatus> {
    tokio::task::spawn_blocking(move || {
        let root = parse(&body);
        drop(body);
        into_multistatus(root?)
    })
    .await
    .map_err(|_| crate::error::Error::Internal("reading a DAV answer".into()))?
    .map_err(crate::error::Error::from)
}

/// Reads a `multistatus` document.
pub(crate) fn multistatus(bytes: &[u8]) -> Result<Multistatus, XmlProblem> {
    into_multistatus(parse(bytes)?)
}

fn into_multistatus(root: Element) -> Result<Multistatus, XmlProblem> {
    if !root.is(Ns::Dav, "multistatus") {
        return Err(XmlProblem::NotMultistatus);
    }
    let mut responses = Vec::new();
    let mut sync_token = None;
    for child in root.children {
        if child.is(Ns::Dav, "sync-token") {
            sync_token = Some(child.trimmed().to_owned());
            continue;
        }
        if !child.is(Ns::Dav, "response") {
            continue;
        }
        if responses.len() == MAX_RESPONSES {
            return Err(XmlProblem::TooMany);
        }
        let mut entry = ResponseEntry {
            hrefs: Vec::new(),
            status: None,
            propstats: Vec::new(),
        };
        for part in child.children {
            if part.is(Ns::Dav, "href") {
                entry.hrefs.push(part.trimmed().to_owned());
            } else if part.is(Ns::Dav, "status") {
                entry.status = status_code(part.trimmed());
            } else if part.is(Ns::Dav, "propstat") {
                let status = part
                    .child(Ns::Dav, "status")
                    .and_then(|s| status_code(s.trimmed()));
                let prop = part.children.into_iter().find(|c| c.is(Ns::Dav, "prop"));
                if let (Some(status), Some(prop)) = (status, prop) {
                    entry.propstats.push((status, prop));
                }
            }
        }
        if !entry.hrefs.is_empty() {
            responses.push(entry);
        }
    }
    Ok(Multistatus {
        responses,
        sync_token,
    })
}

/// Whether `bytes` is a `DAV:error` naming the precondition `ns:name` (for
/// example `DAV:valid-sync-token`). Anything unreadable is `false`.
pub(crate) fn names_precondition(bytes: &[u8], ns: Ns, name: &str) -> bool {
    parse(bytes).is_ok_and(|root| root.is(Ns::Dav, "error") && root.child(ns, name).is_some())
}

// --------------------------------------------------------- request bodies

/// `text` escaped for XML character data and attribute values.
pub(crate) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// The namespace declarations every request body carries (fixed prefixes).
const DECLARATIONS: &str = concat!(
    r#"xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" "#,
    r#"xmlns:card="urn:ietf:params:xml:ns:carddav" "#,
    r#"xmlns:cs="http://calendarserver.org/ns/" xmlns:ical="http://apple.com/ns/ical/""#
);

/// A property asked for in a request: prefix (`d`, `c`, `card`, `cs`, `ical`)
/// and local name.
pub(crate) type PropName = (&'static str, &'static str);

fn props(names: &[PropName]) -> String {
    names.iter().fold(String::new(), |mut out, (prefix, name)| {
        let _ = write!(out, "<{prefix}:{name}/>");
        out
    })
}

/// A `PROPFIND` body asking for `names`.
pub(crate) fn propfind(names: &[PropName]) -> Vec<u8> {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><d:propfind {DECLARATIONS}><d:prop>{}</d:prop></d:propfind>"#,
        props(names)
    )
    .into_bytes()
}

/// A `sync-collection` REPORT body (RFC 6578) for `token` (empty for the
/// first sync), asking for the `ETags` of members.
pub(crate) fn sync_collection(token: &str) -> Vec<u8> {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><d:sync-collection {DECLARATIONS}><d:sync-token>{}</d:sync-token><d:sync-level>1</d:sync-level><d:prop><d:getetag/></d:prop></d:sync-collection>"#,
        escape(token)
    )
    .into_bytes()
}

/// A `calendar-multiget` (calendar) or `addressbook-multiget` (contacts)
/// REPORT body for `hrefs`, asking for the `ETag` and the item data.
pub(crate) fn multiget(kind: super::DavKind, hrefs: &[String]) -> Vec<u8> {
    let (root, data) = match kind {
        super::DavKind::Calendar => ("c:calendar-multiget", "c:calendar-data"),
        super::DavKind::Contacts => ("card:addressbook-multiget", "card:address-data"),
    };
    let hrefs = hrefs.iter().fold(String::new(), |mut out, h| {
        let _ = write!(out, "<d:href>{}</d:href>", escape(h));
        out
    });
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><{root} {DECLARATIONS}><d:prop><d:getetag/><{data}/></d:prop>{hrefs}</{root}>"#
    )
    .into_bytes()
}

/// A `calendar-query` REPORT body for events overlapping `[start, end)`
/// (UTC, `YYYYMMDDTHHMMSSZ`), asking for `ETags` only.
pub(crate) fn calendar_query(start: &str, end: &str) -> Vec<u8> {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><c:calendar-query {DECLARATIONS}><d:prop><d:getetag/></d:prop><c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VEVENT"><c:time-range start="{}" end="{}"/></c:comp-filter></c:comp-filter></c:filter></c:calendar-query>"#,
        escape(start),
        escape(end)
    )
    .into_bytes()
}

/// A `calendar-query` REPORT body for the events with `UID` `uid` (an
/// exact match), asking for the `ETag` and the item data.
pub(crate) fn uid_query(uid: &str) -> Vec<u8> {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><c:calendar-query {DECLARATIONS}><d:prop><d:getetag/><c:calendar-data/></d:prop><c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VEVENT"><c:prop-filter name="UID"><c:text-match collation="i;octet">{}</c:text-match></c:prop-filter></c:comp-filter></c:comp-filter></c:filter></c:calendar-query>"#,
        escape(uid)
    )
    .into_bytes()
}

/// `unix` seconds as an `iCalendar` UTC date-time (`YYYYMMDDTHHMMSSZ`).
pub(crate) fn ical_utc(unix: i64) -> String {
    let days = unix.div_euclid(86_400);
    let secs = unix.rem_euclid(86_400);
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}T{:02}{:02}{:02}Z",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}
