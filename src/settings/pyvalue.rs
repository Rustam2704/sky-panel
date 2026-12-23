//! A JSON value with the semantics of the Python objects `panel_settings.py` handles.
//!
//! The loader being translated is Python: `json.loads` accepts `NaN`, `Infinity`, `-Infinity` and `1e400` (= inf), keeps
//! the first position of a repeated object key with the last value, and the validators lean on Python's `float()`,
//! `int()`, `bool()`, `str()`, `repr()` and `round()` (half to even). `serde_json` rejects or reorders all of that, so
//! the loader gets its own small value type. Every function documents the Python operation it mirrors; the 0.7 fixtures
//! (`panel-settings.json`) are the oracle.

use std::fmt::Write as _;

/// A parsed JSON value (Python `json.loads` result): objects keep insertion order.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    /// An integer literal that does not fit in i64 (Python ints are unbounded): the digits, normalised.
    BigInt(String),
    Float(f64),
    Str(String),
    List(Vec<Value>),
    Object(Vec<(String, Value)>),
}

/// Why a Python operation would have raised (the loader maps every one of these to "defaults" or to an error text).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PyErr {
    /// `TypeError` (`float(None)`, an unhashable dict key).
    Type,
    /// `ValueError` (`float("abc")`, `int("4.5")`, `int(nan)`).
    Value,
    /// `OverflowError` (`int(inf)`): not caught by `load()` in Python, so the original crashes; the port treats it as
    /// "defaults" (recorded in deviations: a crash is not a behaviour to copy).
    Overflow,
}

impl Value {
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Object(o) => o.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn is_object(&self) -> bool {
        matches!(self, Value::Object(_))
    }

    /// Python `bool(value)`.
    pub fn truthy(&self) -> bool {
        match self {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Int(i) => *i != 0,
            Value::BigInt(_) => true,
            Value::Float(f) => *f != 0.0,
            Value::Str(s) => !s.is_empty(),
            Value::List(l) => !l.is_empty(),
            Value::Object(o) => !o.is_empty(),
        }
    }

    /// Python `float(value)`. Accepts int, float, bool, and strings the way `float()` parses them.
    pub fn to_float(&self) -> Result<f64, PyErr> {
        match self {
            Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
            Value::Int(i) => Ok(*i as f64),
            Value::BigInt(s) => s.parse::<f64>().map_err(|_| PyErr::Value).and_then(|f| {
                if f.is_infinite() { Err(PyErr::Overflow) } else { Ok(f) }
            }),
            Value::Float(f) => Ok(*f),
            Value::Str(s) => parse_py_float(s).ok_or(PyErr::Value),
            _ => Err(PyErr::Type),
        }
    }

    /// Python `int(value)`: int, bool, float (truncates), str (`int("43")`, not `"4.5"`).
    pub fn to_int(&self) -> Result<i64, PyErr> {
        match self {
            Value::Bool(b) => Ok(i64::from(*b)),
            Value::Int(i) => Ok(*i),
            Value::BigInt(_) => Err(PyErr::Overflow),
            Value::Float(f) => {
                if f.is_nan() {
                    Err(PyErr::Value)
                } else if f.is_infinite() {
                    Err(PyErr::Overflow)
                } else {
                    let t = f.trunc();
                    if t.abs() < 9.0e18 { Ok(t as i64) } else { Err(PyErr::Overflow) }
                }
            }
            Value::Str(s) => parse_py_int(s).ok_or(PyErr::Value),
            _ => Err(PyErr::Type),
        }
    }

    /// Python `str(value)` (used for `str(item.get("id", ""))` and `str(click)`).
    pub fn py_str(&self) -> String {
        match self {
            Value::Str(s) => s.clone(),
            other => other.py_repr(),
        }
    }

    /// Python `repr(value)`.
    pub fn py_repr(&self) -> String {
        match self {
            Value::Null => "None".into(),
            Value::Bool(true) => "True".into(),
            Value::Bool(false) => "False".into(),
            Value::Int(i) => i.to_string(),
            Value::BigInt(s) => s.clone(),
            Value::Float(f) => py_float_repr(*f),
            Value::Str(s) => py_str_repr(s),
            Value::List(l) => {
                let parts: Vec<String> = l.iter().map(Value::py_repr).collect();
                format!("[{}]", parts.join(", "))
            }
            Value::Object(o) => {
                let parts: Vec<String> = o.iter().map(|(k, v)| format!("{}: {}", py_str_repr(k), v.py_repr())).collect();
                format!("{{{}}}", parts.join(", "))
            }
        }
    }

