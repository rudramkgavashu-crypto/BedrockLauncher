//! A small, dependency-free JSON reader and writer.
//!
//! The launcher stores its settings, profiles, version catalogs and the GDK install record as
//! JSON. The original C# code used Newtonsoft.Json; this crate cannot take external
//! dependencies, so this module provides the subset that is needed:
//!
//! * a strict [`Json`] parser (RFC 8259) with duplicate-key last-wins semantics,
//! * a pretty printer with stable key order for configuration files,
//! * JSON-pointer style helpers ([`Json::get`], [`Json::at`]) and typed accessors that return
//!   [`Error`] instead of panicking.
//!
//! Number formatting follows the common `Newtonsoft` behaviour: integral values print without a
//! fractional part, `f64` values print with the shortest representation that round-trips.

use std::collections::BTreeMap;
use std::fmt;
use std::fmt::Write as _;

use crate::error::{Error, Result};

/// Maximum nesting depth accepted by the parser. Configuration files never come close; the limit
/// keeps a hostile document from blowing the stack.
pub const MAX_DEPTH: usize = 128;

/// Parsing failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonError {
    pub message: String,
    pub offset: usize,
    pub line: usize,
    pub column: usize,
}

impl fmt::Display for JsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "invalid JSON at line {}, column {} (byte {}): {}",
            self.line, self.column, self.offset, self.message
        )
    }
}

impl std::error::Error for JsonError {}

/// A JSON value.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Json {
    #[default]
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Json>),
    Object(BTreeMap<String, Json>),
}

impl From<bool> for Json {
    fn from(value: bool) -> Self {
        Json::Bool(value)
    }
}

impl From<&str> for Json {
    fn from(value: &str) -> Self {
        Json::String(value.to_owned())
    }
}

impl From<String> for Json {
    fn from(value: String) -> Self {
        Json::String(value)
    }
}

impl From<i64> for Json {
    fn from(value: i64) -> Self {
        Json::Number(value as f64)
    }
}

impl From<u64> for Json {
    fn from(value: u64) -> Self {
        Json::Number(value as f64)
    }
}

impl From<usize> for Json {
    fn from(value: usize) -> Self {
        Json::Number(value as f64)
    }
}

impl From<f64> for Json {
    fn from(value: f64) -> Self {
        Json::Number(value)
    }
}

impl From<Vec<Json>> for Json {
    fn from(value: Vec<Json>) -> Self {
        Json::Array(value)
    }
}

impl From<Option<String>> for Json {
    fn from(value: Option<String>) -> Self {
        match value {
            Some(value) => Json::String(value),
            None => Json::Null,
        }
    }
}

impl From<Option<&str>> for Json {
    fn from(value: Option<&str>) -> Self {
        match value {
            Some(value) => Json::String(value.to_owned()),
            None => Json::Null,
        }
    }
}

impl From<BTreeMap<String, Json>> for Json {
    fn from(value: BTreeMap<String, Json>) -> Self {
        Json::Object(value)
    }
}

impl Json {
    /// Parses a JSON document.
    pub fn parse(text: &str) -> std::result::Result<Json, JsonError> {
        let mut parser = Parser::new(text);
        parser.skip_whitespace();
        let value = parser.parse_value(0)?;
        parser.skip_whitespace();
        if parser.pos != parser.bytes.len() {
            return Err(parser.error("trailing characters after the document"));
        }
        Ok(value)
    }

    /// Serialises compactly (used for one-line catalogues and log output).
    pub fn to_compact(&self) -> String {
        let mut out = String::new();
        write_value(&mut out, self, None, 0);
        out
    }

    /// Serialises with two-space indentation and a trailing newline.
    pub fn to_pretty(&self) -> String {
        let mut out = String::new();
        write_value(&mut out, self, Some(2), 0);
        out.push('\n');
        out
    }

