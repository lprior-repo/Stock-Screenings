//! Streaming inline-XBRL parser: one `quick_xml` pass over the primary document,
//! collecting contexts, units and facts without building a DOM.
//!
//! Inline tags use literal names. Instance tags also accept scoped aliases
//! bound to the XBRL instance namespace. Exceeding a bound stops parsing and sets `truncated`.
//! HTML void tags (`<br>`, `<hr>`, ...) never open an element, and an end tag closes
//! the nearest open element with its name; stray end tags are ignored. Truncated or
//! otherwise broken XML is an error.

pub mod instance;
use quick_xml::Decoder;
use quick_xml::Reader;
use quick_xml::events::{BytesEnd, BytesRef, BytesStart, Event};
use rust_decimal::Decimal;

use super::types::{
    BooleanTransform, FactKind, IxbrlDocument, IxbrlFact, MAX_FACT_TEXT_CHARS, XbrlContext,
    XbrlDimension, XbrlPeriod,
};
use crate::error::{Error, Result};

/// Only an unambiguous, indexed standalone financial instance is eligible.
pub fn instance_name(detail: &serde_json::Value) -> Option<&str> {
    let mut candidates = detail
        .pointer("/filingDocs/data-files/files")?
        .as_array()?
        .iter()
        .filter_map(|row| row.get("file"))
        .filter(|file| file.get("type").and_then(serde_json::Value::as_str) == Some("EX-101.INS"));
    let name = candidates.next()?.get("doc")?.as_str()?;
    (candidates.next().is_none() && name.ends_with(".xml") && !name.contains(['/', '\\']))
        .then_some(name)
}

/// Resource bounds for one parse. Hitting any bound stops parsing and sets `truncated`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub max_facts: usize,
    pub max_contexts: usize,
    pub max_depth: usize,
}

const DEFAULT_LIMITS: Limits = Limits {
    max_facts: 200_000,
    max_contexts: 50_000,
    max_depth: 512,
};

/// Parses an inline-XBRL XHTML document with the default bounds.
pub fn parse_ixbrl(bytes: &[u8]) -> Result<IxbrlDocument> {
    parse_with_limits(bytes, DEFAULT_LIMITS)
}

/// Merge an inline document set by ID. An equal repeated context is
/// harmless. A redefinition must never undo another document's binding.
pub(super) fn parse_set(primary: &[u8], exhibits: &[Vec<u8>]) -> Result<IxbrlDocument> {
    let mut doc = parse_ixbrl(primary)?;
    let mut bytes = primary.len();
    for data in exhibits {
        bytes = bytes.saturating_add(data.len());
        if u64::try_from(bytes).unwrap_or(u64::MAX) > crate::model::MAX_PAYLOAD_BYTES {
            return Err(Error::Limit("inline document set size".into()));
        }
        let next = parse_ixbrl(data)?;
        if next.truncated
            || next.facts.len().saturating_add(doc.facts.len()) > DEFAULT_LIMITS.max_facts
        {
            return Err(Error::Limit("inline document set facts".into()));
        }
        for (id, ctx) in next.contexts {
            if doc.contexts.get(&id).is_some_and(|c| c != &ctx) {
                return Err(Error::Invalid(
                    "conflicting context across inline documents".into(),
                ));
            }
            doc.contexts.insert(id, ctx);
        }
        if doc.contexts.len() > DEFAULT_LIMITS.max_contexts {
            return Err(Error::Limit("inline document set contexts".into()));
        }
        for (id, unit) in next.units {
            if doc.units.get(&id).is_some_and(|u| u != &unit) {
                return Err(Error::Invalid(
                    "conflicting unit across inline documents".into(),
                ));
            }
            doc.units.insert(id, unit);
        }
        doc.facts.extend(next.facts);
    }
    Ok(doc)
}

fn parse_with_limits(bytes: &[u8], limits: Limits) -> Result<IxbrlDocument> {
    let text = std::str::from_utf8(bytes).map_err(|e| {
        Error::Invalid(format!("iXBRL is not UTF-8 after byte {}", e.valid_up_to()))
    })?;
    let mut reader = Reader::from_str(text);
    // End-tag matching is done by `Parser`, which tolerates HTML-style mismatches.
    reader.config_mut().check_end_names = false;
    reader.config_mut().allow_unmatched_ends = true;
    let mut parser = Parser::new(limits, reader.decoder());
    loop {
        let event = reader.read_event().map_err(|e| {
            Error::Invalid(format!(
                "malformed XML near byte {}: {e}",
                reader.error_position()
            ))
        })?;
        if matches!(parser.handle(event, reader.buffer_position())?, Flow::Stop) {
            break;
        }
    }
    parser.finish()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Flow {
    Continue,
    Stop,
}

/// Predefined XML entities; anything else (`&nbsp;`, `&copy;`, ...) becomes a space.
fn predefined_entity(name: &str) -> Option<&'static str> {
    match name {
        "amp" => Some("&"),
        "lt" => Some("<"),
        "gt" => Some(">"),
        "quot" => Some("\""),
        "apos" => Some("'"),
        _ => None,
    }
}

/// HTML void elements take no content and no end tag, even when written without a slash.
const VOID_ELEMENTS: &[&[u8]] = &[
    b"area", b"base", b"br", b"col", b"hr", b"img", b"input", b"link", b"meta", b"wbr",
];

/// Whether a local element name is an HTML void element (case-insensitive).
pub(super) fn is_void_element(local: &[u8]) -> bool {
    VOID_ELEMENTS
        .iter()
        .any(|tag| local.eq_ignore_ascii_case(tag))
}

/// Accumulates text with whitespace collapsed and a character cap.
#[derive(Default)]
struct Collector {
    text: String,
    chars: usize,
    pending_space: bool,
    overflow: bool,
}

impl Collector {
    fn push_str(&mut self, s: &str) {
        for ch in s.chars() {
            self.push_char(ch);
        }
    }

    fn push_char(&mut self, ch: char) {
        if ch.is_whitespace() {
            self.pending_space = self.chars > 0;
            return;
        }
        if self.pending_space {
            self.pending_space = false;
            self.emit(' ');
        }
        self.emit(ch);
    }

    fn emit(&mut self, ch: char) {
        if self.chars < MAX_FACT_TEXT_CHARS {
            self.text.push(ch);
            self.chars = self.chars.saturating_add(1);
        } else {
            self.overflow = true;
        }
    }

