//! What a release brings, in short lines: the list items of its notes.
//!
//! The notes are Markdown out of the release feed. Unlike the files of a
//! release they are not signed, so nothing is decided by them and all that
//! comes out of here is a limited number of plain, short lines.

/// How much of a release's notes is read, in bytes.
const MOST_TEXT: usize = 64 * 1024;
/// How much of one item is read, in characters: its beginning is what counts.
const MOST_RAW: usize = 1000;
/// How long a line is, in characters.
const MOST_CHARS: usize = 240;
/// How many lines one release has.
pub const MOST_ITEMS: usize = 20;
/// How deep links and the like are followed into each other.
const MOST_DEPTH: u8 = 4;

/// Stands for an issue number or an address until the words around it are
/// tidied. The notes themselves cannot contain it: it is a control character.
const REFERENCE: char = '\u{1}';

/// One line for each item of the lists in `body`: the bold text that it begins
/// with, or else its first sentence. Lists about what was tested or is known
/// not to work are left out, and so are the lists in other lists.
pub fn items(body: &str) -> Vec<String> {
    let text: String = start_of(body, MOST_TEXT)
        .chars()
        .filter_map(|c| if c == '\n' { Some(c) } else { shown(c) })
        .collect();
    let text = without_comments(&with_spaces(&text));
    let mut items = Items::default();
    let mut block = None::<Block>;
    // Where the text of the open list item begins.
    let mut list = None::<usize>;
    // The level of the heading whose lists are left out.
    let mut skip = None::<usize>;
    // The last line of an open paragraph that is in no list.
    let mut above = None::<&str>;
    for line in text.lines() {
        if items.done.len() >= MOST_ITEMS {
            return items.done;
        }
        let rest = line.trim_start();
        let indent = line.len() - rest.len();
        let rest = rest.trim_end();
        if let Some(open) = &block {
            if open.ends(rest) {
                block = None;
            }
            continue;
        }
        let paragraph = above.take();
        if rest.is_empty() {
            items.end();
            continue;
        }
        let nested = list.is_some_and(|column| indent >= column);
        // Four spaces make code of a line that is in no list.
        if indent > 3 && list.is_none() && paragraph.is_none() {
            continue;
        }
        if let Some(open) = Block::begins(rest) {
            items.end();
            block = (!open.is_one_line(rest)).then_some(open);
            continue;
        }
        let underlined = paragraph.and_then(|title| {
            let level = match rest.trim_start_matches('=') {
                "" => 1,
                _ if rest.trim_start_matches('-').is_empty() => 2,
                _ => return None,
            };
            Some((level, title))
        });
        if let Some((level, title)) = underlined.or_else(|| heading(rest)) {
            items.end();
            if !nested {
                list = None;
                begin_section(&mut skip, level, title);
            }
            continue;
        }
        if is_rule(rest) {
            items.end();
            if !nested {
                list = None;
            }
            continue;
        }
        // In a paragraph, "11. of December" is a line like any other.
        let marker = marker(rest).filter(|m| paragraph.is_none() || m.begins_list);
        if let Some(marker) = marker {
            items.end();
            if nested {
                continue;
            }
            list = Some(indent + marker.width);
            let content = rest[marker.width.min(rest.len())..].trim_start();
            if let Some(open) = Block::begins(content) {
                block = (!open.is_one_line(content)).then_some(open);
            } else if skip.is_none() && is_text(content) {
                items.open = Some(content.to_string());
            }
        } else if items.open.is_some() {
            if rest.starts_with(['>', '|']) {
                items.end();
            } else {
                items.more(rest);
            }
        } else if !nested {
            list = None;
            above = Some(rest);
            // Some notes have a line such as "**Tested**" or "Known issues:"
            // for a heading.
            let bold = rest.starts_with("**") && rest.ends_with("**");
            if paragraph.is_none() && (bold || rest.ends_with(':')) {
                begin_section(&mut skip, 7, rest);
            }
        }
    }
    items.end();
    items.done.truncate(MOST_ITEMS);
    items.done
}