    /// Returns the type name used in error messages.
    pub fn type_name(&self) -> &'static str {
        match self {
            Json::Null => "null",
            Json::Bool(_) => "boolean",
            Json::Number(_) => "number",
            Json::String(_) => "string",
            Json::Array(_) => "array",
            Json::Object(_) => "object",
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Json::Null)
    }

    /// Object member lookup (case-sensitive).
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(map) => map.get(key),
            _ => None,
        }
    }

    /// Object member lookup that ignores ASCII case, used for records written by older releases.
    pub fn get_ignore_case(&self, key: &str) -> Option<&Json> {
        let value = self.get(key);
        if value.is_some() {
            return value;
        }
        match self {
            Json::Object(map) => map
                .iter()
                .find(|(candidate, _)| candidate.eq_ignore_ascii_case(key))
                .map(|(_, value)| value),
            _ => None,
        }
    }

    /// Walks a path of object keys, returning `None` as soon as a step is missing.
    pub fn at(&self, path: &[&str]) -> Option<&Json> {
        let mut current = self;
        for key in path {
            current = current.get(key)?;
        }
        Some(current)
    }

    /// Array view, or an empty slice when the value is not an array.
    pub fn as_array(&self) -> &[Json] {
        match self {
            Json::Array(items) => items,
            _ => &[],
        }
    }

    pub fn as_object(&self) -> Option<&BTreeMap<String, Json>> {
        match self {
            Json::Object(map) => Some(map),
            _ => None,
        }
    }

    /// Optional string member: missing or `null` yields `None`, other types are an error.
    pub fn opt_str(&self, key: &str) -> Result<Option<&str>> {
        match self.get(key) {
            None | Some(Json::Null) => Ok(None),
            Some(Json::String(value)) => Ok(Some(value)),
            Some(other) => Err(Error::invalid(format!(
                "'{}' must be a string, found {}",
                key,
                other.type_name()
            ))),
        }
    }

    /// String member with a default for missing/`null`.
    pub fn str_or<'a>(&'a self, key: &str, default: &'a str) -> Result<&'a str> {
        Ok(self.opt_str(key)?.unwrap_or(default))
    }

    /// Required string member.
    pub fn require_str(&self, key: &str) -> Result<&str> {
        self.opt_str(key)?
            .ok_or_else(|| Error::invalid(format!("missing required string '{key}'")))
    }

    /// Optional boolean member. Numeric 0/1 is accepted because older configs wrote numbers.
    pub fn opt_bool(&self, key: &str) -> Result<Option<bool>> {
        match self.get(key) {
            None | Some(Json::Null) => Ok(None),
            Some(Json::Bool(value)) => Ok(Some(*value)),
            Some(Json::Number(value)) => Ok(Some(*value != 0.0)),
            Some(other) => Err(Error::invalid(format!(
                "'{}' must be a boolean, found {}",
                key,
                other.type_name()
            ))),
        }
    }

    /// The value itself as a string, for callers that already hold the member.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::String(value) => Some(value),
            _ => None,
        }
    }

    /// The value itself as a boolean (numbers count as `!= 0`, matching [`Json::opt_bool`]).
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Json::Bool(value) => Some(*value),
            Json::Number(value) => Some(*value != 0.0),
            _ => None,
        }
    }

    /// The value itself as an integer, `None` when it is fractional or not a number.
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Json::Number(value) if value.fract() == 0.0 && value.is_finite() => Some(*value as i64),
            _ => None,
        }
    }

    pub fn bool_or(&self, key: &str, default: bool) -> Result<bool> {
        Ok(self.opt_bool(key)?.unwrap_or(default))
    }

    /// Optional integer member. Integral floats are accepted; fractional values are an error.
    pub fn opt_i64(&self, key: &str) -> Result<Option<i64>> {
        match self.get(key) {
            None | Some(Json::Null) => Ok(None),
            Some(Json::Number(value)) => {
                if value.fract() != 0.0 || !value.is_finite() {
                    Err(Error::invalid(format!("'{key}' must be an integer")))
                } else {
                    Ok(Some(*value as i64))
                }
            }
            Some(other) => Err(Error::invalid(format!(
                "'{}' must be an integer, found {}",
                key,
                other.type_name()
            ))),
        }
    }

    pub fn i64_or(&self, key: &str, default: i64) -> Result<i64> {
        Ok(self.opt_i64(key)?.unwrap_or(default))
    }

    /// Optional number member, accepting integers and finite floats.
    pub fn opt_f64(&self, key: &str) -> Result<Option<f64>> {
        match self.get(key) {
            None | Some(Json::Null) => Ok(None),
            Some(Json::Number(value)) => Ok(Some(*value)),
            Some(other) => Err(Error::invalid(format!(
                "'{}' must be a number, found {}",
                key,
                other.type_name()
            ))),
        }
    }

    /// Optional array of strings.
    pub fn opt_str_array(&self, key: &str) -> Result<Option<Vec<String>>> {
        match self.get(key) {
            None | Some(Json::Null) => Ok(None),
            Some(Json::Array(items)) => {
                let mut strings = Vec::with_capacity(items.len());
                for item in items {
                    match item {
                        Json::String(value) => strings.push(value.clone()),
                        Json::Null => {}
                        other => {
                            return Err(Error::invalid(format!(
                                "'{}' must only contain strings, found {}",
                                key,
                                other.type_name()
                            )))
                        }
                    }
                }
                Ok(Some(strings))
            }
            Some(other) => Err(Error::invalid(format!(
                "'{}' must be an array of strings, found {}",
                key,
                other.type_name()
            ))),
        }
    }

    /// Inserts an object member, turning non-objects into objects first.
    pub fn set(&mut self, key: impl Into<String>, value: impl Into<Json>) {
        let key = key.into();
        if !matches!(self, Json::Object(_)) {
            *self = Json::Object(BTreeMap::new());
        }
        if let Json::Object(map) = self {
            map.insert(key, value.into());
        }
    }

    /// Builder helper: inserts a member and returns `self`.
    pub fn with(mut self, key: impl Into<String>, value: impl Into<Json>) -> Json {
        self.set(key, value);
        self
    }

    /// Recursively merges `other` into `self`. Objects merge member-wise, everything else is
    /// replaced. Used to overlay partial documents onto defaults.
    pub fn merge(&mut self, other: &Json) {
        match (self, other) {
            (Json::Object(target), Json::Object(source)) => {
                for (key, value) in source {
                    match target.get_mut(key) {
                        Some(existing) => existing.merge(value),
                        None => {
                            target.insert(key.clone(), value.clone());
                        }
                    }
                }
            }
            (target, source) => *target = source.clone(),
        }
    }
}