    /// Returns the collapsed text and whether it was cut at the cap.
    fn finish(self) -> (String, bool) {
        (self.text, self.overflow)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Numerator,
    Denominator,
}

#[derive(Debug)]
enum Leaf {
    Identifier { scheme: String },
    Instant,
    StartDate,
    EndDate,
    Explicit { axis: String },
    Measure,
}

/// Parse state for one `ix:nonFraction` / `ix:nonNumeric` element.
struct FactMeta {
    index: usize,
    kind: FactKind,
    format: Option<NumberFormat>,
    scale: Option<String>,
    negative: bool,
    nil: bool,
}

enum Kind {
    Other,
    Context,
    Unit,
    Leaf(Leaf),
    Fact(Box<FactMeta>),
    Continuation(String, Option<String>),
}

/// One open element. `name` is matched by end tags; `text` is present only for
/// elements whose text is retained.
struct El {
    declarations: Vec<(Vec<u8>, String)>,
    name: Box<[u8]>,
    kind: Kind,
    text: Option<Collector>,
}

#[derive(Default)]
struct CtxBuild {
    id: Option<String>,
    entity_scheme: String,
    entity_id: String,
    instant: Option<String>,
    start: Option<String>,
    end: Option<String>,
    forever: bool,
    dimensions: Vec<XbrlDimension>,
    has_typed: bool,
}

#[derive(Default)]
struct UnitBuild {
    id: Option<String>,
    numerator: Vec<String>,
    denominator: Vec<String>,
    divide: bool,
}

struct Parser {
    limits: Limits,
    decoder: Decoder,
    doc: IxbrlDocument,
    stack: Vec<El>,
    date_refs: Vec<(usize, String)>,
    fragments: std::collections::BTreeMap<String, Option<(String, Option<String>)>>,
    ctx: Option<CtxBuild>,
    unit: Option<UnitBuild>,
    unit_side: Side,
    default_instance_ns: bool,
    saw_root: bool,
    stopped: bool,
}

fn attr_value(e: &BytesStart<'_>, decoder: Decoder, key: &[u8]) -> Result<Option<String>> {
    for attr in e.attributes() {
        let attr = attr.map_err(|err| Error::Invalid(format!("bad attribute: {err}")))?;
        if attr.key.as_ref() == key {
            let value = attr
                .decode_and_unescape_value_with(decoder, |name| {
                    Some(predefined_entity(name).unwrap_or(" "))
                })
                .map_err(|err| Error::Invalid(format!("bad attribute value: {err}")))?;
            return Ok(Some(value.into_owned()));
        }
    }
    Ok(None)
}

fn is_iso_date(s: &str) -> bool {
    s.len() == 10
        && s.as_bytes().iter().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                *c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
}

impl Parser {
    fn new(limits: Limits, decoder: Decoder) -> Self {
        Self {
            limits,
            decoder,
            doc: IxbrlDocument::default(),
            stack: Vec::new(),
            date_refs: Vec::new(),
            fragments: std::collections::BTreeMap::new(),
            ctx: None,
            unit: None,
            unit_side: Side::Numerator,
            default_instance_ns: false,
            saw_root: false,
            stopped: false,
        }
    }

    fn stop(&mut self) -> Flow {
        self.doc.truncated = true;
        self.stopped = true;
        Flow::Stop
    }

    fn handle(&mut self, event: Event<'_>, at: u64) -> Result<Flow> {
        match event {
            Event::Start(e) => {
                let void = is_void_element(e.local_name().as_ref());
                self.open(&e, void)
            }
            Event::Empty(e) => self.open(&e, true),
            Event::End(e) => {
                self.close(&e);
                Ok(Flow::Continue)
            }
            Event::Text(t) => {
                let s = t
                    .decode()
                    .map_err(|err| Error::Invalid(format!("bad text encoding: {err}")))?;
                self.route_text(&s);
                Ok(Flow::Continue)
            }
            Event::CData(t) => {
                let s = t
                    .decode()
                    .map_err(|err| Error::Invalid(format!("bad CDATA encoding: {err}")))?;
                self.route_text(&s);
                Ok(Flow::Continue)
            }
            Event::GeneralRef(r) => {
                self.route_ref(&r, at)?;
                Ok(Flow::Continue)
            }
            Event::Eof => Ok(Flow::Stop),
            _ => Ok(Flow::Continue),
        }
    }

    fn route_text(&mut self, s: &str) {
        for el in &mut self.stack {
            if let Some(c) = el.text.as_mut() {
                c.push_str(s);
            }
        }
    }

    fn route_ref(&mut self, r: &BytesRef<'_>, at: u64) -> Result<()> {
        let resolved = if r.is_char_ref() {
            match r.resolve_char_ref() {
                Ok(Some(ch)) => ch.to_string(),
                _ => {
                    return Err(Error::Invalid(format!(
                        "invalid character reference near byte {at}"
                    )));
                }
            }
        } else {
            match r.decode() {
                Ok(name) => predefined_entity(&name).unwrap_or(" ").to_owned(),
                Err(_) => " ".to_owned(),
            }
        };
        self.route_text(&resolved);
        Ok(())
    }

    fn open(&mut self, e: &BytesStart<'_>, empty: bool) -> Result<Flow> {
        if self.stack.len() >= self.limits.max_depth {
            return Ok(self.stop());
        }
        self.saw_root = true;
        let Some((kind, text)) = self.classify(e)? else {
            return Ok(self.stop());
        };
        if empty {
            self.finish_el(kind, text);
        } else {
            self.stack.push(El {
                declarations: namespace_declarations(e, self.decoder)?,
                name: e.name().as_ref().into(),
                kind,
                text,
            });
        }
        Ok(Flow::Continue)
    }

    fn namespace(&self, e: &BytesStart<'_>, prefix: &[u8]) -> Result<Option<String>> {
        let key = if prefix.is_empty() {
            b"xmlns".to_vec()
        } else {
            [b"xmlns:".as_slice(), prefix].concat()
        };
        Ok(attr_value(e, self.decoder, &key)?.or_else(|| {
            self.stack
                .iter()
                .rev()
                .flat_map(|el| el.declarations.iter())
                .find(|(name, _)| name == &key)
                .map(|(_, ns)| ns.clone())
        }))
    }

    fn is_nil(&self, e: &BytesStart<'_>) -> Result<bool> {
        if !e.windows(4).any(|v| v == b":nil") {
            return Ok(false);
        }
        let mut nil = None;
        for attr in e.attributes() {
            let attr = attr.map_err(|err| Error::Invalid(format!("bad attribute: {err}")))?;
            let Some(prefix) = attr.key.as_ref().strip_suffix(b":nil") else {
                continue;
            };
            let namespace = self.namespace(e, prefix)?;
            if nil.is_some()
                || !(namespace.as_deref() == Some("http://www.w3.org/2001/XMLSchema-instance")
                    || (prefix == b"xsi" && namespace.is_none()))
            {
                return Err(Error::Invalid("ambiguous nil attribute".into()));
            }
            nil = match attr.value.as_ref() {
                b"0" | b"false" => Some(false),
                b"1" | b"true" => Some(true),
                _ => return Err(Error::Invalid("invalid XBRL nil flag".into())),
            };
        }
        Ok(nil.unwrap_or(false))
    }

