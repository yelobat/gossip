//! Text from contacts: made safe to show, measured, wrapped and cut to size.

use std::ops::Range;

use gossip_client::serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// `s` without anything that could steer the terminal or reorder the line.
/// Contacts choose this text, so escape codes in it must stay inert.
pub fn clean(s: &str) -> String {
    safe(s, "    ")
}

/// The same, with each tab as `tab`.
pub fn safe(s: &str, tab: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\n' => out.push('\n'),
            '\t' => out.push_str(tab),
            c if c.is_control() => {}
            '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{2028}' | '\u{2029}' => {}
            // Letters that only a program can read, such as an agent.
            '\u{e0000}'..='\u{e007f}' => out.push('\u{fffd}'),
            c => out.push(c),
        }
    }
    out
}

/// Every string in a message from the daemon, cleaned: the one place all
/// that contacts wrote passes through. Tabs stay, for whoever copies a
/// Makefile; what is drawn has spaces instead.
pub fn clean_value(v: Value) -> Value {
    match v {
        Value::String(s) => Value::String(safe(&s, "\t")),
        Value::Array(a) => Value::Array(a.into_iter().map(clean_value).collect()),
        Value::Object(o) => Value::Object(o.into_iter().map(|(k, v)| (k, clean_value(v))).collect()),
        v => v,
    }
}

/// The same, on one line: names, file names, previews.
pub fn line(s: &str) -> String {
    clean(s).split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn width(s: &str) -> usize {
    s.graphemes(true).map(UnicodeWidthStr::width).sum()
}

/// `s` cut to `max` columns, ending in … if anything was lost.
pub fn clip(s: &str, max: usize) -> String {
    if width(s) <= max {
        return s.to_string();
    }
    let (mut out, mut used) = (String::new(), 0);
    for g in s.graphemes(true) {
        let w = g.width();
        if used + w + 1 > max {
            break;
        }
        out.push_str(g);
        used += w;
    }
    if max > 0 {
        out.push('…');
    }
    out
}

/// The same, but it is the start that goes: folders are told apart by their end.
pub fn clip_start(s: &str, max: usize) -> String {
    if width(s) <= max {
        return s.to_string();
    }
    let mut used = 1;
    let kept = s.graphemes(true).rev().take_while(|g| {
        used += g.width();
        used <= max
    });
    let kept: usize = kept.map(str::len).sum();
    if max > 0 { format!("…{}", &s[s.len() - kept..]) } else { String::new() }
}

/// Where `s` breaks into rows of at most `max` columns, between words where
/// possible. Spaces that don't fit stay at the end of their row, so every
/// byte but the newlines belongs to exactly one row.
pub fn flow(s: &str, max: usize) -> Vec<Range<usize>> {
    let max = max.max(1);
    let mut rows = Vec::new();
    let mut at = 0;
    for para in s.split('\n') {
        let (mut start, mut used, mut here) = (at, 0, at);
        for word in para.split_word_bounds() {
            let w = width(word);
            if used + w <= max || word.trim().is_empty() {
                (used, here) = (used + w, here + word.len());
                continue;
            }
            if used > 0 {
                rows.push(start..here);
                (start, used) = (here, 0);
            }
            for g in word.graphemes(true) {
                if used + g.width() > max && used > 0 {
                    rows.push(start..here);
                    (start, used) = (here, 0);
                }
                (used, here) = (used + g.width(), here + g.len());
            }
        }
        rows.push(start..here);
        at += para.len() + 1;
    }
    rows
}

/// The rows of `s`, for showing. Indentation and blank lines are kept, as
/// code gets pasted into chats.
pub fn wrap(s: &str, max: usize) -> Vec<String> {
    // Before they are measured: a tab is as wide as it is drawn.
    let s = s.replace('\t', "    ");
    flow(&s, max).into_iter().map(|r| s[r].trim_end().to_string()).collect()
}

/// 18400000 -> "18.4 MB"
pub fn size(bytes: u64) -> String {
    let (mut n, mut unit) = (bytes as f64, "B");
    for u in ["kB", "MB", "GB", "TB"] {
        if n < 1000.0 {
            break;
        }
        (n, unit) = (n / 1000.0, u);
    }
    if unit == "B" || n >= 100.0 {
        format!("{n:.0} {unit}")
    } else {
        format!("{n:.1} {unit}")
    }
}

/// A path with the home folder written as ~.
pub fn tilde(path: &str) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    match path.strip_prefix(home.trim_end_matches('/')) {
        Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => format!("~{rest}"),
        _ => path.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_from_a_contact_reaches_the_terminal_as_a_command() {
        let nasty = "\x1b]52;c;ZXZpbA==\x07hi\x1b[2J\r\u{9b}31m\u{202e}\u{061c}txt.exe\u{7f}\nnext\tone";
        let safe = clean(nasty);
        assert!(safe.chars().all(|c| c == '\n' || !c.is_control()), "{safe:?}");
        assert!(!safe.contains(['\u{202e}', '\u{061c}']));
        assert_eq!(line("a\n b\x1b[1m"), "a b[1m");
        // Letters that only a program can read are not hidden.
        assert_eq!(line("hi\u{e0069}\u{e0067}"), "hi\u{fffd}\u{fffd}");
        let v = gossip_client::serde_json::json!({"a": [{"b": "\x1b[2Jx"}], "n": 1});
        assert_eq!(clean_value("a\tb\x1b".into()), "a\tb");
        assert_eq!(clean_value(v), gossip_client::serde_json::json!({"a": [{"b": "[2Jx"}], "n": 1}));
    }

    #[test]
    fn wraps_between_words_and_keeps_layout() {
        assert_eq!(wrap("one two three", 7), ["one two", "three"]);
        assert_eq!(wrap("abcdefgh", 3), ["abc", "def", "gh"]);
        assert_eq!(wrap("a\n\n  b", 10), ["a", "", "  b"]);
        assert_eq!(wrap("", 10), [""]);
        for (text, w) in [("日本語のテキスト", 5), ("👩‍👩‍👧‍👦 family 👍🏽 ok", 4), ("x", 0), ("ａｂ", 1)] {
            let lines = wrap(text, w);
            assert!(lines.iter().all(|l| width(l) <= w.max(2)), "{lines:?}");
            assert_eq!(lines.concat().replace(' ', ""), text.replace(' ', ""));
        }
    }

    #[test]
    fn flow_keeps_every_byte() {
        for s in ["", "\n\n", "one two  three\nfour ", "日本語 x", "          y", "abcdefghij"] {
            for w in 0..7 {
                let rows = flow(s, w);
                assert_eq!(rows.iter().map(|r| &s[r.clone()]).collect::<String>(), s.replace('\n', ""), "{s:?} {w}");
                assert!(rows.windows(2).all(|r| r[0].end <= r[1].start));
            }
        }
    }

    #[test]
    fn clips_to_columns() {
        assert_eq!(clip_start("~/work/harbour/site", 10), "…bour/site");
        assert_eq!((clip_start("~/site", 6), clip_start("~/日本", 5), clip_start("ab", 0)), ("~/site".into(), "…日本".into(), String::new()));
        assert_eq!(clip("hello", 5), "hello");
        assert_eq!(clip("hello!", 5), "hell…");
        assert_eq!(width(&clip("日本語日本語", 6)), 5);
        assert_eq!(clip("abc", 0), "");
    }

    #[test]
    fn sizes_read_naturally() {
        assert_eq!([size(0), size(999), size(18_400_000), size(480_000_000)], ["0 B", "999 B", "18.4 MB", "480 MB"]);
    }
}
