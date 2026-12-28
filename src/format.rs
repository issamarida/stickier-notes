//! Formatting: how text looks (bold, italic, size, colour, highlight) and how a note keeps it
//! in its Markdown file, so the file stays readable in any editor.
//!
//! - `**bold**`, `*italic*`, `~~crossed out~~` and `==highlight==` (the standard highlight
//!   colour), and `<u>underlined</u>`, which Markdown has no marker for.
//! - Text colour, size and other highlight colours: `<span style="color: #c62828">…</span>`.
//! - The note's own colour: a `color:` line in front matter at the top of the file.
//!
//! The guarantee is that whatever the note shows is what it shows after a save and a reload:
//! the same text, and the same formatting except that a space at the edge of a bold, italic or
//! crossed-out stretch is written outside it (`**milk** `, not `**milk **`, which Markdown can't
//! read as bold). Each line is written in the plainest form that reads back right: as typed, then
//! with markers, then with a `*`, `=`, `~` or `<` that would otherwise read as formatting written
//! as an HTML character reference, and last with one `<span style>` per piece, which can't be
//! misread. So a plain line, such as `* a list item`, is written exactly as typed.
//!
//! Character references, not backslashes, because a note written before formatting existed
//! holds its text exactly as typed: a backslash in it (`C:\Users\*.txt`, `regex \<word`) must
//! stay text. Only `&#42;` (`*`), `&#61;` (`=`), `&#126;` (`~`) and `&#60;` (`<`) are read, which
//! Markdown readers show the same way and nobody types by accident, and `&amp;` only in front of
//! one of those, so `a=1&amp;b=2` stays as it is.

/// A colour as 0xRRGGBB.
pub type Rgb = u32;

/// The note's normal text size, in logical pixels.
pub const BASE_SIZE: u8 = 16;
/// Sizes allowed in a file; anything else is read as text, not as formatting.
const SIZES: std::ops::RangeInclusive<u8> = 6..=96;
/// The colour `==highlight==` stands for.
pub const DEFAULT_HIGHLIGHT: Rgb = 0xffd54f;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    /// Crossed out: a line through the text.
    pub strike: bool,
    /// Text size in logical pixels; `None` is the note's normal size.
    pub size: Option<u8>,
    pub color: Option<Rgb>,
    pub highlight: Option<Rgb>,
}

impl Style {
    pub const PLAIN: Style = Style {
        bold: false,
        italic: false,
        underline: false,
        strike: false,
        size: None,
        color: None,
        highlight: None,
    };

    pub fn is_plain(&self) -> bool {
        *self == Self::PLAIN
    }

    /// The same style with the normal size spelled as `None`, so equal looks compare equal.
    pub fn normalized(mut self) -> Self {
        if self.size == Some(BASE_SIZE) {
            self.size = None;
        }
        self.size = self.size.map(|s| s.clamp(*SIZES.start(), *SIZES.end()));
        self.color = self.color.map(|c| c & 0xff_ffff);
        self.highlight = self.highlight.map(|c| c & 0xff_ffff);
        self
    }
}

/// A styled stretch of a document's text, in bytes. Never covers a line break.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub start: usize,
    pub end: usize,
    pub style: Style,
}

/// A note as it looks: its colour, its text, and the styled parts of the text.
///
/// `runs` is kept canonical (sorted, non-empty, never plain, never across a line break, equal
/// neighbours merged), so two documents that look the same compare equal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Doc {
    pub color: Option<Rgb>,
    pub text: String,
    pub runs: Vec<Run>,
}

fn is_break(c: char) -> bool {
    c == '\n' || c == '\r'
}

impl Doc {
    /// Appends text in one style.
    pub fn push(&mut self, text: &str, style: Style) {
        let style = style.normalized();
        let base = self.text.len();
        self.text.push_str(text);
        if style.is_plain() {
            return;
        }
        let mut start = None;
        for (i, c) in text.char_indices().chain([(text.len(), '\n')]) {
            match (is_break(c), start) {
                (false, None) => start = Some(i),
                (true, Some(s)) => {
                    self.add_run(base + s, base + i, style);
                    start = None;
                }
                _ => {}
            }
        }
    }

    fn add_run(&mut self, start: usize, end: usize, style: Style) {
        if let Some(last) = self.runs.last_mut()
            && last.end == start
            && last.style == style
        {
            last.end = end;
            return;
        }
        self.runs.push(Run { start, end, style });
    }

    /// The part of the document from byte `from` on, at most `length` bytes long.
    pub fn part(&self, from: usize, length: usize) -> Doc {
        let mut end = self.text.len().min(from + length);
        while !self.text.is_char_boundary(end) {
            end -= 1;
        }
        let runs = self
            .runs
            .iter()
            .filter(|r| r.end > from && r.start < end)
            .map(|r| Run {
                start: r.start.max(from) - from,
                end: r.end.min(end) - from,
                style: r.style,
            })
            .collect();
        Doc {
            color: self.color,
            text: self.text[from..end].to_string(),
            runs,
        }
    }

    /// The text split into pieces of one style each, line breaks included as plain pieces.
    pub fn pieces(&self) -> Vec<(Style, &str)> {
        let mut out = Vec::new();
        let mut at = 0;
        for run in &self.runs {
            if run.start > at {
                out.push((Style::PLAIN, &self.text[at..run.start]));
            }
            out.push((run.style, &self.text[run.start..run.end]));
            at = run.end;
        }
        if at < self.text.len() {
            out.push((Style::PLAIN, &self.text[at..]));
        }
        out
    }
}

// ---------------------------------------------------------------------------------------------
// Reading Markdown

/// Reads a note file. Anything that isn't formatting this app writes stays as text.
pub fn parse(markdown: &str) -> Doc {
    let (color, body) = split_front_matter(markdown);
    let mut doc = Doc {
        color,
        ..Doc::default()
    };
    for (line, ending) in lines(body) {
        parse_line(line, &mut doc);
        doc.push(ending, Style::PLAIN);
    }
    doc
}

/// Splits text into lines and their endings (`\n`, `\r\n`, `\r` or none at the end).
fn lines(text: &str) -> impl Iterator<Item = (&str, &str)> {
    let mut rest = text;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let (line, ending, next) = match rest.find(is_break) {
            None => (rest, "", ""),
            Some(i) => {
                let len = if rest[i..].starts_with("\r\n") { 2 } else { 1 };
                (&rest[..i], &rest[i..i + len], &rest[i + len..])
            }
        };
        rest = next;
        Some((line, ending))
    })
}