    /// Decides what an opened element means. `Ok(None)` means a bound was hit.
    fn classify(&mut self, e: &BytesStart<'_>) -> Result<Option<(Kind, Option<Collector>)>> {
        let decoder = self.decoder;
        let name = e.name();
        let plain = |kind: Kind| Ok(Some((kind, None)));
        let texted = |kind: Kind| Ok(Some((kind, Some(Collector::default()))));
        let qualified;
        let local = e.local_name();
        let instance_alias = if let Some(prefix) = name.prefix().filter(|p| p.as_ref() != b"xbrli")
            && matches!(
                local.as_ref(),
                b"context"
                    | b"unit"
                    | b"unitNumerator"
                    | b"unitDenominator"
                    | b"divide"
                    | b"measure"
                    | b"identifier"
                    | b"instant"
                    | b"startDate"
                    | b"endDate"
                    | b"forever"
            ) {
            self.namespace(e, prefix.as_ref())?.as_deref()
                == Some("http://www.xbrl.org/2003/instance")
        } else {
            false
        };
        let tag = if self.ctx.is_some()
            && matches!(local.as_ref(), b"explicitMember" | b"typedMember")
        {
            // Never silently demote an unrecognized dimension to a
            // consolidated context. Legacy fragments can omit the standard
            // prefix declaration, but an explicit rebinding must be honored.
            let prefix = name.prefix();
            let prefix = prefix.as_ref().map_or(b"".as_slice(), |p| p.as_ref());
            let binding = self.namespace(e, prefix)?;
            if binding.as_deref() != Some("http://xbrl.org/2006/xbrldi")
                && !(prefix == b"xbrldi" && binding.is_none())
            {
                return Err(Error::Invalid("unverified XBRL dimension namespace".into()));
            }
            qualified = [b"xbrldi:".as_slice(), local.as_ref()].concat();
            qualified.as_slice()
        } else if instance_alias || (self.default_instance_ns && !name.as_ref().contains(&b':')) {
            qualified = [b"xbrli:".as_slice(), local.as_ref()].concat();
            qualified.as_slice()
        } else {
            name.as_ref()
        };
        match tag {
            b"xbrli:context" => {
                if self.doc.contexts.len() >= self.limits.max_contexts {
                    return Ok(None);
                }
                let id = attr_value(e, decoder, b"id")?;
                if self.ctx.is_some()
                    || id
                        .as_ref()
                        .is_some_and(|key| self.doc.contexts.contains_key(key))
                {
                    return Err(Error::Invalid("nested or duplicate XBRL contexts".into()));
                }
                self.ctx = Some(CtxBuild {
                    id,
                    ..CtxBuild::default()
                });
                plain(Kind::Context)
            }
            b"xbrli:unit" => {
                let id = attr_value(e, decoder, b"id")?;
                if self.unit.is_some()
                    || id
                        .as_ref()
                        .is_some_and(|key| self.doc.units.contains_key(key))
                {
                    return Err(Error::Invalid("nested or duplicate XBRL units".into()));
                }
                self.unit = Some(UnitBuild {
                    id,
                    ..UnitBuild::default()
                });
                self.unit_side = Side::Numerator;
                plain(Kind::Unit)
            }
            b"xbrli:unitNumerator" => {
                self.unit_side = Side::Numerator;
                plain(Kind::Other)
            }
            b"xbrli:unitDenominator" => {
                self.unit_side = Side::Denominator;
                plain(Kind::Other)
            }
            b"xbrli:divide" => {
                if let Some(unit) = self.unit.as_mut() {
                    unit.divide = true;
                }
                plain(Kind::Other)
            }
            b"xbrli:measure" if self.unit.is_some() => texted(Kind::Leaf(Leaf::Measure)),
            b"xbrli:identifier" if self.ctx.is_some() => {
                let scheme = attr_value(e, decoder, b"scheme")?.unwrap_or_default();
                texted(Kind::Leaf(Leaf::Identifier { scheme }))
            }
            b"xbrli:instant" if self.ctx.is_some() => texted(Kind::Leaf(Leaf::Instant)),
            b"xbrli:startDate" if self.ctx.is_some() => texted(Kind::Leaf(Leaf::StartDate)),
            b"xbrli:endDate" if self.ctx.is_some() => texted(Kind::Leaf(Leaf::EndDate)),
            b"xbrli:forever" => {
                if let Some(ctx) = self.ctx.as_mut() {
                    ctx.forever = true;
                }
                plain(Kind::Other)
            }
            b"xbrldi:typedMember" => {
                if let Some(ctx) = self.ctx.as_mut() {
                    ctx.has_typed = true;
                }
                plain(Kind::Other)
            }
            b"xbrldi:explicitMember" if self.ctx.is_some() => {
                match attr_value(e, decoder, b"dimension")? {
                    Some(axis) => texted(Kind::Leaf(Leaf::Explicit { axis })),
                    None => Err(Error::Invalid("missing XBRL dimension axis".into())),
                }
            }
            b"ix:continuation" => {
                let Some(id) = attr_value(e, decoder, b"id")? else {
                    return plain(Kind::Other);
                };
                if self.fragments.len() >= 20_000 {
                    return Ok(None);
                }
                texted(Kind::Continuation(
                    id,
                    attr_value(e, decoder, b"continuedAt")?,
                ))
            }
            b"ix:nonFraction" | b"ix:nonNumeric" => {
                if self.doc.facts.len() >= self.limits.max_facts {
                    return Ok(None);
                }
                let kind = if name.as_ref() == b"ix:nonFraction" {
                    FactKind::NonFraction
                } else {
                    FactKind::NonNumeric
                };
                let Some(concept) = attr_value(e, decoder, b"name")? else {
                    return plain(Kind::Other);
                };
                let nil = self.is_nil(e)?;
                let negative = match attr_value(e, decoder, b"sign")?.as_deref() {
                    None | Some("") => false,
                    Some("-") => true,
                    _ => return Err(Error::Invalid("invalid XBRL sign".into())),
                };
                let index = self.doc.facts.len();
                if concept == "dei:DocumentPeriodEndDate"
                    && kind == FactKind::NonNumeric
                    && !nil
                    && let Some(id) = attr_value(e, decoder, b"continuedAt")?
                {
                    self.date_refs.push((index, id));
                }
                let mut format = attr_value(e, decoder, b"format")?;
                let mut boolean_transform = None;
                let mut registry_rule = None;
                if (concept == "dei:AmendmentFlag"
                    || (kind == FactKind::NonFraction
                        && format.as_deref().is_some_and(|v| {
                            v.ends_with(":fixed-zero") || v.ends_with(":numwordsen")
                        })))
                    && let Some(qname) = format.as_deref()
                {
                    let namespace = if let Some((prefix, _)) = qname.split_once(':') {
                        self.namespace(e, prefix.as_bytes())?
                    } else {
                        None
                    };
                    if kind == FactKind::NonFraction {
                        // Only expand transforms under the declared registry. Preserve
                        // the original text, including qualitative fixed-zero labels.
                        if let Some((_, rule)) = qname.split_once(':') {
                            match (namespace.as_deref(), rule) {
                                (
                                    Some(
                                        "http://www.xbrl.org/inlineXBRL/transformation/2020-02-12"
                                        | "http://www.xbrl.org/inlineXBRL/transformation/2022-02-16",
                                    ),
                                    "fixed-zero",
                                ) => registry_rule = Some(NumberFormat::FixedZero),
                                (
                                    Some("http://www.sec.gov/inlineXBRL/transformation/2015-08-31"),
                                    "numwordsen",
                                ) => registry_rule = Some(NumberFormat::Words),
                                (Some(_), _) => format = Some("invalid".into()),
                                _ => {}
                            }
                        }
                    } else {
                        boolean_transform = Some(BooleanTransform {
                            format: qname.to_owned(),
                            namespace,
                            value: None,
                        });
                    }
                }
                self.doc.facts.push(IxbrlFact {
                    boolean_transform,
                    concept,
                    context_ref: attr_value(e, decoder, b"contextRef")?.unwrap_or_default(),
                    unit_ref: attr_value(e, decoder, b"unitRef")?,
                    decimals: attr_value(e, decoder, b"decimals")?,
                    kind,
                    text: String::new(),
                    amount: None,
                    nil,
                });
                let meta = FactMeta {
                    index,
                    kind,
                    format: registry_rule.or_else(|| number_format(format.as_deref())),
                    scale: attr_value(e, decoder, b"scale")?,
                    negative,
                    nil,
                };
                texted(Kind::Fact(Box::new(meta)))
            }
            _ => plain(Kind::Other),
        }
    }

    /// Closes the nearest open element named like `e` and every element opened inside it.
    /// Void elements' end tags and end tags with no open match are ignored.
    fn close(&mut self, e: &BytesEnd<'_>) {
        if is_void_element(e.local_name().as_ref()) {
            return;
        }
        let name = e.name();
        let Some(pos) = self
            .stack
            .iter()
            .rposition(|el| el.name.eq_ignore_ascii_case(name.as_ref()))
        else {
            return;
        };
        while self.stack.len() > pos {
            if let Some(el) = self.stack.pop() {
                self.finish_el(el.kind, el.text);
            }
        }
    }

    /// Applies a completed element to the document.
    fn finish_el(&mut self, kind: Kind, text: Option<Collector>) {
        let text = text.map(Collector::finish);
        match kind {
            Kind::Other => {}
            Kind::Context => self.finish_context(),
            Kind::Unit => self.finish_unit(),
            Kind::Leaf(leaf) => {
                let value = text.map(|(t, _)| t).unwrap_or_default();
                self.apply_leaf(leaf, value);
            }
            Kind::Continuation(id, next) => {
                let fragment = text
                    .filter(|(s, overflow)| !overflow && s.len() <= 64)
                    .map(|(s, _)| (s, next));
                self.fragments
                    .entry(id)
                    .and_modify(|e| *e = None)
                    .or_insert(fragment);
            }
            Kind::Fact(meta) => {
                let (rendered, overflow) = text.unwrap_or_default();
                self.finish_fact(*meta, rendered, overflow);
            }
        }
    }