    /// The hash identity of a value used as a set member: `None` for unhashable (list, dict).
    /// Python: `1 == 1.0 == True` collide; strings never equal numbers.
    pub fn hash_key(&self) -> Result<HashKey, PyErr> {
        match self {
            Value::Null => Ok(HashKey::Null),
            Value::Bool(b) => Ok(HashKey::Num(f64::from(u8::from(*b)).to_bits())),
            Value::Int(i) => Ok(HashKey::Num((*i as f64).to_bits())),
            Value::BigInt(s) => Ok(HashKey::Big(s.clone())),
            Value::Float(f) => Ok(HashKey::Num(if *f == 0.0 { 0.0f64.to_bits() } else { f.to_bits() })),
            Value::Str(s) => Ok(HashKey::Str(s.clone())),
            Value::List(_) | Value::Object(_) => Err(PyErr::Type),
        }
    }

    /// Python's `json.dumps(value, separators=(",", ":"))` with `ensure_ascii=True` (the default).
    pub fn dumps_compact(&self) -> String {
        let mut out = String::new();
        self.dump_into(&mut out);
        out
    }

    /// Python's `json.dumps(value)` (default separators `", "` / `": "`, `ensure_ascii=True`): what `sky-panel-set apps` prints.
    pub fn dumps(&self) -> String {
        let mut out = String::new();
        self.dump_with(&mut out, &Layout { item: ", ", key: ": ", indent: None }, 0);
        out
    }

    /// Python's `json.dumps(value, indent=n)` (separators `","` + newline and `": "`; empty containers stay `[]` / `{}`).
    pub fn dumps_indent(&self, indent: usize) -> String {
        let mut out = String::new();
        self.dump_with(&mut out, &Layout { item: ",", key: ": ", indent: Some(indent) }, 0);
        out
    }

    fn dump_with(&self, out: &mut String, lay: &Layout, depth: usize) {
        let newline = |out: &mut String, depth: usize| {
            if let Some(n) = lay.indent {
                out.push('\n');
                out.push_str(&" ".repeat(n * depth));
            }
        };
        match self {
            Value::List(l) if !l.is_empty() => {
                out.push('[');
                for (i, v) in l.iter().enumerate() {
                    if i > 0 {
                        out.push_str(lay.item);
                    }
                    newline(out, depth + 1);
                    v.dump_with(out, lay, depth + 1);
                }
                newline(out, depth);
                out.push(']');
            }
            Value::Object(o) if !o.is_empty() => {
                out.push('{');
                for (i, (k, v)) in o.iter().enumerate() {
                    if i > 0 {
                        out.push_str(lay.item);
                    }
                    newline(out, depth + 1);
                    dump_str(k, out);
                    out.push_str(lay.key);
                    v.dump_with(out, lay, depth + 1);
                }
                newline(out, depth);
                out.push('}');
            }
            other => other.dump_into(out),
        }
    }

    fn dump_into(&self, out: &mut String) {
        match self {
            Value::Null => out.push_str("null"),
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Value::Int(i) => out.push_str(&i.to_string()),
            Value::BigInt(s) => out.push_str(s),
            Value::Float(f) => {
                if f.is_nan() {
                    out.push_str("NaN");
                } else if f.is_infinite() {
                    out.push_str(if *f > 0.0 { "Infinity" } else { "-Infinity" });
                } else {
                    out.push_str(&py_float_repr(*f));
                }
            }
            Value::Str(s) => dump_str(s, out),
            Value::List(l) => {
                out.push('[');
                for (i, v) in l.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    v.dump_into(out);
                }
                out.push(']');
            }
            Value::Object(o) => {
                out.push('{');
                for (i, (k, v)) in o.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    dump_str(k, out);
                    out.push(':');
                    v.dump_into(out);
                }
                out.push('}');
            }
        }
    }

    /// Convert to a `serde_json::Value` for comparison with the fixtures (ints stay ints, floats stay floats).
    pub fn to_serde(&self) -> serde_json::Value {
        match self {
            Value::Null => serde_json::Value::Null,
            Value::Bool(b) => serde_json::Value::Bool(*b),
            Value::Int(i) => serde_json::Value::from(*i),
            Value::BigInt(s) => s.parse::<f64>().ok().and_then(serde_json::Number::from_f64).map_or(serde_json::Value::Null, serde_json::Value::Number),
            Value::Float(f) => serde_json::Number::from_f64(*f).map_or(serde_json::Value::Null, serde_json::Value::Number),
            Value::Str(s) => serde_json::Value::String(s.clone()),
            Value::List(l) => serde_json::Value::Array(l.iter().map(Value::to_serde).collect()),
            Value::Object(o) => serde_json::Value::Object(o.iter().map(|(k, v)| (k.clone(), v.to_serde())).collect()),
        }
    }

    /// Build from a `serde_json::Value` (test inputs).
    pub fn from_serde(v: &serde_json::Value) -> Value {
        match v {
            serde_json::Value::Null => Value::Null,
            serde_json::Value::Bool(b) => Value::Bool(*b),
            serde_json::Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    Value::Int(i)
                } else {
                    Value::Float(n.as_f64().unwrap_or(f64::NAN))
                }
            }
            serde_json::Value::String(s) => Value::Str(s.clone()),
            serde_json::Value::Array(a) => Value::List(a.iter().map(Value::from_serde).collect()),
            serde_json::Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), Value::from_serde(v))).collect()),
        }
    }
}

