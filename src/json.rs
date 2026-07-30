//! A small JSON reader and writer, used by the WebAssembly surface.
//!
//! Hand-written rather than pulled in as a dependency: the engine has no other
//! dependencies, and a policy engine compiled to WebAssembly is shipped to
//! browsers, where every kilobyte is paid for on each load.
//!
//! Only what the boundary needs is here — values in, values out, and
//! diagnostics as text.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::value::Value;

/// How deeply JSON may nest before parsing gives up.
///
/// Comfortably above what a stored program needs: encoding one syntax tree
/// level takes about three JSON levels, so this has to clear three times the
/// engine's own depth limit or a valid program could not be written out and
/// read back.
const MAX_DEPTH: usize = 512;

/// A parsed JSON value.
#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Json>),
    Object(BTreeMap<String, Json>),
}

impl Json {
    /// Renders as compact JSON.
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        self.write(&mut out);
        out
    }

    fn write(&self, out: &mut String) {
        match self {
            Json::Null => out.push_str("null"),
            Json::Bool(true) => out.push_str("true"),
            Json::Bool(false) => out.push_str("false"),

            Json::Number(n) => {
                if n.is_finite() {
                    // Whole numbers render without a trailing `.0`, which reads
                    // better and round-trips identically.
                    if n.fract() == 0.0 && n.abs() < 1e15 {
                        let _ = write!(out, "{}", *n as i64);
                    } else {
                        let _ = write!(out, "{n}");
                    }
                } else {
                    out.push_str("null");
                }
            }

            Json::String(s) => write_string(s, out),

            Json::Array(items) => {
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    item.write(out);
                }
                out.push(']');
            }

            Json::Object(fields) => {
                out.push('{');
                for (index, (key, value)) in fields.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    write_string(key, out);
                    out.push(':');
                    value.write(out);
                }
                out.push('}');
            }
        }
    }

    /// Convenience for building an object.
    pub fn object(fields: impl IntoIterator<Item = (String, Json)>) -> Json {
        Json::Object(fields.into_iter().collect())
    }

    pub fn string(text: impl Into<String>) -> Json {
        Json::String(text.into())
    }

    pub fn as_object(&self) -> Option<&BTreeMap<String, Json>> {
        match self {
            Json::Object(fields) => Some(fields),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Json]> {
        match self {
            Json::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::String(text) => Some(text),
            _ => None,
        }
    }
}

fn write_string(text: &str, out: &mut String) {
    out.push('"');

    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }

    out.push('"');
}

/// Why a JSON document could not be read.
#[derive(Debug, Clone, PartialEq)]
pub struct JsonError {
    pub message: String,
    pub offset: usize,
}

impl std::fmt::Display for JsonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} at byte {}", self.message, self.offset)
    }
}

impl std::error::Error for JsonError {}