    fn apply_leaf(&mut self, leaf: Leaf, value: String) {
        match leaf {
            Leaf::Identifier { scheme } => {
                if let Some(ctx) = self.ctx.as_mut() {
                    ctx.entity_scheme = scheme;
                    ctx.entity_id = value.trim().to_owned();
                }
            }
            Leaf::Instant => {
                if let Some(ctx) = self.ctx.as_mut() {
                    ctx.instant = Some(value.trim().to_owned());
                }
            }
            Leaf::StartDate => {
                if let Some(ctx) = self.ctx.as_mut() {
                    ctx.start = Some(value.trim().to_owned());
                }
            }
            Leaf::EndDate => {
                if let Some(ctx) = self.ctx.as_mut() {
                    ctx.end = Some(value.trim().to_owned());
                }
            }
            Leaf::Explicit { axis } => {
                if let Some(ctx) = self.ctx.as_mut() {
                    ctx.dimensions.push(XbrlDimension {
                        axis,
                        member: value.trim().to_owned(),
                    });
                }
            }
            Leaf::Measure => {
                let measure =
                    if self.default_instance_ns && matches!(value.trim(), "shares" | "pure") {
                        format!("xbrli:{}", value.trim())
                    } else {
                        value.trim().to_owned()
                    };
                if let Some(unit) = self.unit.as_mut() {
                    if measure.is_empty() {
                        return;
                    }
                    match self.unit_side {
                        Side::Numerator => unit.numerator.push(measure),
                        Side::Denominator => unit.denominator.push(measure),
                    }
                }
            }
        }
    }

    fn finish_context(&mut self) {
        let Some(ctx) = self.ctx.take() else {
            return;
        };
        let Some(id) = ctx.id else {
            return;
        };
        let period = if ctx.forever {
            XbrlPeriod::Forever
        } else {
            match (ctx.start, ctx.end, ctx.instant) {
                (Some(start), Some(end), _) if is_iso_date(&start) && is_iso_date(&end) => {
                    XbrlPeriod::Duration { start, end }
                }
                (_, _, Some(date)) if is_iso_date(&date) => XbrlPeriod::Instant { date },
                _ => return,
            }
        };
        let mut dimensions = ctx.dimensions;
        dimensions.sort();
        let (scheme, entity_id) = (ctx.entity_scheme, ctx.entity_id);
        self.doc.contexts.entry(id.clone()).or_insert(XbrlContext {
            id,
            entity_scheme: scheme,
            entity_id,
            period,
            dimensions,
            has_typed_dimension: ctx.has_typed,
        });
    }

    fn finish_unit(&mut self) {
        let Some(unit) = self.unit.take() else {
            return;
        };
        let Some(id) = unit.id else {
            return;
        };
        let canonical = if unit.divide {
            if unit.numerator.is_empty() || unit.denominator.is_empty() {
                return;
            }
            format!(
                "{}/{}",
                unit.numerator.join("*"),
                unit.denominator.join("*")
            )
        } else {
            if unit.numerator.is_empty() {
                return;
            }
            unit.numerator.join("*")
        };
        self.doc.units.entry(id).or_insert(canonical);
    }

    fn finish_fact(&mut self, meta: FactMeta, rendered: String, overflow: bool) {
        let amount = if meta.nil || meta.kind == FactKind::NonNumeric || overflow {
            None
        } else {
            meta.format.and_then(|format| {
                transformed_amount(&rendered, format, meta.scale.as_deref(), meta.negative)
            })
        };
        if let Some(fact) = self.doc.facts.get_mut(meta.index) {
            if !meta.nil
                && !overflow
                && let Some(transform) = &mut fact.boolean_transform
            {
                transform.value = boolean_value(transform, &rendered);
            }
            fact.text = rendered;
            fact.amount = amount;
        }
    }

    fn finish(mut self) -> Result<IxbrlDocument> {
        if self.stopped {
            // A bound cut the walk short: keep open facts with the text read so far.
            while let Some(el) = self.stack.pop() {
                if let Kind::Fact(meta) = el.kind {
                    let (rendered, overflow) = el.text.map(Collector::finish).unwrap_or_default();
                    self.finish_fact(*meta, rendered, overflow);
                }
            }
        } else {
            if !self.stack.is_empty() {
                return Err(Error::Invalid(format!(
                    "{} element(s) left unclosed at end of document",
                    self.stack.len()
                )));
            }
            if !self.saw_root {
                return Err(Error::Invalid("document has no root element".to_owned()));
            }
        }
        // Resolve after the complete walk so forward references and duplicate
        // IDs are handled identically. Never accept a partial date as complete.
        let mut used = std::collections::BTreeSet::new();
        for (idx, first) in self.date_refs {
            let fact = self
                .doc
                .facts
                .get_mut(idx)
                .ok_or_else(|| Error::Invalid("date fact missing".into()))?;
            let mut next = Some(&first);
            let mut count = 0usize;
            while let Some(id) = next {
                count = count.saturating_add(1);
                if count > 16 || id.is_empty() || !used.insert(id.clone()) || self.stopped {
                    return Err(Error::Invalid("invalid or shared date continuation".into()));
                }
                let (part, link) =
                    self.fragments
                        .get(id)
                        .and_then(Option::as_ref)
                        .ok_or_else(|| {
                            Error::Invalid("missing or ambiguous date continuation".into())
                        })?;
                if fact.text.len().saturating_add(part.len()) > 64 {
                    return Err(Error::Invalid("overlong period date".into()));
                }
                fact.text.push_str(part);
                next = link.as_ref();
            }
        }
        Ok(self.doc)
    }
}

// Keep the nearest prefix binding, including unknown namespaces that
// shadow a legitimate outer binding. Prefix spelling alone is insufficient.
fn namespace_declarations(e: &BytesStart<'_>, decoder: Decoder) -> Result<Vec<(Vec<u8>, String)>> {
    let mut bindings = Vec::new();
    if e.windows(5).any(|b| b == b"xmlns") {
        for a in e.attributes() {
            let a = a.map_err(|err| Error::Invalid(format!("namespace attribute: {err}")))?;
            if a.key.as_ref() == b"xmlns" || a.key.as_ref().starts_with(b"xmlns:") {
                let value = a
                    .decode_and_unescape_value(decoder)
                    .map_err(|err| Error::Invalid(format!("namespace binding: {err}")))?;
                bindings.push((a.key.as_ref().to_vec(), value.into_owned()));
            }
        }
    }
    Ok(bindings)
}

fn boolean_value(transform: &BooleanTransform, text: &str) -> Option<bool> {
    let (prefix, rule) = transform.format.split_once(':')?;
    if prefix.is_empty() {
        return None;
    }
    match transform.namespace.as_deref()? {
        "http://www.xbrl.org/inlineXBRL/transformation/2020-02-12"
        | "http://www.xbrl.org/inlineXBRL/transformation/2022-02-16" => match rule {
            "fixed-true" => Some(true),
            "fixed-false" => Some(false),
            _ => None,
        },
        "http://www.xbrl.org/inlineXBRL/transformation/2011-07-31"
        | "http://www.xbrl.org/inlineXBRL/transformation/2015-02-26" => match rule {
            "booleantrue" => Some(true),
            "booleanfalse" => Some(false),
            _ => None,
        },
        "http://www.sec.gov/inlineXBRL/transformation/2015-08-31" if rule == "boolballotbox" => {
            match text.trim() {
                "☐" => Some(false),
                "☑" | "☒" => Some(true),
                _ => None,
            }
        }
        _ => None,
    }
}

/// How a `format` attribute renders the displayed number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NumberFormat {
    /// `,` thousands separator, `.` decimal point (also the default with no format).
    DotDecimal,
    /// `.` thousands separator, `,` decimal point.
    CommaDecimal,
    /// Displays a dash or similar for zero.
    ZeroDash,
    /// `ixt-sec:numwordsen`: `no`, `none` or `nil` for zero.
    NumWordsEn,
    FixedZero,
    Words,
}