/// `---`, an optional `color: "#rrggbb"` line, `---`. Only exactly that counts, so a note
/// that happens to start with a `---` line keeps it as text.
fn split_front_matter(text: &str) -> (Option<Rgb>, &str) {
    let mut consumed = 0;
    let mut color = None;
    for (n, (line, ending)) in lines(text).enumerate() {
        consumed += line.len() + ending.len();
        match n {
            0 if line == "---" && !ending.is_empty() => {}
            _ if n > 0 && line == "---" => {
                let rest = &text[consumed..];
                // Empty front matter is only written before text that would itself read as
                // front matter (see `to_markdown`). Anywhere else the two lines are text.
                if color.is_none() && !starts_like_front_matter(rest) {
                    return (None, text);
                }
                return (color, rest);
            }
            1 => {
                let value = line
                    .strip_prefix("color:")
                    .map(|v| v.trim().trim_matches('"'));
                match value.and_then(parse_hex) {
                    Some(c) => color = Some(c),
                    None => return (None, text),
                }
            }
            _ => return (None, text),
        }
    }
    (None, text)
}

fn starts_like_front_matter(text: &str) -> bool {
    text.starts_with("---\n") || text.starts_with("---\r")
}

fn parse_hex(text: &str) -> Option<Rgb> {
    let hex = text.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex, 16).ok()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Italic,
    Bold,
    Strike,
    Mark,
    Underline,
    Span,
}

enum Token<'a> {
    Text(&'a str),
    /// A possible marker. `pair` is set once it is matched; unmatched ones are text.
    Marker {
        kind: Kind,
        src: &'a str,
        open: bool,
        pair: bool,
        span: Style,
    },
}

/// The character references this app writes for text that would read as formatting.
const REFERENCES: [(&str, char); 4] = [("#42;", '*'), ("#61;", '='), ("#126;", '~'), ("#60;", '<')];

fn reference_for(c: char) -> Option<&'static str> {
    REFERENCES.iter().find(|r| r.1 == c).map(|r| r.0)
}

/// Whether `rest`, the text after a `&`, is read as one of `REFERENCES` or as `&amp;` in
/// front of one (any number of `amp;` first, so a typed `&amp;#42;` also survives).
fn reads_as_reference(rest: &str) -> bool {
    let mut rest = rest;
    while let Some(r) = rest.strip_prefix("amp;") {
        rest = r;
    }
    REFERENCES.iter().any(|(name, _)| rest.starts_with(name))
}

/// A character reference at the start of `text` (which starts with `&`): its length and the
/// character it stands for.
fn reference_at(text: &str) -> Option<(usize, &'static str)> {
    let rest = &text[1..];
    for (name, c) in REFERENCES {
        if rest.starts_with(name) {
            let s = match c {
                '*' => "*",
                '=' => "=",
                '~' => "~",
                _ => "<",
            };
            return Some((1 + name.len(), s));
        }
    }
    let after = rest.strip_prefix("amp;")?;
    reads_as_reference(after).then_some((5, "&"))
}

fn parse_line<'a>(line: &'a str, doc: &mut Doc) {
    let mut tokens: Vec<Token<'a>> = Vec::new();
    // Indices of unmatched opening markers.
    let mut stack: Vec<usize> = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut text_from = 0;
    let flush = |tokens: &mut Vec<Token<'a>>, from: usize, to: usize| {
        if to > from {
            tokens.push(Token::Text(&line[from..to]));
        }
    };
    let prev_char = |at: usize| line[..at].chars().next_back();
    let next_char = |at: usize| line[at..].chars().next();

    while i < bytes.len() {
        match bytes[i] {
            b'&' => match reference_at(&line[i..]) {
                Some((len, text)) => {
                    flush(&mut tokens, text_from, i);
                    tokens.push(Token::Text(text));
                    i += len;
                    text_from = i;
                }
                None => i += 1,
            },
            c @ (b'*' | b'=' | b'~') => {
                let run = bytes[i..].iter().take_while(|&&b| b == c).count();
                let can_open = next_char(i + run).is_some_and(|c| !c.is_whitespace());
                let can_close = prev_char(i).is_some_and(|c| !c.is_whitespace());
                let usable = if c == b'*' { run <= 3 } else { run == 2 };
                if !usable || !(can_open || can_close) {
                    i += run;
                    continue;
                }
                flush(&mut tokens, text_from, i);
                let mut rem = run;
                let mut at = i;
                let mut take = |tokens: &mut Vec<Token<'a>>, kind, len, open| {
                    tokens.push(Token::Marker {
                        kind,
                        src: &line[at..at + len],
                        open,
                        // A closer is only taken once it has found its opener.
                        pair: !open,
                        span: Style::PLAIN,
                    });
                    at += len;
                };
                if can_close {
                    while let Some(&top) = stack.last() {
                        let Token::Marker { kind, .. } = tokens[top] else {
                            break;
                        };
                        // A lone `~~` or `<u>` inside bold or highlighted text is just text: it
                        // doesn't keep the marker around it from closing.
                        if matches!(kind, Kind::Strike | Kind::Underline)
                            && !(kind == Kind::Strike && c == b'~')
                            && closes_further_out(&tokens, &stack, c, rem)
                        {
                            stack.pop();
                            continue;
                        }
                        let len = match kind {
                            Kind::Italic if c == b'*' => 1,
                            Kind::Bold if c == b'*' => 2,
                            Kind::Mark if c == b'=' => 2,
                            Kind::Strike if c == b'~' => 2,
                            _ => break,
                        };
                        if rem < len {
                            break;
                        }
                        stack.pop();
                        set_paired(&mut tokens[top]);
                        take(&mut tokens, kind, len, false);
                        rem -= len;
                    }
                }
                if rem > 0 && can_open {
                    let opens: &[(Kind, usize)] = match (c, rem) {
                        (b'=', _) => &[(Kind::Mark, 2)],
                        (b'~', _) => &[(Kind::Strike, 2)],
                        (_, 1) => &[(Kind::Italic, 1)],
                        (_, 2) => &[(Kind::Bold, 2)],
                        _ => &[(Kind::Bold, 2), (Kind::Italic, 1)],
                    };
                    for &(kind, len) in opens {
                        stack.push(tokens.len());
                        take(&mut tokens, kind, len, true);
                    }
                    rem = 0;
                }
                if rem > 0 {
                    tokens.push(Token::Text(&line[at..at + rem]));
                }
                i += run;
                text_from = i;
            }
            b'<' => {
                if let Some((len, kind, span)) = tag_open(&line[i..]) {
                    flush(&mut tokens, text_from, i);
                    stack.push(tokens.len());
                    tokens.push(Token::Marker {
                        kind,
                        src: &line[i..i + len],
                        open: true,
                        pair: false,
                        span,
                    });
                    i += len;
                    text_from = i;
                } else if let Some((len, closes)) = tag_close(&line[i..]) {
                    let found = stack.iter().rposition(
                        |&t| matches!(tokens[t], Token::Marker { kind, .. } if kind == closes),
                    );
                    flush(&mut tokens, text_from, i);
                    let src = &line[i..i + len];
                    match found {
                        // With nothing between them, both tags are text: there is nothing to
                        // format, and dropping them would lose what someone wrote.
                        Some(pos) if stack[pos] + 1 == tokens.len() => {
                            stack.truncate(pos);
                            tokens.push(Token::Text(src));
                        }
                        Some(pos) => {
                            // Markers opened inside the tag and never closed stay text.
                            let opener = stack[pos];
                            stack.truncate(pos);
                            set_paired(&mut tokens[opener]);
                            tokens.push(Token::Marker {
                                kind: closes,
                                src,
                                open: false,
                                pair: true,
                                span: Style::PLAIN,
                            });
                        }
                        None => tokens.push(Token::Text(src)),
                    }
                    i += len;
                    text_from = i;
                } else {
                    i += 1;
                }
            }
            _ => i += next_char(i).map_or(1, char::len_utf8),
        }
    }
    flush(&mut tokens, text_from, line.len());

    // Apply: matched markers change the style, unmatched ones are plain text.
    let mut active: Vec<(Kind, Style)> = Vec::new();
    for token in &tokens {
        match token {
            Token::Text(t) => doc.push(t, style_of(&active)),
            Token::Marker {
                pair: false, src, ..
            } => doc.push(src, style_of(&active)),
            Token::Marker {
                kind,
                open: true,
                span,
                ..
            } => active.push((*kind, *span)),
            Token::Marker { open: false, .. } => {
                active.pop();
            }
        }
    }
}