/// Reads one JSON value, requiring the whole input to be consumed.
pub fn parse(src: &str) -> Result<Json, JsonError> {
    let mut reader = Reader {
        bytes: src.as_bytes(),
        pos: 0,
        depth: 0,
    };

    let value = reader.value()?;
    reader.skip_whitespace();

    if reader.pos != reader.bytes.len() {
        return Err(reader.error("unexpected trailing input"));
    }

    Ok(value)
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> Reader<'a> {
    fn error(&self, message: &str) -> JsonError {
        JsonError {
            message: message.to_string(),
            offset: self.pos,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn expect(&mut self, byte: u8) -> Result<(), JsonError> {
        if self.peek() == Some(byte) {
            self.pos += 1;
            Ok(())
        } else {
            Err(self.error(&format!("expected `{}`", byte as char)))
        }
    }

    fn literal(&mut self, word: &str) -> Result<(), JsonError> {
        if self.bytes[self.pos..].starts_with(word.as_bytes()) {
            self.pos += word.len();
            Ok(())
        } else {
            Err(self.error(&format!("expected `{word}`")))
        }
    }

    fn value(&mut self) -> Result<Json, JsonError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(self.error("nested too deeply"));
        }

        self.skip_whitespace();

        let value = match self.peek() {
            Some(b'n') => {
                self.literal("null")?;
                Json::Null
            }
            Some(b't') => {
                self.literal("true")?;
                Json::Bool(true)
            }
            Some(b'f') => {
                self.literal("false")?;
                Json::Bool(false)
            }
            Some(b'"') => Json::String(self.string()?),
            Some(b'[') => self.array()?,
            Some(b'{') => self.object()?,
            Some(b'-' | b'0'..=b'9') => self.number()?,
            Some(_) => return Err(self.error("unexpected character")),
            None => return Err(self.error("unexpected end of input")),
        };

        self.depth -= 1;
        Ok(value)
    }

    fn array(&mut self) -> Result<Json, JsonError> {
        self.expect(b'[')?;
        let mut items = Vec::new();

        self.skip_whitespace();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Json::Array(items));
        }

        loop {
            items.push(self.value()?);
            self.skip_whitespace();

            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Json::Array(items));
                }
                _ => return Err(self.error("expected `,` or `]`")),
            }
        }
    }

    fn object(&mut self) -> Result<Json, JsonError> {
        self.expect(b'{')?;
        let mut fields = BTreeMap::new();

        self.skip_whitespace();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Json::Object(fields));
        }

        loop {
            self.skip_whitespace();
            let key = self.string()?;

            self.skip_whitespace();
            self.expect(b':')?;

            fields.insert(key, self.value()?);
            self.skip_whitespace();

            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Json::Object(fields));
                }
                _ => return Err(self.error("expected `,` or `}`")),
            }
        }
    }

    fn number(&mut self) -> Result<Json, JsonError> {
        let start = self.pos;

        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }

        let text = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| self.error("invalid number"))?;

        match text.parse::<f64>() {
            Ok(n) if n.is_finite() => Ok(Json::Number(n)),
            _ => Err(self.error("invalid number")),
        }
    }

    fn string(&mut self) -> Result<String, JsonError> {
        self.expect(b'"')?;
        let mut out = String::new();

        loop {
            let Some(byte) = self.peek() else {
                return Err(self.error("unterminated string"));
            };

            match byte {
                b'"' => {
                    self.pos += 1;
                    return Ok(out);
                }

                b'\\' => {
                    self.pos += 1;
                    let Some(escape) = self.peek() else {
                        return Err(self.error("unterminated escape"));
                    };
                    self.pos += 1;

                    match escape {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{08}'),
                        b'f' => out.push('\u{0c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => out.push(self.unicode_escape()?),
                        _ => return Err(self.error("unknown escape")),
                    }
                }

                _ => {
                    // Copy the whole character, however many bytes it is.
                    let rest = std::str::from_utf8(&self.bytes[self.pos..])
                        .map_err(|_| self.error("invalid UTF-8"))?;
                    let c = rest.chars().next().expect("there is at least one byte");

                    out.push(c);
                    self.pos += c.len_utf8();
                }
            }
        }
    }

    /// A `\uXXXX` escape, joining a surrogate pair when one follows.
    fn unicode_escape(&mut self) -> Result<char, JsonError> {
        let high = self.hex4()?;

        if !(0xD800..0xDC00).contains(&high) {
            return char::from_u32(high).ok_or_else(|| self.error("invalid escape"));
        }

        if !self.bytes[self.pos..].starts_with(b"\\u") {
            return Err(self.error("expected the second half of a surrogate pair"));
        }
        self.pos += 2;

        let low = self.hex4()?;
        if !(0xDC00..0xE000).contains(&low) {
            return Err(self.error("invalid surrogate pair"));
        }

        let combined = 0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00);
        char::from_u32(combined).ok_or_else(|| self.error("invalid escape"))
    }

    fn hex4(&mut self) -> Result<u32, JsonError> {
        if self.pos + 4 > self.bytes.len() {
            return Err(self.error("truncated escape"));
        }

        let text = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
            .map_err(|_| self.error("invalid escape"))?;
        let value = u32::from_str_radix(text, 16).map_err(|_| self.error("invalid escape"))?;

        self.pos += 4;
        Ok(value)
    }
}

/// Converts a runtime value into JSON.
impl From<&Value> for Json {
    fn from(value: &Value) -> Json {
        match value {
            Value::Null => Json::Null,
            Value::Bool(b) => Json::Bool(*b),
            Value::Number(n) => Json::Number(*n),
            Value::Str(s) => Json::String(s.to_string()),
            Value::Array(items) => Json::Array(items.iter().map(Json::from).collect()),
            Value::Object(fields) => Json::Object(
                fields
                    .iter()
                    .map(|(k, v)| (k.clone(), Json::from(v)))
                    .collect(),
            ),
        }
    }
}