#[derive(Default)]
struct Items {
    done: Vec<String>,
    /// The Markdown of the item that is being read.
    open: Option<String>,
}

impl Items {
    fn more(&mut self, line: &str) {
        if let Some(open) = &mut self.open {
            if open.len() < MOST_RAW * 4 {
                open.push(' ');
                open.push_str(line);
            }
        }
    }

    fn end(&mut self) {
        let item = self.open.take().and_then(|raw| item(&raw));
        if let Some(item) = item.filter(|item| !self.done.contains(item)) {
            self.done.push(item);
        }
    }
}

/// Lines that are not read as Markdown until one that ends them.
enum Block {
    Fence(char, usize),
    Tag(&'static str),
}

impl Block {
    fn begins(line: &str) -> Option<Self> {
        for mark in ['`', '~'] {
            let info = line.trim_start_matches(mark);
            let count = line.len() - info.len();
            if count >= 3 && !(mark == '`' && info.contains('`')) {
                return Some(Self::Fence(mark, count));
            }
        }
        ["pre", "script", "style", "textarea"]
            .into_iter()
            .find(|tag| {
                line.strip_prefix('<')
                    .and_then(|line| line.get(..tag.len()))
                    .is_some_and(|name| name.eq_ignore_ascii_case(tag))
                    && !line[tag.len() + 1..].starts_with(|c: char| c.is_alphanumeric())
            })
            .map(Self::Tag)
    }

    fn is_one_line(&self, line: &str) -> bool {
        matches!(self, Self::Tag(_)) && self.ends(line)
    }

    fn ends(&self, line: &str) -> bool {
        match self {
            Self::Fence(mark, count) => {
                line.len() >= *count && line.trim_start_matches(*mark).is_empty()
            }
            Self::Tag(tag) => line.to_ascii_lowercase().contains(&format!("</{tag}")),
        }
    }
}

fn heading(line: &str) -> Option<(usize, &str)> {
    let title = line.trim_start_matches('#');
    let level = line.len() - title.len();
    let is_heading = (1..=6).contains(&level) && (title.is_empty() || title.starts_with(' '));
    is_heading.then_some((level, title))
}

/// `---`, `***` or `* * *`.
fn is_rule(line: &str) -> bool {
    ['-', '*', '_'].iter().any(|mark| {
        line.chars().filter(|c| c == mark).count() >= 3
            && line.chars().all(|c| c == *mark || c == ' ')
    })
}

struct Marker {
    /// Of the bullet or the number and the space after it.
    width: usize,
    /// Whether it can begin a list right under a paragraph.
    begins_list: bool,
}

fn marker(line: &str) -> Option<Marker> {
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let mark = match digits {
        0 if line.starts_with(['-', '*', '+']) => 1,
        1..=9 if line[digits..].starts_with(['.', ')']) => digits + 1,
        _ => return None,
    };
    let content = &line[mark..];
    let space = content.len() - content.trim_start().len();
    let begins_list = digits == 0 || line[..digits].parse() == Ok(1);
    match space {
        0 if !content.is_empty() => None,
        // More than four spaces after a bullet are code in the item.
        1..=4 => Some(Marker {
            width: mark + space,
            begins_list,
        }),
        _ => Some(Marker {
            width: mark + 1,
            begins_list,
        }),
    }
}

/// Whether an item begins with text and not with a heading, a table, a
/// quotation or another list.
fn is_text(content: &str) -> bool {
    !content.is_empty()
        && !content.starts_with(['>', '|'])
        && heading(content).is_none()
        && marker(content).is_none()
}

fn begin_section(skip: &mut Option<usize>, level: usize, title: &str) {
    if skip.is_none_or(|skipped| level <= skipped) {
        *skip = is_left_out(title).then_some(level);
    }
}

/// Whether a heading is over what was checked or what does not work, and not
/// over what is new.
fn is_left_out(title: &str) -> bool {
    let title = title.to_lowercase();
    let mut words = title
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty());
    let first = words.clone().next().unwrap_or_default();
    ["checked", "checks", "known", "tests"].contains(&first)
        || words.any(|word| {
            [
                "evidence",
                "tested",
                "testing",
                "untested",
                "validated",
                "validation",
                "verification",
                "verified",
            ]
            .contains(&word)
        })
}

