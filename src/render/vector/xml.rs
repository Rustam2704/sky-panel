//! A small XML reader for the SVG texts the panel's generators and icon themes produce (elements, attributes, character data,
//! comments, CDATA, processing instructions, DOCTYPE, the five predefined entities and numeric character references). It plays
//! the role of QXmlStreamReader in QSvgHandler; it does not validate.

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Element(Element),
    Text(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Element {
    /// Qualified name as written (`svg`, `xlink:href` style prefixes are kept).
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
}

impl Element {
    #[must_use]
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
}

#[derive(Debug)]
pub struct XmlError(pub String);

/// `&` + the longest entity name + `;`, in bytes.
const ENTITY_MAX: usize = 12;

fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        // an entity is short (`&#x10FFFF;` is the longest): its `;` is looked for in the next bytes only, so a text of bare `&`
        // costs its length, not its length squared (P10-6)
        if let Some(end) = rest.as_bytes().iter().take(ENTITY_MAX).position(|b| *b == b';') {
            let ent = &rest[1..end];
            let rep = match ent {
                "lt" => Some('<'),
                "gt" => Some('>'),
                "amp" => Some('&'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => {
                    if let Some(hex) = ent.strip_prefix("#x").or_else(|| ent.strip_prefix("#X")) {
                        u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                    } else if let Some(dec) = ent.strip_prefix('#') {
                        dec.parse::<u32>().ok().and_then(char::from_u32)
                    } else {
                        None
                    }
                }
            };
            if let Some(c) = rep {
                out.push(c);
                rest = &rest[end + 1..];
                continue;
            }
        }
        out.push('&');
        rest = &rest[1..];
    }
    out.push_str(rest);
    out
}

struct Reader<'a> {
    s: &'a [u8],
    text: &'a str,
    pos: usize,
}

impl<'a> Reader<'a> {
    fn starts_with(&self, p: &str) -> bool {
        self.s[self.pos..].starts_with(p.as_bytes())
    }

