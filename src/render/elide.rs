//! Cutting a line to a pixel width with an ellipsis (Qt's `Text.ElideRight`): the one rule of the panel. The tray menu rows
//! and the dock's window list both call it; each hands in how it measures a line (its own font engine), the rule is here.

/// A text from another program (a tray item's menu label, a window title) is bounded where it enters: no row is wider than this
/// many characters, so more of them are never laid out (P4-3).
pub const ELIDE_INPUT_MAX: usize = 512;

/// The part of a text from another program that can ever be laid out: its first `ELIDE_INPUT_MAX + 1` characters. The one past
/// the limit is kept, so that [`elide_right`] still sees a cut text and ends it with the ellipsis.
pub fn bounded(text: &str) -> &str {
    text.char_indices().nth(ELIDE_INPUT_MAX + 1).map_or(text, |(at, _)| &text[..at])
}

/// `text` if it fits `max` logical px, else the longest prefix whose text with a trailing `…` fits (the bare `…` is the floor).
///
/// `measure` gives the width of a line. The longest prefix is found by halving, so a long text costs a handful of layouts, not
/// one per character. Only the first [`ELIDE_INPUT_MAX`] characters are looked at; a longer text is always cut.
pub fn elide_right(text: &str, max: f64, mut measure: impl FnMut(&str) -> f64) -> String {
    let chars: Vec<char> = text.chars().take(ELIDE_INPUT_MAX + 1).collect();
    let cut = chars.len() > ELIDE_INPUT_MAX;
    if !cut && measure(text) <= max {
        return text.to_string();
    }
    let candidate = |n: usize| chars[..n].iter().collect::<String>() + "…";
    // the widest prefix whose text with the ellipsis fits: `lo` fits (the bare ellipsis is the floor), `hi` does not
    let (mut lo, mut hi) = (0, chars.len().min(ELIDE_INPUT_MAX) + 1);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if measure(&candidate(mid)) <= max { lo = mid } else { hi = mid }
    }
    candidate(lo)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// every character 10 px wide, the ellipsis too
    fn width(s: &str) -> f64 {
        s.chars().count() as f64 * 10.0
    }

    fn linear(text: &str, max: f64) -> String {
        if width(text) <= max {
            return text.to_string();
        }
        let chars: Vec<char> = text.chars().collect();
        for n in (0..chars.len()).rev() {
            let c = chars[..n].iter().collect::<String>() + "…";
            if width(&c) <= max {
                return c;
            }
        }
        "…".to_string()
    }

    #[test]
    fn halving_matches_the_linear_scan() {
        for text in ["", "short", "a window title that is long", "こんにちは世界"] {
            for max in [0.0, 5.0, 10.0, 25.0, 100.0, 1000.0] {
                assert_eq!(elide_right(text, max, width), linear(text, max), "{text:?} at {max}");
            }
        }
    }

    #[test]
    fn a_text_longer_than_the_input_bound_is_cut_there() {
        let long = "w".repeat(100_000);
        assert_eq!(elide_right(&long, 1.0e9, width).chars().count(), ELIDE_INPUT_MAX + 1);
    }

    #[test]
    fn bounded_keeps_one_character_past_the_input_bound() {
        for n in [0, ELIDE_INPUT_MAX, ELIDE_INPUT_MAX + 1] {
            let text = "ä".repeat(n);
            assert_eq!(bounded(&text), text, "{n} characters");
        }
        let long = "ä".repeat(600);
        assert_eq!(bounded(&long), "ä".repeat(ELIDE_INPUT_MAX + 1));
        let painted = elide_right(bounded(&long), 1.0e9, width);
        assert_eq!(painted, elide_right(&long, 1.0e9, width));
        assert_eq!(painted, "ä".repeat(ELIDE_INPUT_MAX) + "…");
    }
}