fn number_format(format: Option<&str>) -> Option<NumberFormat> {
    let format = match format {
        Some(f) if !f.trim().is_empty() => f,
        _ => return Some(NumberFormat::DotDecimal),
    };
    let (prefix, local) = format.split_once(':')?;
    let ixt_family = matches!(prefix, "ixt" | "ixt2" | "ixt3" | "ixt-sec");
    if !ixt_family {
        return None;
    }
    match local {
        "num-dot-decimal" | "numdotdecimal" => Some(NumberFormat::DotDecimal),
        "num-comma-decimal" | "numcommadecimal" => Some(NumberFormat::CommaDecimal),
        "zerodash" | "fixed-zero" | "fixedzero" => Some(NumberFormat::ZeroDash),
        "numwordsen" => Some(NumberFormat::NumWordsEn),
        _ => None,
    }
}

/// Multiplies by `10^scale` (or divides for negative scales) with checked arithmetic.
fn apply_scale(value: Decimal, scale: i32) -> Option<Decimal> {
    if !(-18..=18).contains(&scale) {
        return None;
    }
    let mut power = Decimal::ONE;
    for _ in 0..scale.unsigned_abs() {
        power = power.checked_mul(Decimal::TEN)?;
    }
    if scale < 0 {
        let scaled = value.checked_div(power)?;
        (scaled.checked_mul(power)? == value).then_some(scaled)
    } else {
        value.checked_mul(power)
    }
}

/// The sign is an inline attribute. Do not accept a second sign or erase
/// punctuation that could turn a misplaced decimal point into a large amount.
fn displayed_decimal(text: &str, point: char, thousands: char) -> Option<Decimal> {
    let text = text.trim();
    let (whole, fraction) = text.split_once(point).unwrap_or((text, ""));
    if !fraction.bytes().all(|b| b.is_ascii_digit()) || text.ends_with(point) {
        return None;
    }
    let separator = if whole.contains(' ') { ' ' } else { thousands };
    let grouped = whole.contains(separator);
    let mut normalized = String::with_capacity(text.len());
    for (i, part) in whole.split(separator).enumerate() {
        if !part.bytes().all(|b| b.is_ascii_digit())
            || (grouped
                && if i == 0 {
                    !(1..=3).contains(&part.len())
                } else {
                    part.len() != 3
                })
        {
            return None;
        }
        normalized.push_str(part);
    }
    if !fraction.is_empty() {
        normalized.push('.');
        normalized.push_str(fraction);
    }
    Decimal::from_str_exact(&normalized).ok()
}

/// Parses a displayed numeric value. Unknown formats yield `None` rather than a guess.
#[cfg(test)]
fn parse_amount(
    rendered: &str,
    format: Option<&str>,
    scale: Option<&str>,
    negative: bool,
) -> Option<Decimal> {
    transformed_amount(rendered, number_format(format)?, scale, negative)
}

