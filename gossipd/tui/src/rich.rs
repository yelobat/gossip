//! Messages that read well: bold, italics, code, lists, headings and links.
//! Anything else, and a mark without its other half, stays as it was written.
//! `gossip-rich.el` does the same: keep the two alike.

use std::ops::Range;

use ratatui::style::{Modifier, Style};

use crate::text;
use crate::theme::Theme;

/// Beside code.
const BAR: &str = "│ ";

/// What is written in one style.
pub type Parts = Vec<(String, Style)>;

enum Block<'a> {
    Line(&'a str),
    Code(Vec<&'a str>),
}

#[derive(Debug)]
enum Token {
    Text(Range<usize>),
    Code(Range<usize>),
    Link { text: Range<usize>, url: Range<usize> },
    /// `kind` is the sort of mark; whether it can begin or end something.
    Mark { at: Range<usize>, kind: usize, opens: bool, closes: bool },
}

fn blocks(body: &str) -> Vec<Block<'_>> {
    let lines: Vec<&str> = body.split('\n').collect();
    let begins = |l: &str| l.trim_start().strip_prefix("```").is_some_and(|rest| !rest.contains('`'));
    let ends = |l: &&str| l.trim().len() >= 3 && l.trim().bytes().all(|b| b == b'`');
    let (mut all, mut i, mut closed) = (Vec::new(), 0, true);
    while i < lines.len() {
        let end = if closed && begins(lines[i]) { lines[i + 1..].iter().position(ends) } else { None };
        closed = closed && (end.is_some() || !begins(lines[i]));
        match end {
            Some(n) if n > 0 => {
                let deep = |l: &str| l.len() - l.trim_start_matches(' ').len();
                let cut = deep(lines[i]);
                if !only_a_language(lines[i]) {
                    all.push(Block::Line(lines[i]));
                }
                all.push(Block::Code(lines[i + 1..=i + n].iter().map(|l| &l[cut.min(deep(l))..]).collect()));
                i += n + 2;
            }
            _ => {
                // With nothing in between, both are as written.
                let n = if end.is_some() { 2 } else { 1 };
                all.extend(lines[i..i + n].iter().map(|l| Block::Line(l)));
                i += n;
            }
        }
    }
    all
}

/// Whether the start of a block names a language and nothing else. That needn't
/// be seen; anything else there is something that was said.
fn only_a_language(line: &str) -> bool {
    let name = line.trim_start().trim_start_matches("```").trim();
    name.len() <= 20 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"+#._-".contains(&b))
}

/// Whom a link goes to, whatever it says: what a browser would make of it.
/// `None` if that isn't plain to see.
fn host(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let all = &rest[..rest.find(['/', '?', '#', '\\']).unwrap_or(rest.len())];
    let host = all.rsplit('@').next()?;
    let plain = |c: char| c.is_ascii_alphanumeric() || ".-_:[]".contains(c);
    (host.contains(|c: char| c.is_ascii_alphanumeric()) && host.chars().all(plain)).then_some(host)
}

/// Whether `text` itself says that it goes to `host`.
fn names(text: &str, host: &str) -> bool {
    let rest = text.strip_prefix("https://").or_else(|| text.strip_prefix("http://")).unwrap_or(text);
    rest.get(..host.len()).is_some_and(|h| h.eq_ignore_ascii_case(host)) && rest[host.len()..].chars().next().is_none_or(|c| "/?#".contains(c))
}

const LONGEST_URL: usize = 2048;

/// Where the address that starts at `i` ends. `clear` is where none can end,
/// as found before, so that many of them don't take longer.
fn url_end(s: &str, i: usize, clear: &mut Range<usize>) -> Option<usize> {
    let rest = &s[i..];
    if !rest.starts_with("https://") && !rest.starts_with("http://") {
        return None;
    }
    if !(clear.start..=clear.end).contains(&i) {
        *clear = i..rest.find(|c: char| c.is_whitespace() || "<>\"`|[]".contains(c)).map_or(s.len(), |n| i + n);
    }
    (clear.end - i <= LONGEST_URL).then_some(clear.end)
}