/// One item's Markdown as a line of plain text.
fn item(raw: &str) -> Option<String> {
    let raw = ["[ ] ", "[x] ", "[X] "]
        .iter()
        .find_map(|task| raw.strip_prefix(task))
        .unwrap_or(raw)
        .trim_start();
    let raw: Vec<char> = raw.chars().take(MOST_RAW).collect();
    let line = leading_bold(&raw)
        .map(|bold| tidy(&plain(bold, 0)))
        .filter(|line| has_words(line))
        .unwrap_or_else(|| first_sentence(&tidy(&plain(&raw, 0))));
    let line = line.trim_end_matches([',', ';', ':', ' ']);
    // Some begin with a sentence and some with a name: in a list neither has a
    // full stop.
    let line = line
        .strip_suffix('.')
        .filter(|line| !line.ends_with('.'))
        .unwrap_or(line);
    has_words(line).then(|| shorten(line, MOST_CHARS))
}

fn has_words(line: &str) -> bool {
    line.contains(char::is_alphanumeric)
}

/// The text in the bold marks that `text` begins with.
fn leading_bold(text: &[char]) -> Option<&[char]> {
    let mark = *text.first().filter(|c| ['*', '_'].contains(c))?;
    if text.get(1) != Some(&mark) || text.get(2)?.is_whitespace() {
        return None;
    }
    let mut at = 2;
    while at < text.len() {
        match text[at] {
            '\\' => at += 2,
            '`' => at = code(text, at).map_or(at + 1, |(_, end)| end),
            c if c == mark && text.get(at + 1) == Some(&mark) && at > 2 => {
                return (!text[at - 1].is_whitespace()).then_some(&text[2..at]);
            }
            _ => at += 1,
        }
    }
    None
}

/// The code span that begins at `at`, and where the text after it begins.
fn code(text: &[char], at: usize) -> Option<(&[char], usize)> {
    let run = |from: usize| text[from..].iter().take_while(|c| **c == '`').count();
    let marks = run(at);
    let begin = at + marks;
    let mut end = begin;
    while end < text.len() {
        match run(end) {
            0 => end += 1,
            n if n == marks => return Some((&text[begin..end], end + n)),
            n => end += n,
        }
    }
    None
}

/// Where the bracket at `at` is closed.
fn closed(text: &[char], at: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0;
    let mut i = at;
    while i < text.len() {
        match text[i] {
            '\\' => i += 1,
            c if c == open => depth += 1,
            c if c == close => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => (),
        }
        i += 1;
    }
    None
}