/// Whether a run of `rem` `c`s closes a marker that only unmatched `~~` and `<u>` openers sit
/// inside of.
fn closes_further_out(tokens: &[Token], stack: &[usize], c: u8, rem: usize) -> bool {
    let kind = stack.iter().rev().find_map(|&t| match tokens[t] {
        Token::Marker { kind, .. } if !matches!(kind, Kind::Strike | Kind::Underline) => Some(kind),
        _ => None,
    });
    match kind {
        Some(Kind::Italic) => c == b'*' && rem >= 1,
        Some(Kind::Bold) => c == b'*' && rem >= 2,
        Some(Kind::Mark) => c == b'=' && rem >= 2,
        _ => false,
    }
}

fn set_paired(token: &mut Token) {
    if let Token::Marker { pair, .. } = token {
        *pair = true;
    }
}

fn style_of(active: &[(Kind, Style)]) -> Style {
    let mut style = Style::PLAIN;
    for (kind, span) in active {
        match kind {
            Kind::Italic => style.italic = true,
            Kind::Bold => style.bold = true,
            Kind::Strike => style.strike = true,
            Kind::Underline => style.underline = true,
            Kind::Mark => style.highlight = Some(DEFAULT_HIGHLIGHT),
            Kind::Span => {
                style.bold |= span.bold;
                style.italic |= span.italic;
                style.underline |= span.underline;
                style.strike |= span.strike;
                style.size = span.size.or(style.size);
                style.color = span.color.or(style.color);
                style.highlight = span.highlight.or(style.highlight);
            }
        }
    }
    style
}

/// `<u>` or a `<span style="…">` this app writes, at the start of `text`.
fn tag_open(text: &str) -> Option<(usize, Kind, Style)> {
    if text.starts_with("<u>") {
        return Some((3, Kind::Underline, Style::PLAIN));
    }
    span_open(text).map(|(len, style)| (len, Kind::Span, style))
}

fn tag_close(text: &str) -> Option<(usize, Kind)> {
    [("</u>", Kind::Underline), ("</span>", Kind::Span)]
        .into_iter()
        .find(|(tag, _)| text.starts_with(tag))
        .map(|(tag, kind)| (tag.len(), kind))
}

/// `<span style="…">` with only properties this app writes. Returns its length and style.
fn span_open(text: &str) -> Option<(usize, Style)> {
    let rest = text.strip_prefix("<span style=\"")?;
    let end = rest.find('"')?;
    if !rest[end..].starts_with("\">") {
        return None;
    }
    let mut style = Style::PLAIN;
    let mut any = false;
    for decl in rest[..end].split(';') {
        let decl = decl.trim();
        if decl.is_empty() {
            continue;
        }
        let (prop, value) = decl.split_once(':')?;
        let value = value.trim();
        match prop.trim() {
            "font-weight" if value == "bold" || value == "700" => style.bold = true,
            "font-style" if value == "italic" => style.italic = true,
            "text-decoration" => {
                for line in value.split_whitespace() {
                    match line {
                        "underline" => style.underline = true,
                        "line-through" => style.strike = true,
                        _ => return None,
                    }
                }
            }
            "color" => style.color = Some(parse_hex(value)?),
            "background-color" => style.highlight = Some(parse_hex(value)?),
            "font-size" => {
                let px: u8 = value.strip_suffix("px")?.parse().ok()?;
                if !SIZES.contains(&px) {
                    return None;
                }
                style.size = Some(px);
            }
            _ => return None,
        }
        any = true;
    }
    any.then_some(("<span style=\"".len() + end + 2, style.normalized()))
}

// ---------------------------------------------------------------------------------------------
// Writing Markdown