    fn skip_until(&mut self, end: &str) -> Result<(), XmlError> {
        match self.text[self.pos..].find(end) {
            Some(i) => {
                self.pos += i + end.len();
                Ok(())
            }
            None => Err(XmlError(format!("unterminated construct, expected {end}"))),
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.s.len() && self.s[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn name(&mut self) -> String {
        let start = self.pos;
        while self.pos < self.s.len() {
            let c = self.s[self.pos];
            if c.is_ascii_whitespace() || c == b'=' || c == b'>' || c == b'/' {
                break;
            }
            self.pos += 1;
        }
        self.text[start..self.pos].to_string()
    }
}

/// Deepest element nesting the parser builds (the depth `svg::build_node` keeps); a deeper file is an error, so the tree it builds
/// is never deep enough for the recursive `Drop` of `Element -> Vec<Node> -> Element` to run out of stack.
pub const MAX_DEPTH: usize = 256;

/// Parse a document and return its root element.
///
/// # Errors
/// Returns an error for malformed markup (unterminated tags, mismatched end tags, no root element).
pub fn parse(text: &str) -> Result<Element, XmlError> {
    let mut r = Reader { s: text.as_bytes(), text, pos: 0 };
    // BOM
    if r.starts_with("\u{feff}") {
        r.pos += 3;
    }
    let mut stack: Vec<Element> = Vec::new();
    let mut root: Option<Element> = None;
    while r.pos < r.s.len() {
        if r.starts_with("<!--") {
            r.skip_until("-->")?;
        } else if r.starts_with("<![CDATA[") {
            let start = r.pos + 9;
            r.skip_until("]]>")?;
            let t = &text[start..r.pos - 3];
            if let Some(top) = stack.last_mut() {
                top.children.push(Node::Text(t.to_string()));
            }
        } else if r.starts_with("<?") {
            r.skip_until("?>")?;
        } else if r.starts_with("<!") {
            // DOCTYPE, possibly with an internal subset in [...]
            let mut depth = 0i32;
            while r.pos < r.s.len() {
                let c = r.s[r.pos];
                r.pos += 1;
                match c {
                    b'[' => depth += 1,
                    b']' => depth -= 1,
                    b'>' if depth <= 0 => break,
                    _ => {}
                }
            }
        } else if r.starts_with("</") {
            r.pos += 2;
            let name = r.name();
            r.skip_until(">")?;
            let Some(done) = stack.pop() else { return Err(XmlError(format!("unexpected end tag {name}"))) };
            if done.name != name {
                return Err(XmlError(format!("mismatched end tag {name}, open {}", done.name)));
            }
            match stack.last_mut() {
                Some(parent) => parent.children.push(Node::Element(done)),
                None => root = Some(done),
            }
        } else if r.s[r.pos] == b'<' {
            r.pos += 1;
            let name = r.name();
            let mut attrs = Vec::new();
            let mut self_closing = false;
            loop {
                r.skip_ws();
                if r.pos >= r.s.len() {
                    return Err(XmlError("unterminated start tag".into()));
                }
                if r.starts_with("/>") {
                    r.pos += 2;
                    self_closing = true;
                    break;
                }
                if r.s[r.pos] == b'>' {
                    r.pos += 1;
                    break;
                }
                let an = r.name();
                if an.is_empty() {
                    return Err(XmlError("bad attribute".into()));
                }
                r.skip_ws();
                if r.pos < r.s.len() && r.s[r.pos] == b'=' {
                    r.pos += 1;
                    r.skip_ws();
                    let q = r.s.get(r.pos).copied().unwrap_or(0);
                    if q != b'"' && q != b'\'' {
                        return Err(XmlError("unquoted attribute".into()));
                    }
                    r.pos += 1;
                    let start = r.pos;
                    while r.pos < r.s.len() && r.s[r.pos] != q {
                        r.pos += 1;
                    }
                    if r.pos >= r.s.len() {
                        return Err(XmlError("unterminated attribute".into()));
                    }
                    let raw = &text[start..r.pos];
                    r.pos += 1;
                    // attribute value normalisation: whitespace characters become spaces (XML 3.3.3)
                    let norm: String = raw.chars().map(|c| if matches!(c, '\t' | '\n' | '\r') { ' ' } else { c }).collect();
                    attrs.push((an, decode_entities(&norm)));
                } else {
                    attrs.push((an, String::new()));
                }
            }
            if stack.len() > MAX_DEPTH {
                return Err(XmlError(format!("elements nested deeper than {MAX_DEPTH}")));
            }
            let el = Element { name, attrs, children: Vec::new() };
            if self_closing {
                match stack.last_mut() {
                    Some(parent) => parent.children.push(Node::Element(el)),
                    None => root = Some(el),
                }
            } else {
                stack.push(el);
            }
        } else {
            let start = r.pos;
            while r.pos < r.s.len() && r.s[r.pos] != b'<' {
                r.pos += 1;
            }
            if let Some(top) = stack.last_mut() {
                top.children.push(Node::Text(decode_entities(&text[start..r.pos])));
            }
        }
    }
    if !stack.is_empty() {
        return Err(XmlError("unclosed elements".into()));
    }
    root.ok_or_else(|| XmlError("no root element".into()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn p10_3_a_hundred_thousand_nested_groups_are_a_parse_error() {
        let n = 100_000;
        let text = format!("<svg>{}{}</svg>", "<g>".repeat(n), "</g>".repeat(n));
        assert!(super::parse(&text).is_err());
        let ok = format!("<svg>{}{}</svg>", "<g>".repeat(200), "</g>".repeat(200));
        assert!(super::parse(&ok).is_ok());
    }

    use super::*;

    // P10-6: a bare `&` is text, and a long run of them costs its length
    #[test]
    fn bare_ampersands_are_text_and_cost_their_length() {
        assert_eq!(decode_entities("a &amp; b &#x41;&#66; &lt;&gt;&quot;&apos;"), "a & b AB <>\"'");
        assert_eq!(decode_entities("&&amp;& ; &toolongtobeanentity;"), "&&& ; &toolongtobeanentity;");
        let run = "&".repeat(300_000) + ";";
        assert_eq!(decode_entities(&run), run);
    }

    #[test]
    fn parses_nested_elements_and_entities() {
        let e = parse("<?xml version=\"1.0\"?><!-- c --><svg a=\"1&amp;2\" b='x'><g/><t>a &lt; b</t></svg>").expect("parse");
        assert_eq!(e.name, "svg");
        assert_eq!(e.attr("a"), Some("1&2"));
        assert_eq!(e.attr("b"), Some("x"));
        assert_eq!(e.children.len(), 2);
    }

    #[test]
    fn rejects_mismatched_tags() {
        assert!(parse("<a><b></a></b>").is_err());
    }
}
