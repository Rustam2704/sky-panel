//! Markup written by another program (a command item's output, a tray item's title and tooltip) made into our text. Tags are dropped
//! and the common entities decoded, each once; a `<` that opens no tag and a tag without its closing `>` are text. A tag is a name
//! that is known (Qt's rich text and the command output format), so that `<user@host>`, `<defunct>` or `vector<int>` keep their
//! words; comments, `<!doctype` and `<?xml` are markup too.

/// What the text is made for.
#[derive(Clone, Copy)]
enum Shape {
    /// a tooltip: `<br>` breaks the line, `&nbsp;` is a space
    Lines,
    /// the text on the bar: `<br>` is dropped like any tag, `&nbsp;` stays U+00A0 (it is not collapsed)
    OneLine,
}

/// The text of a tooltip: the lines stay as `<br>` and the line ends of the text make them; white space at both ends is dropped.
pub fn lines(rich: &str) -> String {
    scan(rich, Shape::Lines).trim().to_string()
}

/// The text on the bar, as `Text.RichText` shows it in one paragraph: white space collapsed to one space and dropped at both ends,
/// U+00A0 kept.
pub fn one_line(rich: &str) -> String {
    let text = scan(rich, Shape::OneLine);
    let mut collapsed = String::with_capacity(text.len());
    let mut space = false;
    for c in text.chars() {
        if matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}') {
            space = true;
            continue;
        }
        if space && !collapsed.is_empty() {
            collapsed.push(' ');
        }
        space = false;
        collapsed.push(c);
    }
    collapsed
}

/// The one pass over the markup. The text is not ours, so it must cost its length: `rest` only shrinks, so once no `>` is left
/// ahead none is looked for again.
fn scan(rich: &str, shape: Shape) -> String {
    let mut out = String::with_capacity(rich.len());
    let mut rest = rich;
    let mut tag_end_ahead = true;
    while let Some(c) = rest.chars().next() {
        let after = &rest[c.len_utf8()..];
        match c {
            '<' => {
                // a tag runs to the next '>'; a lone '<' is text
                match (is_tag_start(after) && tag_end_ahead).then(|| after.find('>')).flatten() {
                    Some(end) => {
                        if matches!(shape, Shape::Lines) && is_line_break(&after[..end]) {
                            out.push('\n');
                        }
                        rest = &after[end + 1..];
                    }
                    None => {
                        if is_tag_start(after) {
                            tag_end_ahead = false;
                        }
                        out.push('<');
                        rest = after;
                    }
                }
            }
            '&' => {
                // an entity name is short: its `;` is looked for in the next ten characters only
                let name_end = after.char_indices().take(10).find(|(_, c)| *c == ';').map(|(i, _)| i);
                match name_end.and_then(|end| decode_entity(&after[..end], shape).map(|d| (end, d))) {
                    Some((end, decoded)) => {
                        out.push(decoded);
                        rest = &after[end + 1..];
                    }
                    None => {
                        out.push('&');
                        rest = after;
                    }
                }
            }
            c => {
                out.push(c);
                rest = after;
            }
        }
    }
    out
}

/// `QTextHTMLElements` of Qt's `qtexthtmlparser_p.h`, then the tags of the command output format.
const TAGS: &[&str] = &[
    "qt", "body", "a", "em", "i", "big", "small", "strong", "b", "cite", "address", "var", "dfn", "h1", "h2", "h3", "h4", "h5", "h6", "p",
    "center", "font", "ul", "ol", "li", "code", "tt", "kbd", "samp", "img", "br", "hr", "sub", "sup", "pre", "blockquote", "head", "div",
    "span", "dl", "dt", "dd", "u", "s", "del", "nobr", "table", "tr", "td", "th", "thead", "tbody", "tfoot", "caption", "html", "style",
    "title", "meta", "link", "script",
    "txt", "tool", "click", "css", "frames", "size",
];

/// The length of the longest name of [`TAGS`]: no more of a name is read.
const LONGEST: usize = {
    let (mut longest, mut i) = (0, 0);
    while i < TAGS.len() {
        if TAGS[i].len() > longest {
            longest = TAGS[i].len();
        }
        i += 1;
    }
    longest
};

/// `after`: what follows a `<`. A known name, closing or not, ended by `>`, `/` or white space; or a comment or a declaration.
fn is_tag_start(after: &str) -> bool {
    let starts = |prefix: &str| after.as_bytes().get(..prefix.len()).is_some_and(|s| s.eq_ignore_ascii_case(prefix.as_bytes()));
    if starts("!--") || starts("!doctype") || starts("?xml") {
        return true;
    }
    let name = after.strip_prefix('/').unwrap_or(after);
    let len = name.bytes().take(LONGEST + 1).take_while(u8::is_ascii_alphanumeric).count();
    let (name, rest) = name.split_at(len);
    rest.bytes().next().is_some_and(|c| matches!(c, b'>' | b'/') || c.is_ascii_whitespace()) && TAGS.iter().any(|tag| tag.eq_ignore_ascii_case(name))
}