/// The text without the marks of Markdown and HTML. Of a link its text stays,
/// of a picture nothing.
fn plain(text: &[char], depth: u8) -> String {
    let mut out = String::new();
    let mut at = 0;
    while at < text.len() {
        let c = text[at];
        let next = text.get(at + 1).copied();
        match c {
            '\\' if next.is_some_and(|c| c.is_ascii_punctuation()) => {
                out.extend(next);
                at += 2;
            }
            '`' => {
                if let Some((inside, end)) = code(text, at) {
                    out.extend(inside);
                    at = end;
                } else {
                    at += 1;
                }
            }
            '!' if next == Some('[') => match link(text, at + 1) {
                Some((_, end)) => at = end,
                None => {
                    out.push(c);
                    at += 1;
                }
            },
            '[' => match link(text, at) {
                Some((inside, end)) => {
                    if depth < MOST_DEPTH && inside.first() != Some(&'^') {
                        out.push_str(&plain(inside, depth + 1));
                    }
                    at = end;
                }
                None => {
                    out.push(c);
                    at += 1;
                }
            },
            '<' => {
                let is_tag =
                    next.is_some_and(|c| c.is_ascii_alphabetic() || ['/', '!', '?'].contains(&c));
                match text[at..].iter().position(|c| *c == '>') {
                    Some(end) if is_tag => {
                        let tag: String = text[at + 1..at + end].iter().collect();
                        at += end + 1;
                        let tag = tag.to_ascii_lowercase();
                        let name = tag
                            .split(|c: char| !c.is_ascii_alphanumeric())
                            .next()
                            .unwrap_or_default();
                        match name {
                            "br" => out.push(' '),
                            // What is in these is not text.
                            "script" | "style" => {
                                at += text[at..]
                                    .windows(2)
                                    .position(|pair| pair == ['<', '/'])
                                    .unwrap_or(text.len() - at);
                            }
                            _ => (),
                        }
                    }
                    _ => {
                        out.push(c);
                        at += 1;
                    }
                }
            }
            '&' => {
                if let Some((decoded, end)) = entity(text, at) {
                    out.extend(shown(decoded));
                    at = end;
                } else {
                    out.push(c);
                    at += 1;
                }
            }
            '*' | '_' | '~' => {
                let run = text[at..].iter().take_while(|x| **x == c).count();
                let before = at.checked_sub(1).map(|i| text[i]);
                let after = text.get(at + run).copied();
                at += run;
                let around = |is: fn(char) -> bool, at_edge: bool| {
                    before.map_or(at_edge, is) && after.map_or(at_edge, is)
                };
                // "2 * 3", "5*3", "a_name" and "~/games" mean what they say.
                let stays = around(char::is_whitespace, true)
                    || match c {
                        '*' => around(|c| c.is_ascii_digit(), false),
                        '_' => around(char::is_alphanumeric, false),
                        _ => run == 1,
                    };
                if stays {
                    out.extend(std::iter::repeat_n(c, run));
                }
            }
            _ => {
                out.push(c);
                at += 1;
            }
        }
    }
    out
}

/// The text of the link whose bracket is at `at`, and where the text after the
/// link begins. Brackets without an address are no link, but for a footnote.
fn link(text: &[char], at: usize) -> Option<(&[char], usize)> {
    let end = closed(text, at, '[', ']')?;
    let inside = &text[at + 1..end];
    match text.get(end + 1) {
        Some('(') => Some((inside, closed(text, end + 1, '(', ')')? + 1)),
        Some('[') => Some((inside, closed(text, end + 1, '[', ']')? + 1)),
        _ => (inside.first() == Some(&'^')).then_some((inside, end + 1)),
    }
}

/// The character that the entity at `at` stands for, and where it ends.
fn entity(text: &[char], at: usize) -> Option<(char, usize)> {
    let length = text[at..].iter().take(12).position(|c| *c == ';')?;
    let name: String = text[at + 1..at + length].iter().collect();
    let decoded = if let Some(number) = name.strip_prefix('#') {
        let number = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16),
            None => number.parse(),
        };
        char::from_u32(number.ok()?).unwrap_or('\u{fffd}')
    } else {
        match name.as_str() {
            "amp" => '&',
            "apos" => '\'',
            "bull" => '•',
            "copy" => '©',
            "gt" => '>',
            "hellip" => '…',
            "larr" => '←',
            "ldquo" => '“',
            "lsquo" => '‘',
            "lt" => '<',
            "mdash" => '—',
            "middot" => '·',
            "nbsp" => ' ',
            "ndash" => '–',
            "quot" => '"',
            "rarr" => '→',
            "rdquo" => '”',
            "reg" => '®',
            "rsquo" => '’',
            "times" => '×',
            "trade" => '™',
            _ => return None,
        }
    };
    Some((decoded, at + length + 1))
}