/// Convenience: build an object from an iterator of pairs.
pub fn object<I, K, V>(pairs: I) -> Json
where
    I: IntoIterator<Item = (K, V)>,
    K: Into<String>,
    V: Into<Json>,
{
    let mut map = BTreeMap::new();
    for (key, value) in pairs {
        map.insert(key.into(), value.into());
    }
    Json::Object(map)
}

// ---------------------------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------------------------

struct Parser<'a> {
    bytes: &'a [u8],
    text: &'a str,
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(text: &'a str) -> Self {
        Parser {
            bytes: text.as_bytes(),
            text,
            pos: 0,
        }
    }

    fn error(&self, message: impl Into<String>) -> JsonError {
        let offset = self.pos.min(self.bytes.len());
        let consumed = &self.text[..self.line_end(offset)];
        let line = consumed.matches('\n').count() + 1;
        let column = consumed
            .rsplit('\n')
            .next()
            .map(|s| s.chars().count())
            .unwrap_or(1)
            + 1;
        JsonError {
            message: message.into(),
            offset,
            line,
            column,
        }
    }

    /// Byte index of the next newline at or after `offset`, or the document length.
    fn line_end(&self, offset: usize) -> usize {
        match self.text[offset..].find('\n') {
            Some(index) => offset + index,
            None => self.bytes.len(),
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn advance(&mut self) -> Option<u8> {
        let byte = self.peek();
        if byte.is_some() {
            self.pos += 1;
        }
        byte
    }

    fn skip_whitespace(&mut self) {
        while let Some(byte) = self.peek() {
            match byte {
                b' ' | b'\t' | b'\n' | b'\r' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn expect(&mut self, byte: u8) -> std::result::Result<(), JsonError> {
        if self.peek() == Some(byte) {
            self.pos += 1;
            Ok(())
        } else {
            Err(self.error(format!("expected '{}'", byte as char)))
        }
    }

    fn parse_value(&mut self, depth: usize) -> std::result::Result<Json, JsonError> {
        if depth > MAX_DEPTH {
            return Err(self.error("document is nested too deeply"));
        }
        match self.peek() {
            None => Err(self.error("unexpected end of document")),
            Some(b'{') => self.parse_object(depth),
            Some(b'[') => self.parse_array(depth),
            Some(b'"') => Ok(Json::String(self.parse_string()?)),
            Some(b't') => {
                self.parse_literal("true")?;
                Ok(Json::Bool(true))
            }
            Some(b'f') => {
                self.parse_literal("false")?;
                Ok(Json::Bool(false))
            }
            Some(b'n') => {
                self.parse_literal("null")?;
                Ok(Json::Null)
            }
            Some(byte) if byte == b'-' || byte.is_ascii_digit() => self.parse_number(),
            Some(byte) => Err(self.error(format!("unexpected character '{}'", byte as char))),
        }
    }

    fn parse_literal(&mut self, literal: &str) -> std::result::Result<(), JsonError> {
        if self.bytes[self.pos..].starts_with(literal.as_bytes()) {
            self.pos += literal.len();
            Ok(())
        } else {
            Err(self.error(format!("expected '{literal}'")))
        }
    }

    fn parse_object(&mut self, depth: usize) -> std::result::Result<Json, JsonError> {
        self.expect(b'{')?;
        let mut map = BTreeMap::new();
        self.skip_whitespace();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Json::Object(map));
        }
        loop {
            self.skip_whitespace();
            if self.peek() != Some(b'"') {
                return Err(self.error("expected an object key"));
            }
            let key = self.parse_string()?;
            self.skip_whitespace();
            self.expect(b':')?;
            self.skip_whitespace();
            let value = self.parse_value(depth + 1)?;
            // Duplicate keys: last one wins (same as Newtonsoft.Json).
            map.insert(key, value);
            self.skip_whitespace();
            match self.advance() {
                Some(b',') => continue,
                Some(b'}') => break,
                _ => return Err(self.error("expected ',' or '}'")),
            }
        }
        Ok(Json::Object(map))
    }

    fn parse_array(&mut self, depth: usize) -> std::result::Result<Json, JsonError> {
        self.expect(b'[')?;
        let mut items = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Json::Array(items));
        }
        loop {
            self.skip_whitespace();
            items.push(self.parse_value(depth + 1)?);
            self.skip_whitespace();
            match self.advance() {
                Some(b',') => continue,
                Some(b']') => break,
                _ => return Err(self.error("expected ',' or ']'")),
            }
        }
        Ok(Json::Array(items))
    }

    fn parse_string(&mut self) -> std::result::Result<String, JsonError> {
        self.expect(b'"')?;
        let mut out = String::new();
        loop {
            match self.advance() {
                None => return Err(self.error("unterminated string")),
                Some(b'"') => return Ok(out),
                Some(b'\\') => {
                    let escape = self
                        .advance()
                        .ok_or_else(|| self.error("unterminated escape sequence"))?;
                    match escape {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => out.push(self.parse_unicode_escape()?),
                        other => {
                            return Err(self
                                .error(format!("invalid escape sequence '\\{}'", other as char)))
                        }
                    }
                }
                Some(byte) if byte < 0x20 => {
                    return Err(self.error("control characters must be escaped in strings"))
                }
                Some(byte) if byte < 0x80 => out.push(byte as char),
                Some(byte) => {
                    // Multi-byte UTF-8: re-read the whole character from the source text.
                    let start = self.pos - 1;
                    let rest = &self.text[start..];
                    let ch = rest
                        .chars()
                        .next()
                        .ok_or_else(|| self.error("invalid UTF-8 sequence"))?;
                    out.push(ch);
                    self.pos = start + ch.len_utf8();
                    let _ = byte;
                }
            }
        }
    }

    fn parse_unicode_escape(&mut self) -> std::result::Result<char, JsonError> {
        let high = self.parse_hex4()?;
        // Surrogate pairs: a high surrogate must be followed by `\uXXXX` low surrogate.
        if (0xD800..=0xDBFF).contains(&high) {
            if self.pos + 2 <= self.bytes.len()
                && self.bytes[self.pos] == b'\\'
                && self.bytes[self.pos + 1] == b'u'
            {
                self.pos += 2;
                let low = self.parse_hex4()?;
                if !(0xDC00..=0xDFFF).contains(&low) {
                    return Err(self.error("invalid low surrogate in \\u escape"));
                }
                let code = 0x10000 + (((high as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                return char::from_u32(code)
                    .ok_or_else(|| self.error("invalid surrogate pair in \\u escape"));
            }
            return Err(self.error("unpaired high surrogate in \\u escape"));
        }
        if (0xDC00..=0xDFFF).contains(&high) {
            return Err(self.error("unpaired low surrogate in \\u escape"));
        }
        char::from_u32(high as u32).ok_or_else(|| self.error("invalid \\u escape"))
    }

    fn parse_hex4(&mut self) -> std::result::Result<u16, JsonError> {
        if self.pos + 4 > self.bytes.len() {
            return Err(self.error("truncated \\u escape"));
        }
        let mut value: u16 = 0;
        for _ in 0..4 {
            let byte = self.bytes[self.pos];
            let digit = match byte {
                b'0'..=b'9' => byte - b'0',
                b'a'..=b'f' => byte - b'a' + 10,
                b'A'..=b'F' => byte - b'A' + 10,
                _ => return Err(self.error("invalid hex digit in \\u escape")),
            };
            value = value * 16 + digit as u16;
            self.pos += 1;
        }
        Ok(value)
    }

    fn parse_number(&mut self) -> std::result::Result<Json, JsonError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        // Integer part.
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(byte) if byte.is_ascii_digit() => {
                while matches!(self.peek(), Some(b) if b.is_ascii_digit()) {
                    self.pos += 1;
                }
            }
            _ => return Err(self.error("expected a digit")),
        }
        // Fraction.
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(b) if b.is_ascii_digit()) {
                return Err(self.error("expected a digit after the decimal point"));
            }
            while matches!(self.peek(), Some(b) if b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        // Exponent.
        if matches!(self.peek(), Some(b'e') | Some(b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+') | Some(b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b) if b.is_ascii_digit()) {
                return Err(self.error("expected a digit in the exponent"));
            }
            while matches!(self.peek(), Some(b) if b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        let text = &self.text[start..self.pos];
        let value: f64 = text
            .parse()
            .map_err(|_| self.error(format!("'{text}' is not a valid number")))?;
        if !value.is_finite() {
            return Err(self.error("number is out of range"));
        }
        Ok(Json::Number(value))
    }
}

// ---------------------------------------------------------------------------------------------
// Writer
// ---------------------------------------------------------------------------------------------

fn write_indent(out: &mut String, indent: Option<usize>, level: usize) {
    if let Some(width) = indent {
        out.push('\n');
        for _ in 0..width * level {
            out.push(' ');
        }
    }
}

fn write_value(out: &mut String, value: &Json, indent: Option<usize>, level: usize) {
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(true) => out.push_str("true"),
        Json::Bool(false) => out.push_str("false"),
        Json::Number(number) => out.push_str(&format_number(*number)),
        Json::String(text) => write_string(out, text),
        Json::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_indent(out, indent, level + 1);
                write_value(out, item, indent, level + 1);
            }
            write_indent(out, indent, level);
            out.push(']');
        }
        Json::Object(map) => {
            if map.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (index, (key, item)) in map.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_indent(out, indent, level + 1);
                write_string(out, key);
                out.push(':');
                if indent.is_some() {
                    out.push(' ');
                }
                write_value(out, item, indent, level + 1);
            }
            write_indent(out, indent, level);
            out.push('}');
        }
    }
}