/// Converts JSON into a runtime value.
impl From<&Json> for Value {
    fn from(json: &Json) -> Value {
        match json {
            Json::Null => Value::Null,
            Json::Bool(b) => Value::Bool(*b),
            Json::Number(n) => Value::Number(*n),
            Json::String(s) => Value::str(s.as_str()),
            Json::Array(items) => Value::Array(items.iter().map(Value::from).collect()),
            Json::Object(fields) => Value::object(
                fields
                    .iter()
                    .map(|(k, v)| (k.clone(), Value::from(v)))
                    .collect(),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_scalar_types() {
        assert_eq!(parse("null").unwrap(), Json::Null);
        assert_eq!(parse("true").unwrap(), Json::Bool(true));
        assert_eq!(parse("false").unwrap(), Json::Bool(false));
        assert_eq!(parse("42").unwrap(), Json::Number(42.0));
        assert_eq!(parse("-3.5e2").unwrap(), Json::Number(-350.0));
        assert_eq!(parse(r#""hi""#).unwrap(), Json::string("hi"));
    }

    #[test]
    fn reads_collections_and_ignores_whitespace() {
        assert_eq!(
            parse("[1, 2 ,\n3]").unwrap(),
            Json::Array(vec![
                Json::Number(1.0),
                Json::Number(2.0),
                Json::Number(3.0)
            ])
        );

        let object = parse(r#" { "a" : 1 , "b" : [true] } "#).unwrap();
        let fields = object.as_object().unwrap();
        assert_eq!(fields["a"], Json::Number(1.0));
        assert_eq!(fields["b"], Json::Array(vec![Json::Bool(true)]));
    }

    #[test]
    fn reads_every_escape() {
        assert_eq!(
            parse(r#""a\"b\\c\/d\ne\tf""#).unwrap(),
            Json::string("a\"b\\c/d\ne\tf")
        );
        assert_eq!(parse(r#""\u0041""#).unwrap(), Json::string("A"));
        assert_eq!(parse(r#""\u015f""#).unwrap(), Json::string("ş"));
    }

    /// Characters outside the basic plane arrive as a surrogate pair.
    #[test]
    fn joins_surrogate_pairs() {
        assert_eq!(parse(r#""\ud83d\ude00""#).unwrap(), Json::string("😀"));
    }

    #[test]
    fn reads_multi_byte_characters_directly() {
        assert_eq!(parse(r#""yaş""#).unwrap(), Json::string("yaş"));
        assert_eq!(parse(r#""日本語""#).unwrap(), Json::string("日本語"));
    }

    #[test]
    fn rejects_malformed_input() {
        for src in [
            "", "{", "[1,", "\"abc", "tru", "{1: 2}", "[1] extra", "{\"a\": }", "\"\\q\"",
        ] {
            assert!(parse(src).is_err(), "`{src}` should not parse");
        }
    }

    #[test]
    fn rejects_deeply_nested_input() {
        let deep = format!("{}1{}", "[".repeat(600), "]".repeat(600));
        assert!(parse(&deep).is_err());
    }

    /// The limit has to leave room for a stored program at the engine's own
    /// maximum depth, which costs about three JSON levels per tree level.
    #[test]
    fn the_limit_leaves_room_for_a_stored_program() {
        let levels = 3 * crate::parser::DEFAULT_MAX_DEPTH;
        let deep = format!("{}1{}", "[".repeat(levels), "]".repeat(levels));

        assert!(parse(&deep).is_ok());
    }

    #[test]
    fn writes_what_it_reads() {
        for src in [
            "null",
            "true",
            "42",
            "-3.5",
            r#""hi""#,
            "[1,2,3]",
            r#"{"a":1,"b":[true,null]}"#,
        ] {
            assert_eq!(parse(src).unwrap().to_json(), src);
        }
    }

    #[test]
    fn escapes_on_the_way_out() {
        assert_eq!(Json::string("a\"b").to_json(), r#""a\"b""#);
        assert_eq!(Json::string("a\nb").to_json(), r#""a\nb""#);
        assert_eq!(Json::string("a\u{1}b").to_json(), r#""a\u0001b""#);
        assert_eq!(Json::string("yaş").to_json(), "\"yaş\"");
    }

    #[test]
    fn object_keys_are_written_in_sorted_order() {
        let json = parse(r#"{"b":1,"a":2}"#).unwrap();
        assert_eq!(json.to_json(), r#"{"a":2,"b":1}"#);
    }

    #[test]
    fn values_round_trip_through_json() {
        let value = Value::array(vec![
            Value::Number(1.0),
            Value::str("two"),
            Value::Bool(true),
            Value::Null,
        ]);

        let json = Json::from(&value);
        assert_eq!(json.to_json(), r#"[1,"two",true,null]"#);
        assert_eq!(Value::from(&json), value);
    }

    /// A value that is not finite has no JSON spelling, so it is written as
    /// null rather than as invalid output.
    #[test]
    fn non_finite_numbers_are_written_as_null() {
        assert_eq!(Json::Number(f64::INFINITY).to_json(), "null");
        assert_eq!(Json::Number(f64::NAN).to_json(), "null");
    }
}