struct Layout {
    item: &'static str,
    key: &'static str,
    indent: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum HashKey {
    Null,
    Num(u64),
    Big(String),
    Str(String),
}

fn dump_str(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (' '..='~').contains(&c) => out.push(c),
            c => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
        }
    }
    out.push('"');
}

/// Python `float(str)`: surrounding whitespace, optional sign, digits with single underscores between digits,
/// `inf`/`infinity`/`nan` in any case.
fn parse_py_float(s: &str) -> Option<f64> {
    let t = s.trim_matches(|c: char| c.is_whitespace());
    if t.is_empty() {
        return None;
    }
    let lower = t.to_ascii_lowercase();
    let body = lower.trim_start_matches(['+', '-']);
    if lower.len() - body.len() > 1 {
        return None;
    }
    if matches!(body, "inf" | "infinity" | "nan") {
        return t.parse::<f64>().ok();
    }
    let cleaned = strip_underscores(&lower)?;
    // Rust accepts "1e5", ".5", "5.", "+1"; it also accepts "inf"/"nan" (handled above) and nothing else odd.
    if !cleaned.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.' | b'e')) {
        return None;
    }
    cleaned.parse::<f64>().ok()
}

/// Python `int(str)` for a decimal literal of any size that fits 128 bits (`sky-panel-set` seq, move indices): the same
/// grammar as `parse_py_int` (whitespace around, sign, single underscores between digits).
pub fn parse_py_int_wide(s: &str) -> Option<i128> {
    let t = s.trim_matches(|c: char| c.is_whitespace());
    let cleaned = strip_underscores(t)?;
    let digits = cleaned.strip_prefix(['+', '-']).unwrap_or(&cleaned);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    cleaned.parse::<i128>().ok()
}

fn parse_py_int(s: &str) -> Option<i64> {
    let t = s.trim_matches(|c: char| c.is_whitespace());
    let cleaned = strip_underscores(t)?;
    let digits = cleaned.strip_prefix(['+', '-']).unwrap_or(&cleaned);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    cleaned.parse::<i64>().ok()
}

/// Remove underscores that sit between two digits (PEP 515); any other underscore is invalid.
fn strip_underscores(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    for (i, &c) in b.iter().enumerate() {
        if c == b'_' {
            let prev_digit = i > 0 && b[i - 1].is_ascii_digit();
            let next_digit = b.get(i + 1).is_some_and(u8::is_ascii_digit);
            if !(prev_digit && next_digit) {
                return None;
            }
        } else {
            out.push(c as char);
        }
    }
    Some(out)
}