/// Formats a number the way configuration files expect it: integral values without a decimal
/// part, everything else with the shortest round-tripping representation.
pub fn format_number(number: f64) -> String {
    if !number.is_finite() {
        return "null".to_owned();
    }
    if number == 0.0 {
        return "0".to_owned();
    }
    if number.fract() == 0.0 && number.abs() < 1e15 {
        return format!("{}", number as i64);
    }
    // Huge (or tiny) magnitudes use exponent notation, which is valid JSON and stays short.
    if number.abs() >= 1e15 || number.abs() < 1e-6 {
        return format!("{number:e}");
    }
    let mut text = String::new();
    // `{}` on f64 uses the shortest representation that round-trips.
    let _ = write!(&mut text, "{number}");
    text
}

fn write_string(out: &mut String, text: &str) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ch if (ch as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", ch as u32);
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_scalars() {
        assert_eq!(Json::parse("null").unwrap(), Json::Null);
        assert_eq!(Json::parse("true").unwrap(), Json::Bool(true));
        assert_eq!(Json::parse("false").unwrap(), Json::Bool(false));
        assert_eq!(Json::parse(" 12 ").unwrap(), Json::Number(12.0));
        assert_eq!(Json::parse("-3.5e2").unwrap(), Json::Number(-350.0));
        assert_eq!(Json::parse("\"hi\"").unwrap(), Json::String("hi".into()));
    }

    #[test]
    fn parses_structures() {
        let value = Json::parse(r#"{"a":[1,2,{"b":null}],"c":"x"}"#).unwrap();
        assert_eq!(value.at(&["a", "2", "b"]), None);
        assert_eq!(value.get("a").unwrap().as_array().len(), 3);
        assert_eq!(value.require_str("c").unwrap(), "x");
    }

    #[test]
    fn rejects_invalid_documents() {
        for bad in [
            "",
            "{",
            "{}x",
            "{\"a\" 1}",
            "[1,]",
            "\"unterminated",
            "01",
            "1.",
            "tru",
            "{\"a\":1}{}",
        ] {
            assert!(Json::parse(bad).is_err(), "expected {bad:?} to fail");
        }
    }

    #[test]
    fn reports_position() {
        let error = Json::parse("{\n  \"a\": ,\n}").unwrap_err();
        assert_eq!(error.line, 2);
        assert!(error.column > 1);
    }

    #[test]
    fn round_trips_unicode_and_escapes() {
        let text = "{\"k\":\"héllo \\u00e9 \\ud83d\\ude00 \\n\"}";
        let value = Json::parse(text).unwrap();
        let encoded = value.to_compact();
        assert_eq!(Json::parse(&encoded).unwrap(), value);
        assert!(encoded.contains("héllo"));
    }

    #[test]
    fn duplicate_keys_last_wins() {
        let value = Json::parse(r#"{"a":1,"a":2}"#).unwrap();
        assert_eq!(value.get("a"), Some(&Json::Number(2.0)));
    }

    #[test]
    fn pretty_output_is_stable() {
        let value = object([
            ("b", Json::from(1i64)),
            ("a", Json::Array(vec![Json::from(true), Json::from("x")])),
        ]);
        let pretty = value.to_pretty();
        assert_eq!(
            pretty,
            "{\n  \"a\": [\n    true,\n    \"x\"\n  ],\n  \"b\": 1\n}\n"
        );
        assert_eq!(Json::parse(&pretty).unwrap(), value);
    }

    #[test]
    fn accessors_report_type_errors() {
        let value = Json::parse(r#"{"n":"x","f":1.5}"#).unwrap();
        assert!(value.opt_bool("n").is_err());
        assert!(value.opt_i64("f").is_err());
        assert_eq!(value.i64_or("missing", 7).unwrap(), 7);
        assert!(value.bool_or("missing", true).unwrap());
    }

    #[test]
    fn merge_overlays_objects() {
        let mut base = Json::parse(r#"{"a":{"x":1,"y":2},"b":3}"#).unwrap();
        let overlay = Json::parse(r#"{"a":{"y":9,"z":0},"b":null}"#).unwrap();
        base.merge(&overlay);
        assert_eq!(base.at(&["a", "x"]), Some(&Json::Number(1.0)));
        assert_eq!(base.at(&["a", "y"]), Some(&Json::Number(9.0)));
        assert_eq!(base.at(&["a", "z"]), Some(&Json::Number(0.0)));
        assert_eq!(base.get("b"), Some(&Json::Null));
    }

    #[test]
    fn depth_limit_is_enforced() {
        let deep = "[".repeat(MAX_DEPTH + 5);
        assert!(Json::parse(&deep).is_err());
    }

    #[test]
    fn numbers_format_compactly() {
        assert_eq!(format_number(3.0), "3");
        assert_eq!(format_number(-0.5), "-0.5");
        assert_eq!(format_number(1e300), "1e300");
        assert_eq!(format_number(f64::NAN), "null");
    }
}