/// Writes a note file that `parse` reads back as exactly `doc`.
pub fn to_markdown(doc: &Doc) -> String {
    let mut out = String::with_capacity(doc.text.len() + 16);
    // Group the pieces by line.
    let mut line: Vec<(Style, &str)> = Vec::new();
    for (style, piece) in doc.pieces() {
        let mut rest = piece;
        while !rest.is_empty() {
            match rest.find(is_break) {
                None => {
                    line.push((style, rest));
                    rest = "";
                }
                Some(i) => {
                    if i > 0 {
                        line.push((style, &rest[..i]));
                    }
                    write_line(&line, &mut out);
                    line.clear();
                    let len = if rest[i..].starts_with("\r\n") { 2 } else { 1 };
                    out.push_str(&rest[i..i + len]);
                    rest = &rest[i + len..];
                }
            }
        }
    }
    write_line(&line, &mut out);
    // Front matter whenever the note has a colour, and also when the text would otherwise be
    // read as front matter.
    let reads_as_front_matter = split_front_matter(&out).1.len() != out.len();
    if doc.color.is_none() && !reads_as_front_matter {
        return out;
    }
    let mut head = String::from("---\n");
    if let Some(c) = doc.color {
        head.push_str(&format!("color: \"#{c:06x}\"\n"));
    }
    head.push_str("---\n");
    out.insert_str(0, &head);
    out
}

fn write_line(pieces: &[(Style, &str)], out: &mut String) {
    if pieces.is_empty() {
        return;
    }
    if pieces.iter().all(|(s, _)| s.is_plain()) {
        let text: String = pieces.iter().map(|(_, t)| *t).collect();
        // Most lines: nothing in them could read as formatting.
        if !text.contains(['&', '*', '=', '~', '<']) || reads_as(&text, &line_doc(pieces)) {
            out.push_str(&text);
            return;
        }
    }
    let loose = loosen(pieces);
    let pieces = loose.pieces();
    let want = line_doc(&pieces);
    for escape in [Escape::Needed, Escape::Careful] {
        let line = readable_line(&pieces, escape);
        if reads_as(&line, &want) {
            out.push_str(&line);
            return;
        }
    }
    let mut line = String::new();
    safe_line(&pieces, &mut line);
    debug_assert!(reads_as(&line, &want), "{line:?}");
    out.push_str(&line);
}

fn line_doc(pieces: &[(Style, &str)]) -> Doc {
    let mut doc = Doc::default();
    for (style, text) in pieces {
        doc.push(text, *style);
    }
    doc
}

fn reads_as(line: &str, want: &Doc) -> bool {
    let mut doc = Doc::default();
    parse_line(line, &mut doc);
    doc == *want
}

/// The line with bold, italic and crossing out taken off spaces at the edge of such a stretch,
/// where Markdown can't put them and nobody misses them. A run of spaces stays bold only when
/// the text on both sides of it, and all of it, is bold (the same for the other two).
fn loosen(pieces: &[(Style, &str)]) -> Doc {
    // Most lines: no such piece starts or ends with a space.
    let edge = |t: &str| t.starts_with(char::is_whitespace) || t.ends_with(char::is_whitespace);
    if !pieces
        .iter()
        .any(|(s, t)| (s.bold || s.italic || s.strike) && edge(t))
    {
        return line_doc(pieces);
    }
    let chars: Vec<(char, Style)> = pieces
        .iter()
        .flat_map(|&(style, text)| text.chars().map(move |c| (c, style)))
        .collect();
    let mut styles: Vec<Style> = chars.iter().map(|&(_, s)| s).collect();
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].0.is_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && chars[i].0.is_whitespace() {
            i += 1;
        }
        // The spaces with the characters either side of them.
        let around = &chars[start.saturating_sub(1)..(i + 1).min(chars.len())];
        let inside = start > 0 && i < chars.len();
        let bold = inside && around.iter().all(|c| c.1.bold);
        let italic = inside && around.iter().all(|c| c.1.italic);
        let strike = inside && around.iter().all(|c| c.1.strike);
        for style in &mut styles[start..i] {
            style.bold &= bold;
            style.italic &= italic;
            style.strike &= strike;
        }
    }
    let mut doc = Doc::default();
    let mut text = String::new();
    let mut current = styles.first().copied().unwrap_or_default();
    for (&(c, _), &style) in chars.iter().zip(&styles) {
        if style != current {
            doc.push(&text, current);
            text.clear();
            current = style;
        }
        text.push(c);
    }
    doc.push(&text, current);
    doc
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Marker {
    Span(Style),
    Underline,
    Strike,
    Mark,
    Bold,
    Italic,
}

/// The markers that give `style`, outermost first.
fn markers(style: Style) -> Vec<Marker> {
    let mut out = Vec::new();
    let span = Style {
        size: style.size,
        color: style.color,
        highlight: style.highlight.filter(|&h| h != DEFAULT_HIGHLIGHT),
        ..Style::PLAIN
    };
    if !span.is_plain() {
        out.push(Marker::Span(span));
    }
    if style.underline {
        out.push(Marker::Underline);
    }
    if style.strike {
        out.push(Marker::Strike);
    }
    if style.highlight == Some(DEFAULT_HIGHLIGHT) {
        out.push(Marker::Mark);
    }
    if style.bold {
        out.push(Marker::Bold);
    }
    if style.italic {
        out.push(Marker::Italic);
    }
    out
}

fn open_marker(marker: Marker, out: &mut String) {
    match marker {
        Marker::Span(style) => span_tag(style, out),
        Marker::Underline => out.push_str("<u>"),
        Marker::Strike => out.push_str("~~"),
        Marker::Mark => out.push_str("=="),
        Marker::Bold => out.push_str("**"),
        Marker::Italic => out.push('*'),
    }
}

fn close_marker(marker: Marker, out: &mut String) {
    match marker {
        Marker::Span(_) => out.push_str("</span>"),
        Marker::Underline => out.push_str("</u>"),
        Marker::Strike => out.push_str("~~"),
        Marker::Mark => out.push_str("=="),
        Marker::Bold => out.push_str("**"),
        Marker::Italic => out.push('*'),
    }
}

fn span_tag(style: Style, out: &mut String) {
    let mut decls = Vec::new();
    if style.bold {
        decls.push("font-weight: bold".to_string());
    }
    if style.italic {
        decls.push("font-style: italic".to_string());
    }
    let lines = match (style.underline, style.strike) {
        (true, true) => "underline line-through",
        (true, false) => "underline",
        (false, true) => "line-through",
        (false, false) => "",
    };
    if !lines.is_empty() {
        decls.push(format!("text-decoration: {lines}"));
    }
    if let Some(c) = style.color {
        decls.push(format!("color: #{c:06x}"));
    }
    if let Some(c) = style.highlight {
        decls.push(format!("background-color: #{c:06x}"));
    }
    if let Some(px) = style.size {
        decls.push(format!("font-size: {px}px"));
    }
    out.push_str("<span style=\"");
    out.push_str(&decls.join("; "));
    out.push_str("\">");
}