fn transformed_amount(
    rendered: &str,
    format: NumberFormat,
    scale: Option<&str>,
    negative: bool,
) -> Option<Decimal> {
    let value = match format {
        NumberFormat::FixedZero
            if matches!(
                rendered.trim().to_ascii_lowercase().as_str(),
                "" | "no" | "none" | "not" | "nil" | "zero" | "immaterial" | "nominal"
            ) =>
        {
            Decimal::ZERO
        }
        NumberFormat::Words => {
            let word = rendered.trim().to_ascii_lowercase();
            let n = match word.as_str() {
                "no" | "none" | "nil" => 0,
                _ => [
                    "zero",
                    "one",
                    "two",
                    "three",
                    "four",
                    "five",
                    "six",
                    "seven",
                    "eight",
                    "nine",
                    "ten",
                    "eleven",
                    "twelve",
                    "thirteen",
                    "fourteen",
                    "fifteen",
                    "sixteen",
                    "seventeen",
                    "eighteen",
                    "nineteen",
                    "twenty",
                ]
                .iter()
                .position(|v| *v == word)?,
            };
            Decimal::from(u32::try_from(n).ok()?)
        }
        NumberFormat::ZeroDash | NumberFormat::FixedZero => match rendered.trim() {
            "-" | "–" | "—" | "−" | "‒" | "‐" | "‑" | "0" => Decimal::ZERO,
            _ => return None,
        },
        NumberFormat::NumWordsEn => {
            let word = rendered.trim().to_ascii_lowercase();
            if !matches!(word.as_str(), "no" | "none" | "nil") {
                return None;
            }
            Decimal::ZERO
        }
        NumberFormat::DotDecimal => displayed_decimal(rendered, '.', ',')?,
        NumberFormat::CommaDecimal => displayed_decimal(rendered, ',', '.')?,
    };
    let scale = match scale {
        Some(s) => s.trim().parse::<i32>().ok()?,
        None => 0,
    };
    let value = apply_scale(value, scale)?;
    if negative {
        Decimal::ZERO.checked_sub(value)
    } else {
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = r#"<?xml version="1.0"?>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:ix="http://www.xbrl.org/2013/inlineXBRL" xmlns:xbrli="http://www.xbrl.org/2003/instance" xmlns:xbrldi="http://xbrl.org/2006/xbrldi" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><body><div style="display:none"><ix:header><ix:resources>
<xbrli:context id="c_FY24"><xbrli:entity><xbrli:identifier scheme="http://www.sec.gov/CIK">0000123456</xbrli:identifier></xbrli:entity><xbrli:period><xbrli:startDate>2024-01-01</xbrli:startDate><xbrli:endDate>2024-12-31</xbrli:endDate></xbrli:period></xbrli:context>
<xbrli:unit id="usd"><xbrli:measure>iso4217:USD</xbrli:measure></xbrli:unit>
"#;
    const TAIL: &str = "</ix:resources></ix:header></div></body></html>";

    fn parse(body: &str) -> Result<IxbrlDocument> {
        parse_ixbrl(format!("{HEAD}{body}{TAIL}").as_bytes())
    }

    /// Parses a body that is expected to be well-formed; a failure yields an empty document,
    /// so the assertions that follow fail visibly.
    fn ok(body: &str) -> IxbrlDocument {
        parse(body).unwrap_or_default()
    }

    fn fact<'a>(doc: &'a IxbrlDocument, concept: &str) -> Option<&'a IxbrlFact> {
        doc.facts.iter().find(|f| f.concept == concept)
    }

    fn dec(s: &str) -> Option<Decimal> {
        Decimal::from_str_exact(s).ok()
    }

    #[test]
    fn fixed_boolean_uses_scoped_transform_and_retains_display() -> Result<()> {
        let d = parse(
            r#"<div xmlns:t="http://www.xbrl.org/inlineXBRL/transformation/2022-02-16">
        <ix:nonNumeric name="dei:AmendmentFlag" format="t:fixed-false"><span>THE</span></ix:nonNumeric>
        <div xmlns:t="urn:other"><ix:nonNumeric name="dei:AmendmentFlag" format="t:fixed-true">true</ix:nonNumeric></div>
        <ix:nonNumeric name="dei:AmendmentFlag" format="t:fixed-true">/A</ix:nonNumeric>
        <ix:nonNumeric name="dei:AmendmentFlag" format="t:unsupported">false</ix:nonNumeric>
        <ix:nonNumeric name="dei:AmendmentFlag" xmlns:s="http://www.sec.gov/inlineXBRL/transformation/2015-08-31" format="s:boolballotbox">&#9744;</ix:nonNumeric>
        <ix:nonNumeric name="dei:AmendmentFlag" format="t:fixed-false" xsi:nil="true"/>
        </div>"#,
        )?;
        check_eq!(d.facts.first().map(|f| f.text.as_str()), Some("THE"));
        check_eq!(
            d.facts
                .iter()
                .map(IxbrlFact::amendment_flag)
                .collect::<Vec<_>>(),
            [Some(false), None, Some(true), None, Some(false), None]
        );
        Ok(())
    }
    fn num(concept: &str, format: &str, scale: &str, sign: &str, text: &str) -> String {
        format!(
            r#"<ix:nonFraction name="{concept}" contextRef="c_FY24" unitRef="usd" decimals="-6" format="{format}" scale="{scale}" sign="{sign}">{text}</ix:nonFraction>"#
        )
    }

    #[test]
    fn plain_integer_applies_scale_and_keeps_attributes() {
        let doc = ok(
            r#"<ix:nonFraction name="us-gaap:Cash" contextRef="c_FY24" unitRef="usd" decimals="-6" scale="6">1,234</ix:nonFraction>"#,
        );
        let f = fact(&doc, "us-gaap:Cash");
        assert_eq!(f.and_then(|f| f.amount), dec("1234000000"));
        assert_eq!(f.map(|f| f.kind), Some(FactKind::NonFraction));
        assert_eq!(f.and_then(|f| f.unit_ref.as_deref()), Some("usd"));
        assert_eq!(f.and_then(|f| f.decimals.as_deref()), Some("-6"));
        assert_eq!(f.map(|f| f.context_ref.as_str()), Some("c_FY24"));
        assert_eq!(f.map(|f| f.text.as_str()), Some("1,234"));
        assert_eq!(f.map(|f| f.nil), Some(false));
    }

    #[test]
    fn ambiguous_amounts_and_conflicting_units_are_not_values() {
        for text in [
            "1,23",
            "1,23,456",
            "1 2",
            "-25",
            "1.234,56",
            "1_000",
            "0.00000000000000000000000000001",
        ] {
            assert_eq!(parse_amount(text, None, None, false), None);
        }
        assert_eq!(
            parse_amount("1", None, Some("-18"), false),
            dec("0.000000000000000001")
        );
        assert_eq!(
            parse_amount("0.00000000000001", None, Some("-18"), false),
            None
        );
        assert_eq!(parse_amount("123", Some("ixt:zerodash"), None, false), None);
        assert_eq!(
            parse_amount("-", Some("ixt:fixed-false"), None, false),
            None
        );
        assert!(
            parse(
                r#"<xbrli:unit id="usd"><xbrli:measure>iso4217:EUR</xbrli:measure></xbrli:unit>"#
            )
            .is_err()
        );
        assert!(parse(r#"<xbrli:context id="c_FY24"/>"#).is_err());
        let doc = ok(
            r#"<ix:nonFraction name="a:Nil" contextRef="c_FY24" unitRef="usd" xsi:nil="1">100</ix:nonFraction>"#,
        );
        assert_eq!(fact(&doc, "a:Nil").and_then(|f| f.amount), None);
    }

    #[test]
    fn sign_minus_negates_the_value() {
        let doc = ok(&num("us-gaap:Loss", "", "0", "-", "5"));
        assert_eq!(fact(&doc, "us-gaap:Loss").and_then(|f| f.amount), dec("-5"));
    }

    #[test]
    fn dot_decimal_format_drops_thousands_commas() {
        let doc = ok(&num(
            "us-gaap:Rev",
            "ixt:num-dot-decimal",
            "0",
            "",
            "1,234,567.89",
        ));
        assert_eq!(
            fact(&doc, "us-gaap:Rev").and_then(|f| f.amount),
            dec("1234567.89")
        );
    }

    #[test]
    fn comma_decimal_format_swaps_separators() {
        let doc = ok(&num(
            "us-gaap:Rev",
            "ixt3:numcommadecimal",
            "0",
            "",
            "1.234.567,89",
        ));
        assert_eq!(
            fact(&doc, "us-gaap:Rev").and_then(|f| f.amount),
            dec("1234567.89")
        );
    }

    #[test]
    fn inline_set_shares_resources_but_rejects_conflicts() {
        let first=br#"<html><ix:nonNumeric name="dei:EntityCentralIndexKey" contextRef="c_FY24">0000123456</ix:nonNumeric></html>"#;
        let other = format!("{HEAD}{TAIL}");
        assert!(
            parse_set(first, &[other.as_bytes().to_vec()])
                .is_ok_and(|d| d.contexts.contains_key("c_FY24") && d.facts.len() == 1)
        );
        for changed in [
            other.replace("USD", "EUR"),
            other.replace("0000123456", "0000123457"),
        ] {
            assert!(parse_set(other.as_bytes(), &[changed.into_bytes()]).is_err());
        }
    }

    #[test]
    fn nil_alias_uses_the_nearest_schema_instance_binding() {
        let good = r#"<div xmlns:xs="http://www.w3.org/2001/XMLSchema-instance"><ix:nonFraction name="a:N" xs:nil="true">42</ix:nonFraction></div>"#;
        assert!(fact(&ok(good), "a:N").is_some_and(|f| f.nil && f.amount.is_none()));
        assert!(parse(&good.replace("xs:nil=", r#"xmlns:xs="urn:other" xs:nil="#)).is_err());
        assert!(parse(&good.replace("xs:nil=", r#"xsi:nil="false" xs:nil="#)).is_err());
    }

    #[test]
    fn registered_words_and_fixed_zero_are_namespace_scoped() {
        let doc = ok(&format!(
            r#"<div xmlns:ixt="http://www.xbrl.org/inlineXBRL/transformation/2022-02-16" xmlns:ixt-sec="http://www.sec.gov/inlineXBRL/transformation/2015-08-31">{}{}{}<div xmlns:ixt-sec="urn:other">{}</div>{}</div>"#,
            num("a:Count", "ixt-sec:numwordsen", "1", "", "three"),
            num("a:Zero", "ixt:fixed-zero", "6", "", "no"),
            num("a:Unsupported", "ixt-sec:numwordsen", "0", "", "a few"),
            num("a:Rebound", "ixt-sec:numwordsen", "0", "", "three"),
            num("a:Contradiction", "ixt:fixed-zero", "0", "", "123")
        ));
        assert_eq!(fact(&doc, "a:Count").and_then(|v| v.amount), dec("30"));
        assert_eq!(fact(&doc, "a:Zero").and_then(|v| v.amount), dec("0"));
        for name in ["a:Unsupported", "a:Rebound", "a:Contradiction"] {
            assert!(fact(&doc, name).is_some_and(|v| v.amount.is_none()));
        }
    }

    #[test]
    fn zero_formats_and_no_words_yield_zero() {
        let doc = ok(&format!(
            "{}{}{}{}",
            num("a:Dash", "ixt:zerodash", "0", "", "-"),
            num("a:Fixed", "ixt:fixed-zero", "0", "", "—"),
            num("a:Words", "ixt-sec:numwordsen", "0", "", "No"),
            num("a:Other", "ixt-sec:numwordsen", "0", "", "several"),
        ));
        assert_eq!(fact(&doc, "a:Dash").and_then(|f| f.amount), dec("0"));
        assert_eq!(fact(&doc, "a:Fixed").and_then(|f| f.amount), dec("0"));
        assert_eq!(fact(&doc, "a:Words").and_then(|f| f.amount), dec("0"));
        assert_eq!(fact(&doc, "a:Other").and_then(|f| f.amount), None);
    }

    #[test]
    fn unknown_or_foreign_format_never_guesses() {
        let doc = ok(&format!(
            "{}{}",
            num("a:Date", "ixt:datedoteu", "0", "", "12.5"),
            num("a:Foreign", "bogus:num-dot-decimal", "0", "", "12.5"),
        ));
        assert_eq!(fact(&doc, "a:Date").and_then(|f| f.amount), None);
        assert_eq!(fact(&doc, "a:Foreign").and_then(|f| f.amount), None);
    }

    #[test]
    fn xsi_nil_sets_flag_and_clears_amount() {
        let doc = ok(
            r#"<ix:nonFraction name="a:Gone" contextRef="c_FY24" unitRef="usd" xsi:nil="true"></ix:nonFraction>"#,
        );
        let f = fact(&doc, "a:Gone");
        assert_eq!(f.map(|f| f.nil), Some(true));
        assert_eq!(f.and_then(|f| f.amount), None);
    }

    #[test]
    fn negative_scale_divides_by_power_of_ten() {
        let doc = ok(&num("a:Scaled", "", "-3", "", "12,345"));
        assert_eq!(fact(&doc, "a:Scaled").and_then(|f| f.amount), dec("12.345"));
    }

    #[test]
    fn out_of_range_scale_is_not_applied() {
        let doc = ok(&num("a:Huge", "", "19", "", "1"));
        assert_eq!(fact(&doc, "a:Huge").and_then(|f| f.amount), None);
    }

    #[test]
    fn nested_fact_inside_nonnumeric_is_emitted_in_order_and_text_includes_it() {
        let doc = ok(
            r#"<ix:nonNumeric name="dei:Note" contextRef="c_FY24">See <ix:nonFraction name="us-gaap:Debt" contextRef="c_FY24" unitRef="usd" scale="3">250</ix:nonFraction> million   total.</ix:nonNumeric>"#,
        );
        let names: Vec<&str> = doc.facts.iter().map(|f| f.concept.as_str()).collect();
        assert_eq!(names, ["dei:Note", "us-gaap:Debt"]);
        assert_eq!(
            doc.facts.first().map(|f| f.text.as_str()),
            Some("See 250 million total.")
        );
        assert_eq!(doc.facts.first().map(|f| f.amount), Some(None));
        assert_eq!(doc.facts.get(1).and_then(|f| f.amount), dec("250000"));
    }

    #[test]
    fn explicit_and_typed_dimensions_are_recorded_sorted()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let doc = ok(
            r#"<xbrli:context id="c_DIM"><xbrli:entity><xbrli:identifier scheme="s">1</xbrli:identifier><xbrli:segment><xbrldi:explicitMember dimension="us-gaap:StatementBusinessSegmentsAxis">abc:WidgetMember</xbrldi:explicitMember><xbrldi:explicitMember dimension="abc:Axis">abc:AMember</xbrldi:explicitMember><xbrldi:typedMember dimension="abc:Typed"><abc:Code>X</abc:Code></xbrldi:typedMember></xbrli:segment></xbrli:entity><xbrli:period><xbrli:instant>2024-06-30</xbrli:instant></xbrli:period></xbrli:context>"#,
        );
        let ctx = doc.contexts.get("c_DIM").ok_or("c_DIM missing")?;
        check_eq!(ctx.entity_scheme, "s");
        check_eq!(ctx.entity_id, "1");
        check!(ctx.has_typed_dimension);
        let axes: Vec<(&str, &str)> = ctx
            .dimensions
            .iter()
            .map(|d| (d.axis.as_str(), d.member.as_str()))
            .collect();
        check_eq!(
            axes,
            [
                ("abc:Axis", "abc:AMember"),
                ("us-gaap:StatementBusinessSegmentsAxis", "abc:WidgetMember")
            ]
        );

        Ok(())
    }

    #[test]
    fn instant_duration_and_forever_periods() {
        let doc = ok(
            r#"<xbrli:context id="c_I"><xbrli:entity><xbrli:identifier scheme="s">1</xbrli:identifier></xbrli:entity><xbrli:period><xbrli:instant>2024-06-30</xbrli:instant></xbrli:period></xbrli:context><xbrli:context id="c_F"><xbrli:entity><xbrli:identifier scheme="s">1</xbrli:identifier></xbrli:entity><xbrli:period><xbrli:forever/></xbrli:period></xbrli:context>"#,
        );
        assert_eq!(
            doc.contexts.get("c_I").map(|c| c.period.clone()),
            Some(XbrlPeriod::Instant {
                date: "2024-06-30".to_owned()
            })
        );
        assert_eq!(
            doc.contexts.get("c_F").map(|c| c.period.clone()),
            Some(XbrlPeriod::Forever)
        );
        assert_eq!(
            doc.contexts.get("c_FY24").map(|c| c.period.clone()),
            Some(XbrlPeriod::Duration {
                start: "2024-01-01".to_owned(),
                end: "2024-12-31".to_owned()
            })
        );
    }

    #[test]
    fn context_with_invalid_or_missing_period_is_skipped() {
        let doc = ok(
            r#"<xbrli:context id="c_BAD1"><xbrli:entity><xbrli:identifier scheme="s">1</xbrli:identifier></xbrli:entity><xbrli:period><xbrli:instant>06/30/2024</xbrli:instant></xbrli:period></xbrli:context><xbrli:context id="c_BAD2"><xbrli:entity><xbrli:identifier scheme="s">1</xbrli:identifier></xbrli:entity></xbrli:context><xbrli:context id="c_BAD3"><xbrli:entity><xbrli:identifier scheme="s">1</xbrli:identifier></xbrli:entity><xbrli:period><xbrli:startDate>2024-01-01</xbrli:startDate></xbrli:period></xbrli:context>"#,
        );
        assert!(!doc.contexts.contains_key("c_BAD1"));
        assert!(!doc.contexts.contains_key("c_BAD2"));
        assert!(!doc.contexts.contains_key("c_BAD3"));
        assert!(doc.contexts.contains_key("c_FY24"));
    }

    #[test]
    fn divide_unit_renders_numerator_over_denominator() {
        let doc = ok(
            r#"<xbrli:unit id="usdps"><xbrli:divide><xbrli:unitNumerator><xbrli:measure>iso4217:USD</xbrli:measure></xbrli:unitNumerator><xbrli:unitDenominator><xbrli:measure>xbrli:shares</xbrli:measure></xbrli:unitDenominator></xbrli:divide></xbrli:unit><xbrli:unit id="mix"><xbrli:divide><xbrli:unitNumerator><xbrli:measure>a:X</xbrli:measure><xbrli:measure>b:Y</xbrli:measure></xbrli:unitNumerator><xbrli:unitDenominator><xbrli:measure>xbrli:shares</xbrli:measure></xbrli:unitDenominator></xbrli:divide></xbrli:unit>"#,
        );
        assert_eq!(
            doc.units.get("usdps").map(String::as_str),
            Some("iso4217:USD/xbrli:shares")
        );
        assert_eq!(
            doc.units.get("mix").map(String::as_str),
            Some("a:X*b:Y/xbrli:shares")
        );
        assert_eq!(
            doc.units.get("usd").map(String::as_str),
            Some("iso4217:USD")
        );
    }

    #[test]
    fn entity_references_do_not_abort_parsing() {
        let doc = ok(&format!(
            "{}<ix:nonNumeric name=\"a:Txt\" contextRef=\"c_FY24\">alpha&nbsp;beta&bogus;gamma&amp;&#160;end</ix:nonNumeric>",
            num("a:Spaced", "", "0", "", "1&nbsp;234"),
        ));
        assert_eq!(fact(&doc, "a:Spaced").and_then(|f| f.amount), dec("1234"));
        assert_eq!(
            fact(&doc, "a:Txt").map(|f| f.text.as_str()),
            Some("alpha beta gamma& end")
        );
    }

    #[test]
    fn whitespace_collapses_and_text_is_capped() {
        let long = "a".repeat(MAX_FACT_TEXT_CHARS.saturating_add(500));
        let doc = ok(&format!(
            "<ix:nonNumeric name=\"a:Ws\" contextRef=\"c_FY24\">  Hello\n   world  </ix:nonNumeric><ix:nonNumeric name=\"a:Long\" contextRef=\"c_FY24\">{long}</ix:nonNumeric>{}",
            num(
                "a:Digits",
                "",
                "0",
                "",
                &"7".repeat(MAX_FACT_TEXT_CHARS.saturating_add(1))
            ),
        ));
        assert_eq!(
            fact(&doc, "a:Ws").map(|f| f.text.as_str()),
            Some("Hello world")
        );
        assert_eq!(
            fact(&doc, "a:Long").map(|f| f.text.chars().count()),
            Some(MAX_FACT_TEXT_CHARS)
        );
        assert_eq!(fact(&doc, "a:Digits").and_then(|f| f.amount), None);
    }

    #[test]
    fn fact_bound_truncates_and_sets_flag() {
        let body = format!(
            "{}{}",
            num("a:One", "", "0", "", "1"),
            num("a:Two", "", "0", "", "2")
        );
        let limits = Limits {
            max_facts: 1,
            max_contexts: 50_000,
            max_depth: 512,
        };
        let doc =
            parse_with_limits(format!("{HEAD}{body}{TAIL}").as_bytes(), limits).unwrap_or_default();
        assert_eq!(doc.facts.len(), 1);
        assert!(doc.truncated);
        assert!(!ok(&body).truncated);
    }

    #[test]
    fn context_and_depth_bounds_truncate() {
        let limits = Limits {
            max_facts: 200_000,
            max_contexts: 0,
            max_depth: 512,
        };
        let doc = parse_with_limits(format!("{HEAD}{TAIL}").as_bytes(), limits).unwrap_or_default();
        assert!(doc.contexts.is_empty());
        assert!(doc.truncated);
        let shallow = Limits {
            max_facts: 200_000,
            max_contexts: 50_000,
            max_depth: 2,
        };
        let doc =
            parse_with_limits(format!("{HEAD}{TAIL}").as_bytes(), shallow).unwrap_or_default();
        assert!(doc.truncated);
    }

    #[test]
    fn malformed_documents_return_invalid_with_position() {
        for bytes in [
            b"<html><body><ix:nonFraction name=\"a:B\">12".as_slice(),
            b"<a><b>".as_slice(),
            b"".as_slice(),
            b"<a>\xff</a>".as_slice(),
            b"<a>&#xZZ;</a>".as_slice(),
        ] {
            let err = parse_ixbrl(bytes);
            assert!(
                matches!(&err, Err(Error::Invalid(msg)) if msg.contains("byte") || msg.contains("unclosed") || msg.contains("root")),
                "{err:?}"
            );
        }
    }

    #[test]
    fn html_void_tags_without_a_slash_do_not_open_elements() {
        let doc = ok(
            r#"<p>text<br>more <ix:nonFraction name="us-gaap:Rev" contextRef="c_FY24" unitRef="usd" scale="3">1,000</ix:nonFraction></p>
<hr><img src="x.png"><META charset="utf-8"><p>after</p>"#,
        );
        let f = fact(&doc, "us-gaap:Rev");
        assert_eq!(f.and_then(|f| f.amount), dec("1000000"));
        assert_eq!(f.map(|f| f.text.as_str()), Some("1,000"));
    }

    #[test]
    fn stray_void_end_tags_are_ignored_inside_a_fact() {
        let doc = ok(
            r#"<ix:nonFraction name="us-gaap:Cash" contextRef="c_FY24" unitRef="usd" scale="0">5</br>,000</ix:nonFraction>"#,
        );
        let f = fact(&doc, "us-gaap:Cash");
        assert_eq!(f.map(|f| f.text.as_str()), Some("5,000"));
        assert_eq!(f.and_then(|f| f.amount), dec("5000"));
    }

    #[test]
    fn mismatched_end_tag_closes_the_nearest_open_element_and_its_facts() {
        let doc = ok(
            r#"<div><ix:nonFraction name="us-gaap:Cash" contextRef="c_FY24" unitRef="usd" scale="0">1,<span>234</div>567<ix:nonFraction name="us-gaap:Debt" contextRef="c_FY24" unitRef="usd" scale="0">9</ix:nonFraction>"#,
        );
        let f = fact(&doc, "us-gaap:Cash");
        assert_eq!(f.map(|f| f.text.as_str()), Some("1,234"));
        assert_eq!(f.and_then(|f| f.amount), dec("1234"));
        assert_eq!(fact(&doc, "us-gaap:Debt").and_then(|f| f.amount), dec("9"));
    }

    #[test]
    fn truncated_documents_are_invalid_errors() {
        for body in [
            r#"<p>Revenue <ix:nonFraction name="us-gaap:Rev" contextRef="c_FY24" unitRef="usd" scale="3">1,0"#,
            r#"<p>Revenue</p><p><ix:nonFraction name="us-gaap:Rev" contextRef="c_FY24""#,
            "<p>Revenue</p><p>open <span>",
        ] {
            let result = parse_ixbrl(format!("{HEAD}{body}").as_bytes());
            assert!(matches!(&result, Err(Error::Invalid(_))), "{result:?}");
        }
    }
}

#[cfg(test)]
mod continuation_tests {
    use super::*;
    #[test]
    fn dimensional_aliases_preserve_scope_and_reject_shadowing() {
        let raw = r#"<html xmlns:inst="http://www.xbrl.org/2003/instance" xmlns:dim="http://xbrl.org/2006/xbrldi">
          <inst:context id="fy"><inst:entity><inst:identifier scheme="http://www.sec.gov/CIK">123</inst:identifier>
          <inst:segment><dim:explicitMember dimension="abc:Axis">abc:Member</dim:explicitMember>
          <dim:typedMember dimension="abc:Typed"><abc:Value>1</abc:Value></dim:typedMember></inst:segment>
          </inst:entity><inst:period><inst:instant>2025-12-31</inst:instant></inst:period></inst:context></html>"#;
        for xml in [
            raw.to_owned(),
            raw.replace("xmlns:dim=", "xmlns=").replace("dim:", ""),
        ] {
            assert!(
                matches!(parse_ixbrl(xml.as_bytes()),Ok(doc) if doc.contexts.get("fy")
                .is_some_and(|c| c.has_typed_dimension && c.dimensions.len()==1
                    && c.dimensions.first().is_some_and(|d| d.axis=="abc:Axis" && d.member=="abc:Member")))
            );
        }
        let bad = raw.replace("<inst:segment>", r#"<inst:segment xmlns:dim="urn:other">"#);
        assert!(parse_ixbrl(bad.as_bytes()).is_err());
        assert!(
            parse_ixbrl(
                raw.replace("dim:typedMember", "unknown:typedMember")
                    .as_bytes()
            )
            .is_err()
        );
    }

    #[test]
    fn instance_alias_respects_shadowed_namespace() {
        let raw=br#"<html xmlns:i="http://www.xbrl.org/2003/instance"><i:context id="fy"><i:entity><i:identifier scheme="http://www.sec.gov/CIK">123</i:identifier></i:entity><i:period><i:instant>2025-12-31</i:instant></i:period></i:context><div xmlns:i="urn:other"><i:context id="bad"><i:instant>2024-12-31</i:instant></i:context></div></html>"#;
        assert!(
            matches!(parse_ixbrl(raw),Ok(doc) if doc.contexts.len()==1&&doc.contexts.get("fy").is_some_and(|c|c.entity_id=="123"))
        );
    }
    #[test]
    fn cover_date_uses_explicit_links_instead_of_adjacent_text() {
        let s=br#"<html><ix:continuation id="b">2025</ix:continuation><ix:nonNumeric name="dei:DocumentPeriodEndDate" continuedAt="a">December 31</ix:nonNumeric>2026<ix:continuation id="a" continuedAt="b">, </ix:continuation></html>"#;
        assert!(
            matches!(parse_ixbrl(s),Ok(doc)if doc.facts.first().is_some_and(|f|f.text=="December 31,2025"))
        );
    }
    #[test]
    fn invalid_date_references_fail_closed() {
        for fragment in [
            "",
            r#"<ix:continuation id="a">1</ix:continuation><ix:continuation id="a">2</ix:continuation>"#,
            r#"<ix:continuation id="a" continuedAt="a">3</ix:continuation>"#,
        ] {
            let s = format!(
                r#"<html><ix:nonNumeric name="dei:DocumentPeriodEndDate" continuedAt="a">January 1</ix:nonNumeric>{fragment}</html>"#
            );
            assert!(parse_ixbrl(s.as_bytes()).is_err());
        }
    }
}