/// `tag`: what stands between `<` and `>`. `br` in any letter case, alone, self-closed or with attributes.
fn is_line_break(tag: &str) -> bool {
    let tag = tag.as_bytes();
    tag.get(..2).is_some_and(|name| name.eq_ignore_ascii_case(b"br")) && tag.get(2).is_none_or(|c| c.is_ascii_whitespace() || *c == b'/')
}

fn decode_entity(name: &str, shape: Shape) -> Option<char> {
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some(match shape {
            Shape::Lines => ' ',
            Shape::OneLine => '\u{a0}',
        }),
        _ => {
            let digits = name.strip_prefix('#')?;
            let code = match digits.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => digits.parse().ok()?,
            };
            char::from_u32(code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // lone `<` and bare `&` are text, and a long run of them costs its length
    #[test]
    fn a_long_run_of_lone_marks_takes_one_pass() {
        assert_eq!(one_line("a<b>c<"), "ac<");
        assert_eq!(one_line("<<x"), "<<x");
        assert_eq!(one_line("1 < 2 <i>and</i> 3 > 2"), "1 < 2 and 3 > 2");
        assert_eq!(one_line("&&amp;&lt;&nosuchentity;&"), "&&<&nosuchentity;&");
        for marks in ["<".repeat(200_000) + &"&".repeat(200_000), "<a".repeat(200_000), "<a/".repeat(200_000)] {
            assert_eq!(one_line(&marks), marks);
            assert_eq!(lines(&marks), marks);
        }
    }

    #[test]
    fn one_line_is_what_rich_text_shows_without_formatting() {
        assert_eq!(one_line("hello 42"), "hello 42");
        assert_eq!(one_line("<b>a</b> &amp; <span style=\"color:red\">b</span>"), "a & b");
        assert_eq!(one_line("  a \n\t b  "), "a b");
        assert_eq!(one_line("1 &lt; 2 &#x41;&#66;&nbsp;"), "1 < 2 AB\u{a0}");
        assert_eq!(one_line("a < b"), "a < b");
        assert_eq!(one_line("fish &chips"), "fish &chips");
        assert_eq!(one_line(""), "");
        assert_eq!(one_line("a<br>b"), "ab");
    }

    #[test]
    fn tag_start_requires_markup_leader() {
        assert_eq!(one_line("1 < 2 <br> 3"), "1 < 2 3");
        assert_eq!(one_line("a<b>c</b>"), "ac");
        assert!(!is_tag_start(" 2"));
        assert!(!is_tag_start("int>"));
        assert!(!is_tag_start("b@host>"));
        assert!(!is_tag_start("!x>"));
        assert!(is_tag_start("b>"));
        assert!(is_tag_start("/SPAN>"));
        assert!(is_tag_start("!DOCTYPE html>"));
        assert!(is_tag_start("?xml version=\"1.0\"?>"));
    }

    #[test]
    fn a_word_in_angle_brackets_that_is_no_tag_stays() {
        for text in ["Name <user@host>", "<defunct>", "vector<int>", "a </x> b"] {
            assert_eq!(lines(text), text);
            assert_eq!(one_line(text), text);
        }
        assert_eq!(one_line("<b>a</SPAN><br/><font color=\"red\">b<!-- c -->"), "ab");
    }

    #[test]
    fn lines_keeps_literal_less_than_and_breaks_lines() {
        assert_eq!(lines("CPU < 50%"), "CPU < 50%");
        assert_eq!(lines("a<b>c</b>"), "ac");
        assert_eq!(lines("x<br>y"), "x\ny");
    }

    #[test]
    fn lines_reads_every_spelling_of_a_line_break() {
        assert_eq!(lines("a<BR>b<br/>c<br />d<Br class=\"x\">e\nf"), "a\nb\nc\nd\ne\nf");
        assert_eq!(lines("a<break>b"), "a<break>b");
        assert_eq!(lines(" <br> a <br> "), "a");
    }

    #[test]
    fn lines_decodes_once_and_leaves_an_unclosed_tag() {
        assert_eq!(lines("x <y"), "x <y");
        assert_eq!(lines("&amp;lt;"), "&lt;");
        assert_eq!(lines("&#x41;&#66;&apos;"), "AB'");
        assert_eq!(lines("&nbsp;a&nbsp;b&nbsp;"), "a b");
    }
}