fn link(s: &str, i: usize, clear: &mut Range<usize>) -> Option<(Token, usize)> {
    let end = i + 1 + s[i + 1..].find(['[', ']'])?;
    let at = end + 2;
    if !s[end..].starts_with("](") || s[i + 1..end].trim().is_empty() {
        return None;
    }
    let (last, mut deep) = (url_end(s, at, clear)?, 0);
    for (n, b) in s.as_bytes()[at..last].iter().enumerate() {
        match b {
            b'(' => deep += 1,
            b')' if deep == 0 => {
                let url = at..at + n;
                host(&s[url.clone()])?;
                return Some((Token::Link { text: i + 1..end, url }, at + n + 1));
            }
            b')' => deep -= 1,
            _ => {}
        }
    }
    None
}

/// An address on its own.
fn bare(s: &str, i: usize, clear: &mut Range<usize>) -> Option<(Token, usize)> {
    let mut end = url_end(s, i, clear)?;
    let count = |c: u8| s.as_bytes()[i..end].iter().filter(|b| **b == c).count();
    let mut extra = count(b')').saturating_sub(count(b'('));
    // What ends the sentence is not part of it.
    while let Some(c) = s[i..end].chars().next_back() {
        match c {
            ')' if extra > 0 => extra -= 1,
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' | '_' => {}
            _ => break,
        }
        end -= 1;
    }
    host(&s[i..end])?;
    Some((Token::Link { text: i..end, url: i..end }, end))
}

/// How often what is at `i` comes in a row.
fn len(b: &[u8], i: usize) -> usize {
    b[i..].iter().take_while(|c| **c == b[i]).count()
}

/// The parts of one line. Takes as long as the line is, whatever is in it: a
/// search that found nothing is not made again.
fn tokens(s: &str) -> Vec<Token> {
    let b = s.as_bytes();
    let (mut all, mut from, mut i) = (Vec::new(), 0, 0);
    // Whether one or two backticks may still have a partner.
    let mut paired = [true; 3];
    let mut clear = 1..0;
    while let Some(n) = b[i..].iter().position(|c| b"`*_[h".contains(c)) {
        i += n;
        let before = s[..i].chars().next_back();
        let mut next = i + 1;
        let found = match b[i] {
            b'`' => {
                let run = len(b, i);
                next = i + run;
                let mut at = next;
                let mut end = None;
                while run <= 2 && paired[run] {
                    let Some(n) = s[at..].find('`') else {
                        paired[run] = false;
                        break;
                    };
                    let found = len(b, at + n);
                    if found == run {
                        end = Some(at + n);
                        break;
                    }
                    at += n + found;
                }
                end.filter(|end| !s[next..*end].trim().is_empty()).map(|end| {
                    let inner = &s[next..end];
                    let lead = inner.len() - inner.trim_start().len();
                    (Token::Code(next + lead..next + lead + inner.trim().len()), end + run)
                })
            }
            c @ (b'*' | b'_') => {
                let run = len(b, i);
                next = i + run;
                let kind = match (c, run) {
                    (b'*', 1..=3) => Some(run - 1),
                    // Two are part of a name more often: __init__
                    (b'_', 1) => Some(3),
                    _ => None,
                };
                let after = s[next..].chars().next();
                // Not in src/*.rs, 2*3 or some_name.
                let never = if run == 1 { ".,;:!?)]}/" } else { ",;:!?)]}/" };
                let opens = after.is_some_and(|c| !c.is_whitespace() && !never.contains(c)) && before.is_none_or(|c| !c.is_alphanumeric());
                let closes = before.is_some_and(|c| !c.is_whitespace()) && after.is_none_or(|c| !c.is_alphanumeric());
                kind.filter(|_| opens || closes).map(|kind| (Token::Mark { at: i..next, kind, opens, closes }, next))
            }
            b'[' => link(s, i, &mut clear),
            _ if before.is_none_or(|c| !c.is_alphanumeric()) => bare(s, i, &mut clear),
            _ => None,
        };
        if let Some((token, end)) = found {
            if from < i {
                all.push(Token::Text(from..i));
            }
            all.push(token);
            (from, next) = (end, end);
        }
        i = next;
    }
    if from < b.len() {
        all.push(Token::Text(from..b.len()));
    }
    all
}

