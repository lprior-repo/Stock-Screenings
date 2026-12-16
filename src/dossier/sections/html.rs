//! HTML5 tokenization for primary documents and exhibit bodies. Keep the XML
//! extractor separate for legacy dossier output and namespace-sensitive facts.
use super::{Renderer, is_block, is_skipped, is_void_element};
use crate::error::{Error, Result};
use html5ever::tokenizer::{
    BufferQueue, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, states::RawKind,
};
use std::cell::RefCell;

#[derive(Default)]
struct Document {
    text: Renderer,
    pre: bool,
    links: Vec<String>,
    hidden: Vec<html5ever::LocalName>,
}

impl Document {
    fn handle(&mut self, token: Token) -> Result<TokenSinkResult<()>> {
        let next = TokenSinkResult::Continue;
        let tag = match token {
            Token::CharacterTokens(chars) if self.hidden.is_empty() => {
                if self.pre {
                    for character in chars.chars() {
                        if character == '\n' {
                            self.text.end_line()?;
                        } else {
                            self.text.push_char(character);
                        }
                    }
                } else {
                    self.text.text(&chars)?;
                }
                return Ok(next);
            }
            Token::TagToken(tag) => tag,
            _ => return Ok(next),
        };
        let name: &str = tag.name.as_ref();
        let empty = tag.self_closing || is_void_element(name.as_bytes());
        if tag.kind == TagKind::EndTag {
            if !self.hidden.is_empty() {
                if let Some(i) = self.hidden.iter().rposition(|t| t == &tag.name) {
                    self.hidden.truncate(i);
                }
            } else if is_block(name.as_bytes()) || name == "pre" {
                if name == "pre" {
                    self.pre = false;
                }
                self.text.end_line()?;
            }
            return Ok(next);
        }
        let raw = match name {
            "script" => TokenSinkResult::RawData(RawKind::ScriptData),
            "style" => TokenSinkResult::RawData(RawKind::Rawtext),
            _ => next,
        };
        let hidden = !self.hidden.is_empty()
            || is_skipped(name.as_bytes(), name.as_bytes())
            || matches!(name, "ix:hidden" | "template" | "noscript")
            || tag.attrs.iter().any(|a| match a.name.local.as_ref() {
                "hidden" => true,
                "style" => {
                    let compact: String = a
                        .value
                        .chars()
                        .filter(|c| !c.is_ascii_whitespace())
                        .map(|c| c.to_ascii_lowercase())
                        .collect();
                    compact.contains("display:none") || compact.contains("visibility:hidden")
                }
                _ => false,
            });
        if hidden {
            if !empty {
                if self.hidden.len() >= 512 {
                    return Err(Error::Limit("hidden HTML depth".into()));
                }
                self.hidden.push(tag.name);
            }
            return Ok(raw);
        }
        if is_block(name.as_bytes()) || name == "pre" {
            self.text.end_line()?;
        }
        match name {
            "pre" => self.pre = !empty,
            "a" => {
                for attr in tag
                    .attrs
                    .iter()
                    .filter(|a| &*a.name.local == "href" && !a.value.starts_with('#'))
                {
                    if self.links.len() >= 50_000 || attr.value.len() > 4096 {
                        return Err(Error::Limit("filing hyperlink bounds".into()));
                    }
                    self.links.push(attr.value.to_string());
                }
            }
            "tr" => self.text.row_cells = 0,
            "th" | "td" => {
                if self.text.row_cells > 0 && !self.text.cur.is_empty() {
                    self.text.cur.truncate(self.text.cur.trim_end().len());
                    self.text.cur.push_str(" | ");
                }
                self.text.row_cells = self.text.row_cells.saturating_add(1);
            }
            _ => {}
        }
        Ok(raw)
    }
}

struct Sink(RefCell<Result<Document>>);

impl TokenSink for Sink {
    type Handle = ();
    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        let mut state = self.0.borrow_mut();
        if let Ok(doc) = state.as_mut() {
            match doc.handle(token) {
                Ok(action) => return action,
                Err(e) => *state = Err(e),
            }
        }
        TokenSinkResult::Continue
    }
}

pub(in crate::dossier) fn render_document(text: &str) -> Result<(Vec<String>, Vec<String>)> {
    let tokenizer = Tokenizer::new(
        Sink(RefCell::new(Ok(Document::default()))),
        Default::default(),
    );
    let queue = BufferQueue::default();
    queue.push_back(text.into());
    let _state = tokenizer.feed(&queue);
    if !queue.is_empty() {
        return Err(Error::Invalid("incomplete HTML tokenization".into()));
    }
    tokenizer.end();
    let mut doc = tokenizer.sink.0.into_inner()?;
    if !doc.hidden.is_empty() {
        return Err(Error::Invalid("unterminated hidden HTML section".into()));
    }
    doc.text.end_line()?;
    Ok((doc.text.lines, doc.links))
}