/// Python `repr(float)`: shortest round-trip digits; exponent form when the decimal exponent is < -4 or >= 16.
pub fn py_float_repr(f: f64) -> String {
    if f.is_nan() {
        return "nan".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if f == 0.0 {
        return if f.is_sign_negative() { "-0.0".into() } else { "0.0".into() };
    }
    let sci = format!("{f:e}"); // shortest round-trip digits, like "1.2345e2"
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let neg = mantissa.starts_with('-');
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let sign = if neg { "-" } else { "" };
    if (-4..16).contains(&exp) {
        if exp >= 0 {
            let e = exp as usize;
            if digits.len() <= e + 1 {
                format!("{sign}{}{}.0", digits, "0".repeat(e + 1 - digits.len()))
            } else {
                format!("{sign}{}.{}", &digits[..=e], &digits[e + 1..])
            }
        } else {
            format!("{sign}0.{}{}", "0".repeat((-exp - 1) as usize), digits)
        }
    } else {
        let head = &digits[..1];
        let tail = &digits[1..];
        let mant = if tail.is_empty() { head.to_string() } else { format!("{head}.{tail}") };
        format!("{sign}{mant}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs())
    }
}

/// Python `repr(str)`.
pub fn py_str_repr(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut out = String::new();
    out.push(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if c == ' ' || (!c.is_control() && !c.is_whitespace()) => out.push(c),
            c => {
                let n = c as u32;
                if n <= 0xff {
                    let _ = write!(out, "\\x{n:02x}");
                } else if n <= 0xffff {
                    let _ = write!(out, "\\u{n:04x}");
                } else {
                    let _ = write!(out, "\\U{n:08x}");
                }
            }
        }
    }
    out.push(quote);
    out
}

/// Python `round(x)` (half to even) as an integer, for finite `x`.
pub fn round_half_even(x: f64) -> f64 {
    let r = x.round();
    if (x - x.trunc()).abs() == 0.5 {
        // tie: choose the even neighbour
        let t = x.trunc();
        if t % 2.0 == 0.0 { t } else { r }
    } else {
        r
    }
}

/// Python `round(x, 4)`: correctly rounded decimal of the exact binary value (ties to even on the exact value).
pub fn round4(x: f64) -> f64 {
    if !x.is_finite() {
        return x;
    }
    format!("{x:.4}").parse::<f64>().unwrap_or(x)
}

// ----------------------------------------------------------------------------------------------------------------
// json.loads
// ----------------------------------------------------------------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
pub struct ParseError(pub String);

const MAX_DEPTH: usize = 200;
/// A settings document is a few KB; a larger text than this is not one.
const MAX_TEXT: usize = 8 * 1024 * 1024;

/// Parse like Python's `json.loads(text)` (strict mode): `NaN`/`Infinity`/`-Infinity` literals, big exponents to inf,
/// repeated keys keep the first position and the last value, a lone surrogate escape becomes U+FFFD.
pub fn parse(text: &str) -> Result<Value, ParseError> {
    if text.len() > MAX_TEXT {
        return Err(ParseError(format!("too large: {} bytes", text.len())));
    }
    let mut p = Parser { b: text.as_bytes(), i: 0, text };
    p.ws();
    let v = p.value(0)?;
    p.ws();
    if p.i != p.b.len() {
        return Err(ParseError("Extra data".into()));
    }
    Ok(v)
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
    text: &'a str,
}

impl Parser<'_> {
    fn err<T>(&self, msg: &str) -> Result<T, ParseError> {
        Err(ParseError(format!("{msg} at {}", self.i)))
    }

    fn ws(&mut self) {
        while matches!(self.b.get(self.i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }

    fn lit(&mut self, word: &str) -> bool {
        if self.b[self.i..].starts_with(word.as_bytes()) {
            self.i += word.len();
            true
        } else {
            false
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value, ParseError> {
        if depth > MAX_DEPTH {
            return self.err("too deep");
        }
        match self.b.get(self.i) {
            None => self.err("Expecting value"),
            Some(b'{') => self.object(depth),
            Some(b'[') => self.array(depth),
            Some(b'"') => Ok(Value::Str(self.string()?)),
            Some(b'n') if self.lit("null") => Ok(Value::Null),
            Some(b't') if self.lit("true") => Ok(Value::Bool(true)),
            Some(b'f') if self.lit("false") => Ok(Value::Bool(false)),
            Some(b'N') if self.lit("NaN") => Ok(Value::Float(f64::NAN)),
            Some(b'I') if self.lit("Infinity") => Ok(Value::Float(f64::INFINITY)),
            Some(b'-') if self.b[self.i..].starts_with(b"-Infinity") => {
                self.i += 9;
                Ok(Value::Float(f64::NEG_INFINITY))
            }
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => self.err("Expecting value"),
        }
    }

    fn number(&mut self) -> Result<Value, ParseError> {
        let start = self.i;
        if self.b.get(self.i) == Some(&b'-') {
            self.i += 1;
        }
        match self.b.get(self.i) {
            Some(b'0') => self.i += 1,
            Some(b'1'..=b'9') => {
                while self.b.get(self.i).is_some_and(u8::is_ascii_digit) {
                    self.i += 1;
                }
            }
            _ => return self.err("Expecting value"),
        }
        let int_end = self.i;
        let mut is_float = false;
        if self.b.get(self.i) == Some(&b'.') && self.b.get(self.i + 1).is_some_and(u8::is_ascii_digit) {
            is_float = true;
            self.i += 1;
            while self.b.get(self.i).is_some_and(u8::is_ascii_digit) {
                self.i += 1;
            }
        }
        if matches!(self.b.get(self.i), Some(b'e' | b'E')) {
            let mut j = self.i + 1;
            if matches!(self.b.get(j), Some(b'+' | b'-')) {
                j += 1;
            }
            if self.b.get(j).is_some_and(u8::is_ascii_digit) {
                while self.b.get(j).is_some_and(u8::is_ascii_digit) {
                    j += 1;
                }
                is_float = true;
                self.i = j;
            }
        }
        let lexeme = &self.text[start..self.i];
        if is_float {
            Ok(Value::Float(lexeme.parse::<f64>().unwrap_or(f64::NAN)))
        } else if let Ok(i) = lexeme.parse::<i64>() {
            Ok(Value::Int(i))
        } else {
            let _ = int_end;
            let digits = lexeme.trim_start_matches('-');
            let normalised = if lexeme.starts_with('-') { format!("-{digits}") } else { digits.to_string() };
            Ok(Value::BigInt(normalised))
        }
    }

    fn string(&mut self) -> Result<String, ParseError> {
        // self.b[self.i] == '"'
        self.i += 1;
        let mut out = String::new();
        loop {
            let Some(&c) = self.b.get(self.i) else { return self.err("Unterminated string") };
            match c {
                b'"' => {
                    self.i += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.i += 1;
                    let Some(&e) = self.b.get(self.i) else { return self.err("Unterminated string") };
                    self.i += 1;
                    match e {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hi = self.hex4()?;
                            if (0xD800..0xDC00).contains(&hi) && self.b[self.i..].starts_with(b"\\u") {
                                let save = self.i;
                                self.i += 2;
                                let lo = self.hex4()?;
                                if (0xDC00..0xE000).contains(&lo) {
                                    let cp = 0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00);
                                    out.push(char::from_u32(cp).unwrap_or('\u{fffd}'));
                                } else {
                                    self.i = save;
                                    out.push('\u{fffd}');
                                }
                            } else {
                                out.push(char::from_u32(hi).unwrap_or('\u{fffd}'));
                            }
                        }
                        _ => return self.err("Invalid \\escape"),
                    }
                }
                c if c < 0x20 => return self.err("Invalid control character"),
                _ => {
                    // copy one UTF-8 scalar (the input is a &str, so it is well formed)
                    let rest = &self.text[self.i..];
                    let ch = rest.chars().next().unwrap_or('\u{fffd}');
                    out.push(ch);
                    self.i += ch.len_utf8();
                }
            }
        }
    }

    fn hex4(&mut self) -> Result<u32, ParseError> {
        let Some(chunk) = self.b.get(self.i..self.i + 4) else { return self.err("Invalid \\uXXXX escape") };
        let s = std::str::from_utf8(chunk).map_err(|_| ParseError("Invalid \\uXXXX escape".into()))?;
        if !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return self.err("Invalid \\uXXXX escape");
        }
        self.i += 4;
        u32::from_str_radix(s, 16).map_err(|_| ParseError("Invalid \\uXXXX escape".into()))
    }

    fn array(&mut self, depth: usize) -> Result<Value, ParseError> {
        self.i += 1;
        let mut out = Vec::new();
        self.ws();
        if self.b.get(self.i) == Some(&b']') {
            self.i += 1;
            return Ok(Value::List(out));
        }
        loop {
            self.ws();
            out.push(self.value(depth + 1)?);
            self.ws();
            match self.b.get(self.i) {
                Some(b',') => self.i += 1,
                Some(b']') => {
                    self.i += 1;
                    return Ok(Value::List(out));
                }
                _ => return self.err("Expecting ',' delimiter"),
            }
        }
    }

    fn object(&mut self, depth: usize) -> Result<Value, ParseError> {
        self.i += 1;
        let mut out: Vec<(String, Value)> = Vec::new();
        self.ws();
        if self.b.get(self.i) == Some(&b'}') {
            self.i += 1;
            return Ok(Value::Object(out));
        }
        loop {
            self.ws();
            if self.b.get(self.i) != Some(&b'"') {
                return self.err("Expecting property name enclosed in double quotes");
            }
            let key = self.string()?;
            self.ws();
            if self.b.get(self.i) != Some(&b':') {
                return self.err("Expecting ':' delimiter");
            }
            self.i += 1;
            self.ws();
            let v = self.value(depth + 1)?;
            if let Some(slot) = out.iter_mut().find(|(k, _)| *k == key) {
                slot.1 = v; // Python dict: first position, last value
            } else {
                out.push((key, v));
            }
            self.ws();
            match self.b.get(self.i) {
                Some(b',') => self.i += 1,
                Some(b'}') => {
                    self.i += 1;
                    return Ok(Value::Object(out));
                }
                _ => return self.err("Expecting ',' delimiter"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_far_larger_than_any_settings_file_is_refused() {
        let text = format!("\"{}\"", "a".repeat(MAX_TEXT));
        assert!(parse(&text).is_err_and(|e| e.0.starts_with("too large")));
    }

    #[test]
    fn python_literals() {
        let v = parse(r#"{"a":NaN,"b":Infinity,"c":-Infinity,"d":1e400,"e":10,"a":2}"#).unwrap();
        assert_eq!(v.get("a"), Some(&Value::Int(2)));
        assert_eq!(v.get("b"), Some(&Value::Float(f64::INFINITY)));
        assert_eq!(v.get("c"), Some(&Value::Float(f64::NEG_INFINITY)));
        assert_eq!(v.get("d"), Some(&Value::Float(f64::INFINITY)));
        // first position kept
        if let Value::Object(o) = &v {
            assert_eq!(o[0].0, "a");
        }
        assert!(parse("{not json").is_err());
        assert!(parse("[1,2] x").is_err());
        assert!(parse("\u{feff}{}").is_err());
    }

    #[test]
    fn float_repr_matches_python() {
        assert_eq!(py_float_repr(1.0), "1.0");
        assert_eq!(py_float_repr(0.5), "0.5");
        assert_eq!(py_float_repr(1e16), "1e+16");
        assert_eq!(py_float_repr(1e15), "1000000000000000.0");
        assert_eq!(py_float_repr(0.0001), "0.0001");
        assert_eq!(py_float_repr(0.00001), "1e-05");
        assert_eq!(py_float_repr(1.5e-7), "1.5e-07");
        assert_eq!(py_float_repr(-2.25), "-2.25");
        assert_eq!(py_float_repr(120.24), "120.24");
    }

    #[test]
    fn str_repr_matches_python() {
        assert_eq!(py_str_repr("kickoff"), "'kickoff'");
        assert_eq!(py_str_repr("it's"), "\"it's\"");
        assert_eq!(py_str_repr("a\"b'c"), "'a\"b\\'c'");
        assert_eq!(py_str_repr("#abcdef\n"), "'#abcdef\\n'");
        assert_eq!(py_str_repr("\u{a0}"), "'\\xa0'");
    }

    #[test]
    fn conversions() {
        assert_eq!(Value::Str(" 7 ".into()).to_float(), Ok(7.0));
        assert_eq!(Value::Str("1_0".into()).to_float(), Ok(10.0));
        assert_eq!(Value::Str("1__0".into()).to_float(), Err(PyErr::Value));
        assert_eq!(Value::Str("abc".into()).to_float(), Err(PyErr::Value));
        assert_eq!(Value::Null.to_float(), Err(PyErr::Type));
        assert_eq!(Value::Bool(true).to_float(), Ok(1.0));
        assert_eq!(Value::Str("43".into()).to_int(), Ok(43));
        assert_eq!(Value::Str("4.5".into()).to_int(), Err(PyErr::Value));
        assert_eq!(Value::Float(5.9).to_int(), Ok(5));
        assert_eq!(round_half_even(0.5), 0.0);
        assert_eq!(round_half_even(1.5), 2.0);
        assert_eq!(round_half_even(2.5), 2.0);
        assert_eq!(round_half_even(-0.5), 0.0);
        assert_eq!(round_half_even(-1.5), -2.0);
        assert_eq!(round4(1.23456), 1.2346);
    }
}