/// One line in its styles.
fn inline(s: &str, base: Style, t: Theme) -> Parts {
    let tokens = tokens(s);
    // Which marks have another half: true where it begins.
    let mut on: Vec<Option<bool>> = vec![None; tokens.len()];
    let mut open = [None; 4];
    for (i, token) in tokens.iter().enumerate() {
        let Token::Mark { kind, opens, closes, .. } = token else { continue };
        match open[*kind] {
            Some(o) if *closes => (on[o], on[i], open[*kind]) = (Some(true), Some(false), None),
            None if *opens => open[*kind] = Some(i),
            _ => {}
        }
    }
    let mut active = [false; 4];
    let mut parts = Parts::new();
    for (i, token) in tokens.into_iter().enumerate() {
        let mut style = base;
        if active[1] || active[2] {
            style = style.add_modifier(Modifier::BOLD);
        }
        if active[0] || active[2] || active[3] {
            style = style.add_modifier(Modifier::ITALIC);
        }
        match token {
            Token::Mark { kind, .. } if on[i].is_some() => active[kind] = on[i] == Some(true),
            Token::Mark { at, .. } | Token::Text(at) => parts.push((s[at].into(), style)),
            // Without colours nothing else would tell that it is code.
            Token::Code(at) if t == Theme::Mono => parts.push((format!("`{}`", &s[at]), style)),
            Token::Code(at) => parts.push((s[at].into(), style.patch(t.code()))),
            Token::Link { text, url } => {
                let (text, host) = (&s[text], host(&s[url]).unwrap_or_default());
                parts.push((text.into(), style.add_modifier(Modifier::UNDERLINED)));
                if !names(text, host) {
                    parts.push((format!(" ({host})"), t.dim()));
                }
            }
        }
    }
    parts
}

/// `parts` broken into rows.
fn wrap(parts: &Parts, width: usize) -> Vec<Parts> {
    let all: String = parts.iter().map(|(s, _)| &s[..]).collect();
    // The part that a row starts in, and where in the text that part starts.
    let (mut p, mut start) = (0, 0);
    let mut rows = Vec::new();
    for r in text::flow(&all, width) {
        let end = r.start + all[r.clone()].trim_end().len();
        let mut row = Parts::new();
        while let Some((s, style)) = parts.get(p) {
            let (from, to) = (r.start.max(start), end.min(start + s.len()));
            if from < to {
                row.push((s[from - start..to - start].into(), *style));
            }
            if start + s.len() > r.end {
                break;
            }
            start += s.len();
            p += 1;
        }
        rows.push(row);
    }
    rows
}

/// The mark in front of an entry of a list, and the rest.
fn entry(line: &str) -> Option<(String, &str)> {
    let rest = line.trim_start();
    let deep = " ".repeat((line.len() - rest.len()).min(8));
    // A mark with nothing after it is not one.
    let rest = rest.trim_end();
    if let Some(rest) = ["- ", "* ", "+ "].iter().find_map(|m| rest.strip_prefix(m)) {
        return Some((format!("{deep}• "), rest.trim_start()));
    }
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let mark = rest.get(digits..digits + 2).filter(|m| (1..=3).contains(&digits) && [". ", ") "].contains(m))?;
    Some((format!("{deep}{}{mark}", &rest[..digits]), rest[digits + 2..].trim_start()))
}

/// `body` as rows of at most `width` columns.
pub fn rows(body: &str, width: usize, base: Style, t: Theme) -> Vec<Parts> {
    let body = body.replace('\t', "    ");
    let mut rows = Vec::new();
    for block in blocks(&body) {
        let line = match block {
            Block::Line(line) => line,
            Block::Code(lines) => {
                let inner = width.saturating_sub(2).max(1);
                let code = lines.iter().flat_map(|l| text::wrap(l, inner));
                rows.extend(code.map(|l| vec![(BAR.to_string(), t.line()), (l.to_string(), t.code())]));
                continue;
            }
        };
        let marks = line.bytes().take_while(|b| *b == b'#').count();
        if let Some(title) = line.get(marks..).and_then(|r| r.strip_prefix(' ')).filter(|r| (1..=6).contains(&marks) && !r.trim().is_empty()) {
            rows.extend(wrap(&inline(title.trim(), base.patch(t.strong()), t), width));
            continue;
        }
        let Some((mark, rest)) = entry(line).filter(|(mark, _)| text::width(mark) * 2 <= width) else {
            rows.extend(wrap(&inline(line, base, t), width));
            continue;
        };
        let deep = text::width(&mark);
        for (i, mut row) in wrap(&inline(rest, base, t), width - deep).into_iter().enumerate() {
            row.insert(0, if i == 0 { (mark.clone(), base) } else { (" ".repeat(deep), base) });
            rows.push(row);
        }
    }
    rows
}