/// Whole words with one space between them, without issue numbers, addresses
/// and what introduces them ("(Refs #58)", "by @somebody in …").
fn tidy(text: &str) -> String {
    let text = marked(text);
    let mut out: Vec<String> = Vec::new();
    // What stood around the references since the last word.
    let mut around = None::<String>;
    let mut joining = None::<&str>;
    for word in text.split_whitespace() {
        if word.contains(REFERENCE) {
            let mut lead: String = word.chars().take_while(|c| *c != REFERENCE).collect();
            if around.is_none() {
                lead.insert_str(0, &introduction(&mut out));
            }
            joining = None;
            let around = around.get_or_insert_default();
            around.push_str(&lead);
            around.extend(
                word.chars()
                    .skip_while(|c| *c != REFERENCE)
                    .filter(|c| *c != REFERENCE),
            );
            continue;
        }
        if around.is_some() && joining.is_none() && ["and", "&", "·", "or"].contains(&word) {
            joining = Some(word);
            continue;
        }
        let prefix = around.take().map(|around| close(&mut out, &around));
        out.extend(joining.take().map(str::to_string));
        out.push(prefix.unwrap_or_default() + word);
    }
    if let Some(around) = around {
        close(&mut out, &around);
    }
    if let [.., by, name] = &out[..] {
        if by == "by" && name.starts_with('@') {
            out.truncate(out.len() - 2);
        }
    }
    while out
        .last()
        .is_some_and(|word| ["-", "–", "—", "·", "|", ":"].contains(&word.as_str()))
    {
        out.pop();
    }
    out.join(" ")
}

/// Take the words off that only introduce a reference. Returns the bracket
/// that they began with.
fn introduction(out: &mut Vec<String>) -> String {
    while let Some(last) = out.last() {
        let word = last.trim_start_matches(['(', '[']);
        let bracket = last[..last.len() - word.len()].to_string();
        let is_first = !bracket.is_empty()
            || out
                .len()
                .checked_sub(2)
                .is_none_or(|before| out[before].ends_with(['.', ',', ';', ':']));
        let introduces = match word.trim_end_matches(':').to_lowercase().as_str() {
            "ref" | "refs" | "see" | "issue" | "issues" | "pr" | "prs" | "in" | "at" | "via" => {
                true
            }
            "fix" | "fixes" | "fixed" | "close" | "closes" | "closed" | "resolves" => is_first,
            _ => false,
        };
        if !introduces {
            break;
        }
        out.pop();
        if !bracket.is_empty() {
            return bracket;
        }
    }
    String::new()
}

/// Put what is left around a reference to the last word. Returns what belongs
/// to the next one.
fn close(out: &mut [String], around: &str) -> String {
    let mut rest = around.to_string();
    for (open, close) in [('(', ')'), ('[', ']')] {
        if let Some(begin) = rest.find(open) {
            let Some(end) = rest[begin..].find(close) else {
                return open.to_string();
            };
            rest.replace_range(begin..=begin + end, "");
        }
    }
    if let (Some(last), Some(mark)) = (out.last_mut(), rest.chars().next()) {
        if !last.ends_with(|c: char| ".,;:!?".contains(c)) {
            last.push(mark);
        }
    }
    String::new()
}

/// The text with `REFERENCE` for each issue number and each address.
fn marked(text: &str) -> String {
    let mut out = String::new();
    for word in text.split_whitespace() {
        out.push(' ');
        let lower = word.to_ascii_lowercase();
        let address = ["http://", "https://", "www."]
            .iter()
            .filter_map(|scheme| lower.find(scheme))
            .min();
        if let Some(address) = address {
            let end = word.trim_end_matches(|c: char| ".,;:!?)]}>\"'".contains(c));
            out.push_str(&word[..address]);
            out.push(REFERENCE);
            out.push_str(&word[end.len().max(address)..]);
            continue;
        }
        let mut rest = word;
        while let Some(at) = rest.find('#') {
            let (before, after) = (&rest[..at], &rest[at + 1..]);
            let digits = after.bytes().take_while(u8::is_ascii_digit).count();
            // "owner/repository#12" is one reference.
            let attached = before
                .trim_end_matches(|c: char| c.is_ascii_alphanumeric() || "-_./".contains(c))
                .len();
            let repository = &before[attached..];
            let is_reference = digits > 0
                && !after[digits..].starts_with(char::is_alphanumeric)
                && (repository.is_empty() || repository.contains('/'));
            if is_reference {
                out.push_str(&before[..attached]);
                out.push(REFERENCE);
                rest = &after[digits..];
            } else {
                out.push_str(before);
                out.push('#');
                rest = after;
            }
        }
        out.push_str(rest);
    }
    out
}