/// How much of a piece's text is written as character references.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Escape {
    /// Nothing: the text as typed.
    Needed,
    /// `*`, `=`, `~` and `<` where they could start or end formatting.
    Careful,
    /// Every `*`, `=`, `~` and `<`.
    All,
}

/// The line with markers. Formatting still open from the piece before stays open where the
/// next piece has it too, so italic around a bold word is `*a **b** c*`.
fn readable_line(pieces: &[(Style, &str)], escape: Escape) -> String {
    let mut out = String::new();
    let mut open: Vec<Marker> = Vec::new();
    for (style, text) in pieces {
        let want = markers(*style);
        let keep = open.iter().take_while(|m| want.contains(m)).count();
        for &m in open[keep..].iter().rev() {
            close_marker(m, &mut out);
        }
        open.truncate(keep);
        for m in want {
            if !open.contains(&m) {
                open_marker(m, &mut out);
                open.push(m);
            }
        }
        escape_text(text, escape, &mut out);
    }
    for &m in open.iter().rev() {
        close_marker(m, &mut out);
    }
    out
}

/// Writes a piece's text, with a character reference for each `*`, `=`, `~` or `<` that `escape`
/// says could read as formatting, and `&amp;` for a `&` that would read as a reference.
fn escape_text(text: &str, escape: Escape, out: &mut String) {
    let mut iter = text.char_indices().peekable();
    let mut before: Option<char> = None;
    while let Some((i, c)) = iter.next() {
        match c {
            '&' if reads_as_reference(&text[i + 1..]) => out.push_str("&amp;"),
            '*' | '=' | '~' => {
                let mut run = 1;
                while iter.next_if(|&(_, x)| x == c).is_some() {
                    run += 1;
                }
                let after = iter.peek().map(|&(_, x)| x);
                // Safe as typed only inside the piece, with spaces on both sides ("2 * 3"), or
                // a single "=" or "~" ("a=b").
                let spaced = before.is_some_and(char::is_whitespace)
                    && after.is_some_and(char::is_whitespace);
                let lone = c != '*' && run == 1 && before.is_some() && after.is_some();
                let literal = match escape {
                    Escape::Needed => true,
                    Escape::Careful => spaced || lone,
                    Escape::All => false,
                };
                for _ in 0..run {
                    match reference_for(c).filter(|_| !literal) {
                        Some(name) => {
                            out.push('&');
                            out.push_str(name);
                        }
                        None => out.push(c),
                    }
                }
            }
            '<' if escape == Escape::All
                || (escape == Escape::Careful && tag_open(&text[i..]).is_some()) =>
            {
                out.push_str("&#60;")
            }
            _ => out.push(c),
        }
        before = Some(c);
    }
}