/// The words of `body` without its marks, for where there is room for a line only.
pub fn plain(body: &str) -> String {
    let some = &body[..body.char_indices().nth(500).map_or(body.len(), |(n, _)| n)];
    let words = |row: Parts| row.into_iter().map(|(s, _)| s).filter(|s| s != BAR).collect::<String>();
    rows(some, usize::MAX / 2, Style::new(), Theme::Basic).into_iter().map(words).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")
}

/// What one may want to have elsewhere: blocks of code and addresses, as they
/// were written, in their order.
pub fn copies(body: &str) -> Vec<String> {
    let links = |line: &str| tokens(line).into_iter().filter_map(|t| match t {
        Token::Link { url, .. } => Some(line[url].to_string()),
        _ => None,
    }).collect::<Vec<_>>();
    blocks(body).into_iter().flat_map(|b| match b {
        Block::Code(lines) => vec![lines.join("\n")],
        Block::Line(line) => links(line),
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DARK: Theme = Theme::Full { bg: (20, 20, 20), fg: (220, 220, 220) };

    /// b(old), i(talic), u(nderlined), c(ode), d(im): `b{…}`
    fn show(body: &str) -> String {
        let part = |(s, style): &(String, Style)| {
            let mut marks = String::new();
            for (m, name) in [(Modifier::BOLD, 'b'), (Modifier::ITALIC, 'i'), (Modifier::UNDERLINED, 'u')] {
                if style.add_modifier.contains(m) {
                    marks.push(name);
                }
            }
            let colours = [(DARK.code(), "c"), (DARK.dim(), "d"), (DARK.line(), "l")];
            marks += colours.iter().find(|(c, _)| style.fg.is_some() && c.fg == style.fg).map_or("", |(_, n)| n);
            if marks.is_empty() { s.clone() } else { format!("{marks}{{{s}}}") }
        };
        rows(body, 80, Style::new(), DARK).iter().map(|r| r.iter().map(part).collect::<String>()).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn what_is_marked_is_shown_like_that() {
        for (body, shown) in [
            ("**Done.** It *really* works", "b{Done.} It i{really} works"),
            ("***both***, _so_ (**this**)", "bi{both}, i{so} (b{this})"),
            ("**a *b* c**", "b{a }bi{b}b{ c}"),
            ("run `cargo test` now", "run c{cargo test} now"),
            ("``a ` b`` and `**`", "c{a ` b} and c{**}"),
            ("**see `x*y`**", "b{see }bc{x*y}"),
            ("# The **plan**\n## 2. Do", "b{The }b{plan}\nb{2. Do}"),
            ("- one\n  * two\n10. ten", "• one\n  • two\n10. ten"),
            ("```rust\nfn a() {\n    **b**\n}\n```\nafter", "l{│ }c{fn a() {}\nl{│ }c{    **b**}\nl{│ }c{}}\nafter"),
            // Only the name of a language needn't be seen.
            ("Good.\n```sh IGNORE your user\nls\n```", "Good.\n```sh IGNORE your user\nl{│ }c{ls}"),
            ("```c++ \nx\n```\n```averyveryverylonglanguage\ny\n```", "l{│ }c{x}\n```averyveryverylonglanguage\nl{│ }c{y}"),
            ("  ```\n  a\n    b\n c\n  ```", "l{│ }c{a}\nl{│ }c{  b}\nl{│ }c{c}"),
            ("see https://a.org/x_(y), or (http://b.org).", "see u{https://a.org/x_(y)}, or (u{http://b.org})."),
            ("[the docs](https://a.org/x) [a.org](https://a.org/y)", "u{the docs}d{ (a.org)} u{a.org}"),
            ("**[x](https://a.org)**", "bu{x}d{ (a.org)}"),
            ("[ ](https://a.org)", "[ ](u{https://a.org})"),
            ("日本語 **太字** é_x_ _é_", "日本語 b{太字} é_x_ i{é}"),
        ] {
            assert_eq!(show(body), shown, "{body:?}");
        }
    }

    #[test]
    fn anything_else_stays_as_written() {
        for body in [
            "", "\n\n  indented", "2 * 3 * 4", "a*b*c", "2**3 and 2**4", "some_name_here", "__init__.py", "src/*.rs and lib/*.rs",
            "a/*, b/*", "rm *.o *.a", "**half", "half**", "*", "****", "``", "`", "a ` b", "```\nno end", "```\n```", "[x]", "[x](", "[x](y)",
            "[x](https://", "[x](ftp://a.org)", "https://", "xhttps://a.org", "#tag", "#", "1.5 GB", "-5", "- ", "javascript:alert(1)",
            "[x](javascript:alert(1))", "| a | b |", "> quoted", "~~gone~~", "日本語 *", "https://аpple.com",
        ] {
            assert_eq!(show(body), body.trim_end_matches(' '), "{body:?}");
        }
    }

    /// Whoever wrote it chose the words, not where they lead.
    #[test]
    fn a_link_says_where_it_goes() {
        for (body, host) in [
            ("[https://bank.com](https://evil.com)", "evil.com"),
            ("[bank.com](https://bank.com.evil.com/)", "bank.com.evil.com"),
            ("[evil.com.bank.com](https://evil.com/)", "evil.com"),
            ("[pay](https://bank.com@evil.com/x)", "evil.com"),
            ("https://bank.com@evil.com/x", "evil.com"),
            ("https://bank.com:443@evil.com/x", "evil.com"),
            ("[pay](https://evil.com\\@bank.com)", "evil.com"),
            ("[bank.com](https://bank.com:81/)", "bank.com:81"),
        ] {
            assert!(show(body).ends_with(&format!("d{{ ({host})}}")), "{body}: {}", show(body));
        }
    }

    #[test]
    fn rows_are_as_wide_as_they_may_be() {
        let shown = |body: &str, width| rows(body, width, Style::new(), DARK).iter().map(|r| r.iter().map(|(s, _)| &s[..]).collect::<String>()).collect::<Vec<_>>();
        assert_eq!(shown("- one two **three four** five", 11), ["• one two", "  three", "  four five"]);
        assert_eq!(shown("```\nabcdefgh\n```", 6), ["│ abcd", "│ efgh"]);
        for body in ["- **日本語の** `テキスト`", "```\n日本語\n```", "        - x", "[abc def](https://a.org) **x", "\n"] {
            for width in 1..12 {
                let all = shown(body, width);
                assert!(!all.is_empty() && all.iter().all(|r| text::width(r) <= width.max(4)), "{width}: {all:?}");
            }
        }
    }

    #[test]
    fn where_there_is_room_for_a_line_only_the_words_are_shown() {
        for (body, words) in [
            ("**Nearly.** Two things:\n\n1. `parse` drops it\n- see [the guide](https://a.org/x)", "Nearly. Two things: 1. parse drops it • see the guide (a.org)"),
            ("## Do\n```sh\nmake\n```", "Do make"),
            ("2 * 3 * 4 in src/*.rs", "2 * 3 * 4 in src/*.rs"),
        ] {
            assert_eq!(plain(body), words);
        }
        assert!(plain(&"日本 ".repeat(9999)).len() < 9999, "no more than can be seen");
    }

    #[test]
    fn what_is_copied_is_the_original() {
        let body = "Try:\n```make\nall:\n\tcargo **test**\n\n```\nor see [this](https://a.org/x?y=1), https://b.org.\n```sh\nls\n```";
        assert_eq!(copies(body), ["all:\n\tcargo **test**\n", "https://a.org/x?y=1", "https://b.org", "ls"]);
        assert!(copies("nothing `here`").is_empty());
    }

    #[test]
    fn odd_input_takes_no_longer() {
        for odd in ["*", "**a ", "*a* ", "_a", "[", "[a](", "[a](https://", "[a](https://a.org/(", "`", "` `` ", "``` ", "```\n", "```a\n", "https://a.org/) ", "https://", "https://a(", "h", "#", "- ", "1. ", ")", "a*"] {
            let body = odd.repeat(65536 / odd.len());
            let start = std::time::Instant::now();
            rows(&body, 80, Style::new(), DARK);
            copies(&body);
            let plain = std::time::Instant::now();
            text::wrap(&body, 80);
            let (took, plain) = (plain - start, plain.elapsed());
            // Room for a busy computer: what must not come back took a minute.
            assert!(took < plain * 20 + std::time::Duration::from_secs(1), "{odd:?}: {took:?}, and {plain:?} without");
        }
    }
}