fn first_sentence(text: &str) -> String {
    let words: Vec<&str> = text.split(' ').collect();
    let end = words.windows(2).position(|pair| {
        let word = pair[0].trim_end_matches(['"', '\'', ')', ']', '”', '’', '»']);
        let next = pair[1].trim_start_matches(['"', '\'', '(', '[', '“', '‘', '«']);
        let short = [
            "e.g.", "i.e.", "vs.", "cf.", "approx.", "mr.", "mrs.", "dr.",
        ]
        .contains(&word.trim_start_matches('(').to_lowercase().as_str());
        // "N. Sane Trilogy"
        let initial = word.len() == 2 && word.starts_with(|c: char| c.is_ascii_uppercase());
        word.ends_with(['.', '!', '?', '…'])
            && !(short || initial)
            && !next.starts_with(|c: char| c.is_lowercase())
    });
    words[..end.map_or(words.len(), |end| end + 1)].join(" ")
}

fn shorten(line: &str, most: usize) -> String {
    let Some((cut, _)) = line.char_indices().nth(most) else {
        return line.to_string();
    };
    let kept = &line[..cut];
    let kept = kept.rsplit_once(' ').map_or(kept, |(kept, _)| kept);
    // One endless word is cut in the middle.
    let kept = if kept.len() * 2 < cut {
        &line[..cut]
    } else {
        kept
    };
    format!("{}…", kept.trim_end_matches([',', ';', ':', '.', ' ']))
}

/// The character as it may be shown: none for one that only controls how the
/// text around it looks, such as a change of the writing direction.
fn shown(c: char) -> Option<char> {
    match c {
        '\t' => Some(c),
        '\u{2028}' | '\u{2029}' => Some(' '),
        c if c.is_control() => None,
        '\u{ad}'
        | '\u{34f}'
        | '\u{61c}'
        | '\u{115f}'
        | '\u{1160}'
        | '\u{180e}'
        | '\u{200b}'
        | '\u{200e}'
        | '\u{200f}'
        | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}'
        | '\u{3164}'
        | '\u{feff}'
        | '\u{ffa0}'
        | '\u{fff9}'..='\u{fffc}'
        | '\u{e0000}'..='\u{e007f}' => None,
        c if c.is_whitespace() => Some(' '),
        c => Some(c),
    }
}

/// The first `most` bytes, or fewer when a character is in the way.
pub fn start_of(text: &str, most: usize) -> &str {
    let mut end = most.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The text with spaces for its tabs: at the beginning of a line up to the next
/// fourth column, as many as make a list part of another one.
fn with_spaces(text: &str) -> String {
    let mut out = String::new();
    // The column in the white space that a line begins with.
    let mut column = Some(0);
    for c in text.chars() {
        let spaces = if c == '\t' {
            column.map_or(1, |column| 4 - column % 4)
        } else {
            out.push(c);
            0
        };
        out.extend(std::iter::repeat_n(' ', spaces));
        column = match c {
            '\n' => Some(0),
            '\t' => column.map(|column| column + spaces),
            ' ' => column.map(|column| column + 1),
            _ => None,
        };
    }
    out
}

fn without_comments(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(begin) = rest.find("<!--") {
        let Some(end) = rest[begin..].find("-->") else {
            // At the beginning of a line it hides all that follows.
            let before = &rest[..begin];
            if before
                .rsplit('\n')
                .next()
                .unwrap_or(before)
                .trim()
                .is_empty()
            {
                rest = before;
            }
            break;
        };
        out.push_str(&rest[..begin]);
        rest = &rest[begin + end + 3..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests;