/// One `<span>` per styled piece and every special character escaped: always read back as is.
fn safe_line(pieces: &[(Style, &str)], out: &mut String) {
    for (style, text) in pieces {
        if !style.is_plain() {
            span_tag(*style, out);
        }
        escape_text(text, Escape::All, out);
        if !style.is_plain() {
            out.push_str("</span>");
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The widget's wire format
//
// The KDE widget edits rich text in Qt and sends the note to `stickier-notes widget write` as
// pieces: the note colour, then for each piece U+001E, its style, U+001F and its text. A style
// is a comma-separated list of `b`, `i`, `u` (underlined), `x` (crossed out), `s<px>`,
// `c#rrggbb` and `h#rrggbb`. Those two control characters, and the others in `never_sent`, are
// dropped from note text.

const PIECE: char = '\u{1e}';
const STYLE_END: char = '\u{1f}';

/// The two characters the wire format is built from.
pub fn is_wire_char(c: char) -> bool {
    c == PIECE || c == STYLE_END
}

/// Characters never sent to the widget: the wire's own, and those Qt's text box treats as
/// objects or block breaks (a U+FFFC with no object makes Qt drop the text around it).
fn never_sent(c: char) -> bool {
    is_wire_char(c) || matches!(c, '\u{fffc}' | '\u{fdd0}' | '\u{fdd1}')
}

pub fn to_wire(doc: &Doc) -> String {
    let mut out = String::with_capacity(doc.text.len() + 16);
    if let Some(c) = doc.color {
        out.push_str(&format!("#{c:06x}"));
    }
    for (style, text) in doc.pieces() {
        out.push(PIECE);
        let mut tokens = Vec::new();
        if style.bold {
            tokens.push("b".to_string());
        }
        if style.italic {
            tokens.push("i".to_string());
        }
        if style.underline {
            tokens.push("u".to_string());
        }
        if style.strike {
            tokens.push("x".to_string());
        }
        if let Some(px) = style.size {
            tokens.push(format!("s{px}"));
        }
        if let Some(c) = style.color {
            tokens.push(format!("c#{c:06x}"));
        }
        if let Some(c) = style.highlight {
            tokens.push(format!("h#{c:06x}"));
        }
        out.push_str(&tokens.join(","));
        out.push(STYLE_END);
        out.extend(text.chars().filter(|&c| !never_sent(c)));
    }
    out
}

pub fn from_wire(wire: &str) -> Result<Doc, String> {
    let mut parts = wire.split(PIECE);
    let color = parts.next().unwrap_or_default();
    let mut doc = Doc {
        color: match color {
            "" => None,
            c => Some(parse_hex(c).ok_or("bad note colour")?),
        },
        ..Doc::default()
    };
    for part in parts {
        let (tokens, text) = part.split_once(STYLE_END).ok_or("bad piece")?;
        let mut style = Style::PLAIN;
        for token in tokens.split(',').filter(|t| !t.is_empty()) {
            let key_len = token.chars().next().map_or(0, char::len_utf8);
            let (key, value) = token.split_at(key_len);
            match key {
                "b" if value.is_empty() => style.bold = true,
                "i" if value.is_empty() => style.italic = true,
                "u" if value.is_empty() => style.underline = true,
                "x" if value.is_empty() => style.strike = true,
                "s" => style.size = Some(value.parse().map_err(|_| "bad size")?),
                "c" => style.color = Some(parse_hex(value).ok_or("bad colour")?),
                "h" => style.highlight = Some(parse_hex(value).ok_or("bad highlight")?),
                _ => return Err(format!("unknown style {token}")),
            }
        }
        doc.push(text, style);
    }
    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bold() -> Style {
        Style {
            bold: true,
            ..Style::PLAIN
        }
    }
    fn italic() -> Style {
        Style {
            italic: true,
            ..Style::PLAIN
        }
    }
    fn doc(pieces: &[(&str, Style)]) -> Doc {
        let mut d = Doc::default();
        for (t, s) in pieces {
            d.push(t, *s);
        }
        d
    }
    /// `d` with bold and italic taken off spaces at the edge of bold or italic, as written.
    fn loosened(d: &Doc) -> Doc {
        let mut out = Doc {
            color: d.color,
            ..Doc::default()
        };
        let mut line: Vec<(Style, &str)> = Vec::new();
        let flush = |line: &mut Vec<(Style, &str)>, out: &mut Doc| {
            for (style, text) in loosen(line).pieces() {
                out.push(text, style);
            }
            line.clear();
        };
        for (style, piece) in d.pieces() {
            let mut rest = piece;
            while let Some(i) = rest.find(is_break) {
                if i > 0 {
                    line.push((style, &rest[..i]));
                }
                flush(&mut line, &mut out);
                let len = if rest[i..].starts_with("\r\n") { 2 } else { 1 };
                out.push(&rest[i..i + len], Style::PLAIN);
                rest = &rest[i + len..];
            }
            if !rest.is_empty() {
                line.push((style, rest));
            }
        }
        flush(&mut line, &mut out);
        out
    }

    /// Saves and reopens `d`: it must look the same, and saving again must change nothing.
    fn round_trip(d: &Doc) -> String {
        let md = to_markdown(d);
        let back = parse(&md);
        assert_eq!(back, loosened(d), "markdown was {md:?}");
        assert_eq!(to_markdown(&back), md, "a second save changed the file");
        md
    }

    /// Opening and saving a file leaves it as it was.
    fn kept(md: &str) {
        assert_eq!(to_markdown(&parse(md)), md, "{md:?} was rewritten");
    }

    #[test]
    fn a_part_of_a_note_keeps_its_formatting() {
        let doc = parse("---\ncolor: \"#ffd6e7\"\n---\none **two** thréé\n*four*\n");
        assert_eq!(doc.text, "one two thréé\nfour\n");
        assert_eq!(doc.part(0, 1000), doc);
        let part = doc.part(5, 7);
        // Seven bytes would end inside an é.
        assert_eq!(part.text, "wo thr");
        assert_eq!(part.color, doc.color);
        assert_eq!(part.runs.len(), 1);
        assert_eq!((part.runs[0].start, part.runs[0].end), (0, 2));
        assert!(part.runs[0].style.bold);
        assert_eq!(doc.part(doc.text.len(), 5).text, "");
    }

    #[test]
    fn writes_the_readable_markers_from_the_ticket() {
        let mark = Style {
            highlight: Some(DEFAULT_HIGHLIGHT),
            ..Style::PLAIN
        };
        let d = doc(&[
            ("plain ", Style::PLAIN),
            ("bold", bold()),
            (" and ", Style::PLAIN),
            ("italic", italic()),
            (" and ", Style::PLAIN),
            ("marked", mark),
        ]);
        assert_eq!(round_trip(&d), "plain **bold** and *italic* and ==marked==");
    }

    fn strike() -> Style {
        Style {
            strike: true,
            ..Style::PLAIN
        }
    }
    fn underline() -> Style {
        Style {
            underline: true,
            ..Style::PLAIN
        }
    }

    #[test]
    fn crossed_out_and_underlined_text() {
        let both = Style {
            underline: true,
            ..strike()
        };
        let d = doc(&[
            ("buy ", Style::PLAIN),
            ("milk", strike()),
            (" and ", Style::PLAIN),
            ("bread", underline()),
            (" ", Style::PLAIN),
            ("today", both),
        ]);
        assert_eq!(
            round_trip(&d),
            "buy ~~milk~~ and <u>bread</u> <u>~~today~~</u>"
        );
        // Markdown can't cross out an edge space; an underlined one is written as it looks.
        assert_eq!(
            round_trip(&doc(&[("a ", strike()), ("b", Style::PLAIN)])),
            "~~a~~ b"
        );
        assert_eq!(round_trip(&doc(&[(" a ", underline())])), "<u> a </u>");
        // In the middle of a word, and around bold.
        let md = round_trip(&doc(&[
            ("a ", strike()),
            (
                "b",
                Style {
                    bold: true,
                    ..strike()
                },
            ),
            ("c", strike()),
        ]));
        assert_eq!(md, "~~a **b**c~~");
    }

    #[test]
    fn typed_tildes_and_tags_stay_text() {
        for md in [
            "~/.config and ~5 min",
            "a ~~ b",
            "~~~",
            "~one~",
            "~~not closed",
            "<u>not closed",
            "</u>",
            "<ul> <u >",
        ] {
            assert_eq!(parse(md).text, md);
            assert!(parse(md).runs.is_empty(), "{md:?}");
            kept(md);
        }
        assert_eq!(
            round_trip(&doc(&[("~~x~~", Style::PLAIN)])),
            "&#126;&#126;x&#126;&#126;"
        );
        assert_eq!(
            round_trip(&doc(&[("<u>x</u>", Style::PLAIN)])),
            "&#60;u>x</u>"
        );
    }

    #[test]
    fn colour_and_size_use_a_span() {
        let red_big = Style {
            color: Some(0xc62828),
            size: Some(20),
            ..Style::PLAIN
        };
        let d = doc(&[("a ", Style::PLAIN), ("red", red_big)]);
        assert_eq!(
            round_trip(&d),
            "a <span style=\"color: #c62828; font-size: 20px\">red</span>"
        );
    }

    #[test]
    fn nested_and_touching_styles() {
        let bi = Style {
            bold: true,
            italic: true,
            ..Style::PLAIN
        };
        round_trip(&doc(&[("a", bold()), ("b", bi), ("c", italic())]));
        round_trip(&doc(&[("a", italic()), ("b", bold())]));
        round_trip(&doc(&[("a", bi)]));
        assert_eq!(round_trip(&doc(&[("ab", bi)])), "***ab***");
    }

    #[test]
    fn a_space_at_the_edge_of_bold_is_written_outside_it() {
        let md = round_trip(&doc(&[("a", Style::PLAIN), (" b ", bold())]));
        assert_eq!(md, "a **b** ");
        let md = round_trip(&doc(&[("buy ", bold()), ("milk", Style::PLAIN)]));
        assert_eq!(md, "**buy** milk");
        // Between two bold words the space stays bold, so the words share one marker.
        let md = round_trip(&doc(&[("a", bold()), (" ", bold()), ("b", bold())]));
        assert_eq!(md, "**a b**");
        // A highlighted space is visible, so it keeps its highlight.
        let mark = Style {
            highlight: Some(DEFAULT_HIGHLIGHT),
            bold: true,
            ..Style::PLAIN
        };
        let md = round_trip(&doc(&[("a ", mark), ("b", Style::PLAIN)]));
        assert!(md.ends_with("<span style=\"background-color: #ffd54f\"> </span>b"));
    }

    #[test]
    fn italic_around_a_bold_word_stays_markdown() {
        let both = Style {
            bold: true,
            italic: true,
            ..Style::PLAIN
        };
        let md = round_trip(&doc(&[
            ("call ", italic()),
            ("Anna", both),
            (" today", italic()),
        ]));
        assert_eq!(md, "*call **Anna** today*");
        kept("*a **b** c*");
        kept("2 * 3 = **6**");
    }

    #[test]
    fn backslashes_stay_as_typed() {
        for md in [
            "\\\\server\\share\\file.txt",
            "printf(\"a\\\\n\");",
            "C:\\Users\\",
            "ends with \\",
            "a \\ b",
            "regex: \\d+\\*\\.txt",
            "C:\\Users\\me\\*.txt",
            "a \\= b",
            "x \\< y and \\<word\\>",
            "a\\*b",
        ] {
            assert_eq!(parse(md).text, md);
            kept(md);
        }
        // Text with backslashes next to formatting survives.
        round_trip(&doc(&[
            ("a\\", bold()),
            ("\\b", italic()),
            ("\\", Style::PLAIN),
        ]));
        round_trip(&doc(&[("\\*", Style::PLAIN), ("\\", bold())]));
    }

    #[test]
    fn text_that_would_read_as_formatting_is_written_as_references() {
        assert_eq!(round_trip(&doc(&[("*x*", Style::PLAIN)])), "&#42;x&#42;");
        assert_eq!(
            round_trip(&doc(&[("2*3*4", Style::PLAIN), ("!", bold())])),
            "2&#42;3&#42;4**!**"
        );
        // `&amp;` is only read in front of a reference, so URLs and HTML stay as they are.
        for md in ["a=1&amp;b=2", "&lt;b&gt; &nbsp; &#43;", "&", "&amp;"] {
            assert_eq!(parse(md).text, md);
            kept(md);
        }
    }

    #[test]
    fn plain_lines_that_look_like_markdown_are_kept() {
        for md in [
            "* a list item\n* another",
            "== heading ==",
            "price: 5*",
            "** not bold",
            "a == b",
            "x < y and <b>",
            "x\r\n* y\r\n",
        ] {
            kept(md);
        }
    }

    #[test]
    fn two_dashed_lines_at_the_top_are_text() {
        for md in ["---\n---\nhello", "---\r\n---\r\n", "---\n---"] {
            assert_eq!(parse(md).text, md);
            kept(md);
        }
    }

    #[test]
    fn wire_characters_never_reach_the_widget() {
        let d = doc(&[
            (
                "hello\u{1e}world\u{1f} and \u{fffc}more\u{fdd0}",
                Style::PLAIN,
            ),
            ("b", bold()),
        ]);
        let back = from_wire(&to_wire(&d)).unwrap();
        assert_eq!(back.text, "helloworld and moreb");
        assert_eq!(back.runs.len(), 1);
    }

    #[test]
    fn plain_notes_stay_as_they_are() {
        for text in [
            "2 * 3 = 6\n",
            "a=b, x => y\r\nC:\\Users\\me\n",
            "- [ ] eggs\n# Title\n",
            "<b>not html</b> <spaniel>",
            "",
            "\n\n",
        ] {
            let d = parse(text);
            assert_eq!(d.text, text);
            assert!(d.runs.is_empty(), "{text:?} got {:?}", d.runs);
            assert_eq!(to_markdown(&d), text);
        }
    }

    #[test]
    fn tags_around_nothing_stay_text() {
        for (md, text) in [
            ("write <u></u> here", "write <u></u> here"),
            ("**<u></u>**", "<u></u>"),
            ("<u><u></u></u>", "<u></u>"),
        ] {
            let doc = parse(md);
            assert_eq!(doc.text, text);
            assert_eq!(parse(&to_markdown(&doc)), doc);
        }
    }

    #[test]
    fn a_lone_marker_inside_bold_or_highlighted_text_is_text() {
        for (md, text) in [
            ("k **use <u> here**", "k use <u> here"),
            ("k **cd ~~/x**", "k cd ~~/x"),
            ("k ==a ~~b==", "k a ~~b"),
            ("k *a ~~b <u>c*", "k a ~~b <u>c"),
        ] {
            let doc = parse(md);
            assert_eq!(doc.text, text);
            assert_eq!(doc.runs.len(), 1, "{md}");
            assert_eq!(parse(&to_markdown(&doc)), doc);
        }
    }

    #[test]
    fn text_that_looks_like_formatting_is_escaped_and_survives() {
        for text in [
            "**not bold**",
            "*x*",
            "==x==",
            "\\*",
            "a\\",
            "&#42;",
            "&amp;#42;",
            "&amp;amp;#60;",
            "&*x*",
            "<span style=\"color: #ff0000\">x</span>",
            "</span>",
            "***",
            "a**",
            "=",
            "==",
        ] {
            let d = doc(&[(text, Style::PLAIN)]);
            let md = round_trip(&d);
            assert!(parse(&md).runs.is_empty(), "{text:?} -> {md:?}");
        }
    }

    #[test]
    fn unmatched_markers_in_a_file_are_text() {
        let d = parse("a **b and *c");
        assert_eq!(d.text, "a **b and *c");
        assert!(d.runs.is_empty());
        let d = parse("**a\nb**");
        assert_eq!(d.text, "**a\nb**");
        assert!(d.runs.is_empty());
    }

    #[test]
    fn reads_markdown_written_by_hand() {
        let d = parse("**b** *i* ***bi*** ==m== &#42;e&#42; &#60;span&#61;");
        assert_eq!(d.text, "b i bi m *e* <span=");
        let styles: Vec<_> = d
            .runs
            .iter()
            .map(|r| (&d.text[r.start..r.end], r.style))
            .collect();
        assert_eq!(styles[0], ("b", bold()));
        assert_eq!(styles[1], ("i", italic()));
        assert!(styles[2].1.bold && styles[2].1.italic);
        assert_eq!(styles[3].1.highlight, Some(DEFAULT_HIGHLIGHT));
    }

    #[test]
    fn spans_with_other_properties_stay_text() {
        let md = "<span style=\"font-family: Comic Sans\">x</span>";
        let d = parse(md);
        assert_eq!(d.text, md);
        assert_eq!(to_markdown(&d), md);
    }

    #[test]
    fn note_colour_is_front_matter() {
        let d = Doc {
            color: Some(0xffd6e7),
            text: "hi\n".into(),
            runs: vec![],
        };
        let md = round_trip(&d);
        assert_eq!(md, "---\ncolor: \"#ffd6e7\"\n---\nhi\n");
        assert_eq!(
            parse("---\r\ncolor: #ffd6e7\r\n---\r\nhi").color,
            Some(0xffd6e7)
        );
    }

    #[test]
    fn text_that_starts_like_front_matter_stays_text() {
        let d = doc(&[("---\ncolor: \"#ffffff\"\n---\nreal text", Style::PLAIN)]);
        round_trip(&d);
        let d = parse("---\ntitle: x\n---\n");
        assert_eq!(d.text, "---\ntitle: x\n---\n");
        assert_eq!(d.color, None);
        round_trip(&doc(&[("---", Style::PLAIN)]));
        round_trip(&doc(&[("---\n---\n", Style::PLAIN)]));
    }

    #[test]
    fn line_endings_are_kept_and_never_styled() {
        let d = doc(&[("a\r\nb\rc\n", bold())]);
        assert_eq!(d.runs.len(), 3);
        assert_eq!(round_trip(&d), "**a**\r\n**b**\r**c**\n");
    }

    #[test]
    fn wire_round_trip() {
        let d = Doc {
            color: Some(0xd3ecff),
            ..doc(&[
                ("plain\n", Style::PLAIN),
                (
                    "x",
                    Style {
                        bold: true,
                        italic: true,
                        size: Some(26),
                        color: Some(0x1565c0),
                        highlight: Some(0xb9f6ca),
                        ..Style::PLAIN
                    },
                ),
            ])
        };
        assert_eq!(from_wire(&to_wire(&d)).unwrap(), d);
        assert_eq!(from_wire("").unwrap(), Doc::default());
        assert!(from_wire("#zz").is_err());
        assert!(from_wire("\u{1e}q\u{1f}x").is_err());
    }

    #[test]
    fn wire_matches_the_widget() {
        // The same note as widget/tests/richtext.test.mjs's wire test.
        let d = Doc {
            color: Some(0xd3ecff),
            ..doc(&[
                ("plain ", Style::PLAIN),
                ("bold", bold()),
                ("\n", Style::PLAIN),
                (
                    "x",
                    Style {
                        italic: true,
                        underline: true,
                        strike: true,
                        size: Some(20),
                        color: Some(0xc62828),
                        highlight: Some(DEFAULT_HIGHLIGHT),
                        ..Style::PLAIN
                    },
                ),
            ])
        };
        assert_eq!(
            to_wire(&d),
            "#d3ecff\u{1e}\u{1f}plain \u{1e}b\u{1f}bold\u{1e}\u{1f}\n\u{1e}i,u,x,s20,c#c62828,h#ffd54f\u{1f}x"
        );
    }

    /// A small random generator, so the round trip is checked on many odd documents without
    /// another dependency.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn pick<T: Copy>(&mut self, items: &[T]) -> T {
            items[(self.next() % items.len() as u64) as usize]
        }
    }

    #[test]
    fn any_document_survives_a_save_and_reload() {
        let mut rng = Rng(0x9e3779b97f4a7c15);
        let chars = [
            "a", "b", " ", "*", "**", "=", "==", "\\", "<", "<span", "</span>", ">", "\n", "\r\n",
            "é", "🙂", "_", "#", "-", "---\n", "\"", "\\\\", "\\*", "\t", "&", "&#42;", "&amp;",
            "#42;", "amp;", "&#60;", "~", "~~", "<u>", "</u>", "&#126;",
        ];
        let styles = [
            Style::PLAIN,
            bold(),
            italic(),
            Style {
                bold: true,
                italic: true,
                ..Style::PLAIN
            },
            Style {
                highlight: Some(DEFAULT_HIGHLIGHT),
                ..Style::PLAIN
            },
            Style {
                highlight: Some(0xb9f6ca),
                bold: true,
                ..Style::PLAIN
            },
            Style {
                color: Some(0xc62828),
                ..Style::PLAIN
            },
            Style {
                size: Some(26),
                italic: true,
                ..Style::PLAIN
            },
            strike(),
            underline(),
            Style {
                bold: true,
                underline: true,
                color: Some(0x1565c0),
                ..strike()
            },
        ];
        for _ in 0..20_000 {
            let mut d = Doc::default();
            if rng.next().is_multiple_of(4) {
                d.color = Some((rng.next() & 0xff_ffff) as u32);
            }
            for _ in 0..rng.next() % 8 {
                let mut piece = String::new();
                for _ in 0..1 + rng.next() % 4 {
                    piece.push_str(rng.pick(&chars));
                }
                d.push(&piece, rng.pick(&styles));
            }
            round_trip(&d);
            assert_eq!(from_wire(&to_wire(&d)).unwrap(), d);
            // A file written by hand from the same pieces opens and saves without loss of
            // text, and a second save keeps the first one's file.
            let md: String = d.text.clone();
            let opened = parse(&md);
            assert_eq!(
                to_markdown(&parse(&to_markdown(&opened))),
                to_markdown(&opened)
            );
        }
    }
}
