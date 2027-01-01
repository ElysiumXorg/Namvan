// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Minimal JSON for the local protocol. Integers only; no floats.

use std::fmt::Write as _;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    Null,
    Bool(bool),
    Number(i64),
    String(String),
    Array(Vec<Value>),
    Object(Vec<(String, Value)>),
}

impl Value {
    pub fn obj() -> Self {
        Value::Object(Vec::new())
    }

    pub fn set(&mut self, key: &str, value: Value) {
        if let Value::Object(fields) = self {
            if let Some(slot) = fields.iter_mut().find(|(k, _)| k == key) {
                slot.1 = value;
            } else {
                fields.push((key.to_string(), value));
            }
        }
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Object(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Number(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(a) => Some(a),
            _ => None,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    pub fn stringify(&self) -> String {
        let mut out = String::new();
        write_value(self, &mut out);
        out
    }
}

pub fn parse(input: &str) -> Result<Value, String> {
    let mut p = Parser {
        bytes: input.as_bytes(),
        i: 0,
        depth: 0,
    };
    p.skip_ws();
    let v = p.parse_value()?;
    p.skip_ws();
    if p.i != p.bytes.len() {
        return Err("trailing data after JSON value".into());
    }
    Ok(v)
}

struct Parser<'a> {
    bytes: &'a [u8],
    i: usize,
    depth: usize,
}

impl Parser<'_> {
    fn skip_ws(&mut self) {
        while self.i < self.bytes.len()
            && matches!(self.bytes[self.i], b' ' | b'\n' | b'\r' | b'\t')
        {
            self.i += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.i).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let c = self.peek()?;
        self.i += 1;
        Some(c)
    }

    fn parse_value(&mut self) -> Result<Value, String> {
        self.skip_ws();
        match self.peek() {
            Some(b'n') => self.parse_lit(b"null", Value::Null),
            Some(b't') => self.parse_lit(b"true", Value::Bool(true)),
            Some(b'f') => self.parse_lit(b"false", Value::Bool(false)),
            Some(b'"') => Ok(Value::String(self.parse_string()?)),
            Some(b'{') => self.parse_object(),
            Some(b'[') => self.parse_array(),
            Some(b'-') | Some(b'0'..=b'9') => self.parse_number(),
            Some(c) => Err(format!("unexpected byte {c} in JSON")),
            None => Err("unexpected end of JSON".into()),
        }
    }

    fn parse_lit(&mut self, lit: &[u8], value: Value) -> Result<Value, String> {
        if self.bytes[self.i..].starts_with(lit) {
            self.i += lit.len();
            Ok(value)
        } else {
            Err("invalid JSON literal".into())
        }
    }

    fn parse_number(&mut self) -> Result<Value, String> {
        let start = self.i;
        if self.peek() == Some(b'-') {
            self.i += 1;
        }
        let digits_start = self.i;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.i += 1;
        }
        if self.i == digits_start {
            return Err("invalid JSON number".into());
        }
        if matches!(self.peek(), Some(b'.' | b'e' | b'E')) {
            return Err("JSON floats are not supported".into());
        }
        let s = std::str::from_utf8(&self.bytes[start..self.i]).map_err(|e| e.to_string())?;
        let n: i64 = s
            .parse()
            .map_err(|_| "JSON number out of range".to_string())?;
        Ok(Value::Number(n))
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.bump() != Some(b'"') {
            return Err("expected JSON string".into());
        }
        let mut out = String::new();
        loop {
            match self.bump() {
                Some(b'"') => return Ok(out),
                Some(b'\\') => match self.bump() {
                    Some(b'"') => out.push('"'),
                    Some(b'\\') => out.push('\\'),
                    Some(b'/') => out.push('/'),
                    Some(b'b') => out.push('\u{0008}'),
                    Some(b'f') => out.push('\u{000c}'),
                    Some(b'n') => out.push('\n'),
                    Some(b'r') => out.push('\r'),
                    Some(b't') => out.push('\t'),
                    Some(b'u') => {
                        let cp = self.parse_hex4()?;
                        let ch = char::from_u32(cp as u32)
                            .ok_or_else(|| "invalid JSON unicode escape".to_string())?;
                        out.push(ch);
                    }
                    _ => return Err("invalid JSON escape".into()),
                },
                Some(c) if c < 0x20 => return Err("unescaped control in JSON string".into()),
                Some(c) => {
                    // UTF-8: copy continuation bytes with the lead byte.
                    let start = self.i - 1;
                    let width = utf8_width(c)?;
                    if start + width > self.bytes.len() {
                        return Err("truncated UTF-8 in JSON string".into());
                    }
                    let slice = &self.bytes[start..start + width];
                    let s = std::str::from_utf8(slice).map_err(|_| "invalid UTF-8 in JSON")?;
                    out.push_str(s);
                    self.i = start + width;
                }
                None => return Err("unterminated JSON string".into()),
            }
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        let mut n = 0u16;
        for _ in 0..4 {
            let c = self
                .bump()
                .ok_or_else(|| "truncated unicode escape".to_string())?;
            let d = match c {
                b'0'..=b'9' => c - b'0',
                b'a'..=b'f' => c - b'a' + 10,
                b'A'..=b'F' => c - b'A' + 10,
                _ => return Err("invalid unicode escape".into()),
            };
            n = (n << 4) | d as u16;
        }
        Ok(n)
    }

    fn parse_object(&mut self) -> Result<Value, String> {
        self.enter()?;
        self.bump();
        let mut fields = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.bump();
            self.depth -= 1;
            return Ok(Value::Object(fields));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.bump() != Some(b':') {
                return Err("expected ':' in JSON object".into());
            }
            let value = self.parse_value()?;
            fields.push((key, value));
            self.skip_ws();
            match self.bump() {
                Some(b',') => continue,
                Some(b'}') => {
                    self.depth -= 1;
                    return Ok(Value::Object(fields));
                }
                _ => return Err("expected ',' or '}' in JSON object".into()),
            }
        }
    }

    fn parse_array(&mut self) -> Result<Value, String> {
        self.enter()?;
        self.bump();
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.bump();
            self.depth -= 1;
            return Ok(Value::Array(items));
        }
        loop {
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.bump() {
                Some(b',') => continue,
                Some(b']') => {
                    self.depth -= 1;
                    return Ok(Value::Array(items));
                }
                _ => return Err("expected ',' or ']' in JSON array".into()),
            }
        }
    }

    fn enter(&mut self) -> Result<(), String> {
        self.depth += 1;
        if self.depth > 16 {
            Err("JSON nesting too deep".into())
        } else {
            Ok(())
        }
    }
}

fn utf8_width(lead: u8) -> Result<usize, String> {
    match lead {
        0x00..=0x7f => Ok(1),
        0xc2..=0xdf => Ok(2),
        0xe0..=0xef => Ok(3),
        0xf0..=0xf4 => Ok(4),
        _ => Err("invalid UTF-8 lead byte in JSON string".into()),
    }
}

fn write_value(v: &Value, out: &mut String) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(n) => {
            let _ = write!(out, "{n}");
        }
        Value::String(s) => write_string(s, out),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_value(item, out);
            }
            out.push(']');
        }
        Value::Object(fields) => {
            out.push('{');
            for (i, (k, val)) in fields.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_string(k, out);
                out.push(':');
                write_value(val, out);
            }
            out.push('}');
        }
    }
}

fn write_string(s: &str, out: &mut String) {
    out.push('"');
    // Only ASCII bytes need escaping, so each match is a UTF-8 boundary.
    // Copy runs such as a whole base64 read response in one go.
    let bytes = s.as_bytes();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b >= b' ' && b != b'"' && b != b'\\' {
            i += 1;
            continue;
        }
        out.push_str(&s[start..i]);
        match b {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            b => {
                let _ = write!(out, "\\u{b:04x}");
            }
        }
        i += 1;
        start = i;
    }
    out.push_str(&s[start..]);
    out.push('"');
}

pub fn s(v: &str) -> Value {
    Value::String(v.to_string())
}

pub fn n(v: i64) -> Value {
    Value::Number(v)
}

pub fn b(v: bool) -> Value {
    Value::Bool(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_controls_between_utf8_runs_and_leaves_base64_intact() {
        let text = "é\"🙂\\\n\r\t\0\u{1f}終";
        let encoded = s(text).stringify();
        assert_eq!(encoded, r#""é\"🙂\\\n\r\t\u0000\u001f終""#);
        assert_eq!(parse(&encoded).unwrap(), s(text));
        assert_eq!(s("+/8=").stringify(), r#""+/8=""#);
    }

    #[test]
    fn parse_round_trip() {
        let raw = r#"{"id":1,"ok":true,"msg":"a\nb","xs":[1,null]}"#;
        let v = parse(raw).unwrap();
        assert_eq!(v.get("id").and_then(Value::as_i64), Some(1));
        assert_eq!(v.get("msg").and_then(Value::as_str), Some("a\nb"));
        let again = parse(&v.stringify()).unwrap();
        assert_eq!(again.get("ok").and_then(Value::as_bool), Some(true));
    }
}
