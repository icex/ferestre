//! A crash report someone can file with one click: a GitHub "new issue"
//! link with the title and body filled in.
//!
//! Nothing is sent by Ferestre. The link opens in the browser, where the
//! person reads what is in it and presses Submit themselves, signed in to
//! their own GitHub account. So no token is stored, and nobody files a report
//! they have not seen.
//!
//! What goes in: the game's name and product id, how it ended, Ferestre's
//! version, the distribution, kernel, CPU, GPU and desktop, and the last lines
//! of the launch log. What never goes in: the user name and home folder,
//! the gamertag and XUID, e-mail addresses, tokens and anything else that
//! looks like a secret. [`redact`] removes those from every line, log
//! included, before the link is made.

use std::path::Path;

/// Where reports go.
pub const NEW_ISSUE: &str = "https://github.com/icex/ferestre/issues/new";

/// GitHub refuses very long links, and browsers cut them; this keeps the
/// whole link under about 8 KB, dropping the oldest log lines first.
const MAX_URL: usize = 7_500;

/// What kind of report.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Kind {
    /// The game crashed or could not start: Ferestre noticed.
    #[default]
    Crash,
    /// The person reports a problem from the game's menu.
    Problem,
    /// The person says the game plays: a request to list it as playable.
    Playable,
}

/// What is known about one game and what happened to it.
#[derive(Debug, Clone, Default)]
pub struct Crash {
    pub kind: Kind,
    pub name: String,
    pub product_id: String,
    /// The runtime it runs with, when Ferestre starts it.
    pub runtime: Option<String>,
    /// The program inside its folder.
    pub executable: Option<String>,
    /// "exited with code 3", "was killed by signal 11".
    pub how: String,
    /// The reason the launch log gave, if it gave one.
    pub reason: Option<String>,
    pub ferestre_version: String,
    /// The launch log's last lines, oldest first.
    pub log: Vec<String>,
}

/// Words that are never to appear in a report, besides the patterns
/// [`redact`] always removes: the user name, the gamertag, the XUID.
#[derive(Debug, Clone, Default)]
pub struct Private {
    pub home: Option<String>,
    pub words: Vec<String>,
}

impl Private {
    /// This machine's: the home folder and user name, and the signed-in
    /// accounts' gamertags and XUIDs from the account cache.
    pub fn here(state_dir: &Path) -> Private {
        let home = std::env::var("HOME").ok().filter(|h| h.len() > 1);
        let mut words: Vec<String> = Vec::new();
        for key in ["USER", "LOGNAME"] {
            words.extend(std::env::var(key).ok());
        }
        if let Some(home) = &home {
            words.extend(
                Path::new(home)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned()),
            );
        }
        let mut accounts = vec![crate::account::load_cache(state_dir)];
        if let Ok(dir) = std::fs::read_dir(state_dir.join("accounts")) {
            for entry in dir.flatten() {
                accounts.push(crate::account::load_cache(&entry.path()));
            }
        }
        for account in accounts.into_iter().flatten() {
            words.push(account.gamertag.clone());
            words.push(account.xuid.clone());
        }
        words.retain(|w| w.chars().count() >= 3);
        words.sort();
        words.dedup();
        // Longest first, so a gamertag that contains the user name is
        // removed whole.
        words.sort_by_key(|w| std::cmp::Reverse(w.len()));
        Private { home, words }
    }
}

/// `text` with personal data replaced by placeholders.
pub fn redact(text: &str, private: &Private) -> String {
    let mut out = strip_ansi(text);
    if let Some(home) = &private.home {
        out = out.replace(home.as_str(), "~");
    }
    for word in &private.words {
        out = replace_word(&out, word, "<private>");
    }
    out = redact_secrets(&out);
    out
}

fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Every occurrence of `word`, case ignored, that is not part of a longer
/// word.
/// One character, case folded: lowercased, and the final sigma as any other
/// (`str::to_lowercase` would make a word-final Σ into ς, a lone `char` σ).
fn fold(c: char) -> impl Iterator<Item = char> {
    c.to_lowercase().map(|c| if c == 'ς' { 'σ' } else { c })
}

fn replace_word(text: &str, word: &str, with: &str) -> String {
    // Folded one character at a time, the same way as the text below.
    let needle: String = word.chars().flat_map(fold).collect();
    if needle.is_empty() {
        return text.to_string();
    }
    // The text lowercased in full Unicode, and for each byte of it the
    // original character it came from: lowercasing can change a character's
    // length, so the offsets are mapped back rather than assumed.
    let mut lower = String::with_capacity(text.len());
    let mut origin: Vec<(usize, usize)> = Vec::with_capacity(text.len());
    for (at, c) in text.char_indices() {
        let before = lower.len();
        lower.extend(fold(c));
        origin.extend(std::iter::repeat_n(
            (at, at + c.len_utf8()),
            lower.len() - before,
        ));
    }
    let is_word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    let mut out = String::with_capacity(text.len());
    let (mut copied, mut from) = (0, 0);
    while let Some(found) = lower[from..].find(&needle) {
        let (lo_start, lo_end) = (from + found, from + found + needle.len());
        from = lo_end;
        let start = origin[lo_start].0;
        let end = origin[lo_end - 1].1;
        // Only whole characters, and only a whole word.
        if start < copied
            || is_word(text[..start].chars().next_back())
            || is_word(text[end..].chars().next())
        {
            continue;
        }
        out.push_str(&text[copied..start]);
        out.push_str(with);
        copied = end;
    }
    out.push_str(&text[copied..]);
    out
}

/// Tokens, e-mail addresses, `key=value` secrets and long ids, by shape.
fn redact_secrets(text: &str) -> String {
    const SECRET_KEYS: [&str; 12] = [
        "token",
        "auth",
        "password",
        "passwd",
        "secret",
        "session",
        "ticket",
        "cookie",
        "key",
        "obfuscationid",
        "xuid",
        "gamertag",
    ];
    let mut out = String::with_capacity(text.len());
    // Split on whitespace, keeping it, and judge each word.
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        if !word.is_empty() {
            out.push_str(&redact_word(word, &SECRET_KEYS));
            word.clear();
        }
    };
    for c in text.chars() {
        if c.is_whitespace()
            || matches!(
                c,
                '"' | '\'' | ',' | ';' | '(' | ')' | '[' | ']' | '{' | '}'
            )
        {
            flush(&mut word, &mut out);
            out.push(c);
        } else {
            word.push(c);
        }
    }
    flush(&mut word, &mut out);
    out
}

fn redact_word(word: &str, secret_keys: &[&str]) -> String {
    // key=value and key:value, where the key names a secret.
    for sep in ['=', ':'] {
        if let Some((key, value)) = word.split_once(sep) {
            let k = key.trim_start_matches('-').to_ascii_lowercase();
            if !value.is_empty() && secret_keys.iter().any(|s| k.contains(s)) {
                return format!("{key}{sep}<redacted>");
            }
        }
    }
    if word.contains('@') && word.contains('.') && !word.starts_with('@') {
        let (local, domain) = word.split_once('@').unwrap_or_default();
        if !local.is_empty() && domain.contains('.') {
            return "<email>".into();
        }
    }
    let digits = word.chars().filter(char::is_ascii_digit).count();
    let longest_digits = word
        .split(|c: char| !c.is_ascii_digit())
        .map(str::len)
        .max()
        .unwrap_or(0);
    // XUIDs (16 digits) and other account numbers.
    if longest_digits >= 15 {
        return "<id>".into();
    }
    // A JWT, a base64 token, a long hex device id.
    let token_chars = word
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+' | '/' | '='));
    let mixed = word.chars().any(|c| c.is_ascii_uppercase())
        && word.chars().any(|c| c.is_ascii_lowercase())
        && digits > 0;
    let is_path = word.contains('/') && !word.contains("//") && word.matches('/').count() > 1;
    if token_chars && !is_path && word.len() >= 40 && (mixed || word.matches('.').count() == 2) {
        return "<token>".into();
    }
    // A long hex id: a device id, a profile hash, also as one folder of a
    // path.
    // Two with a line between them are an XUID and a game, as in the name of a
    // folder with saves.
    let hex = |part: &str| {
        part.len() >= 32
            && part
                .chars()
                .all(|c| c.is_ascii_hexdigit() || matches!(c, '-' | '_'))
    };
    word.split('/')
        .map(|part| if hex(part) { "<hex>" } else { part })
        .collect::<Vec<_>>()
        .join("/")
}

/// The end of a game's last run, oldest line first: the game's own launch
/// log (`<games>/<slug>-launch.log`, where Wine says what went wrong) when
/// there is one, else the window's record of the launch
/// (`<state>/launches/<ID>.stderr`). Runs of one repeated line become that
/// line once, with a count, so the link has room for lines that differ.
pub fn last_run_log(
    paths: &crate::paths::Paths,
    recipe: Option<&crate::recipe::Recipe>,
    product_id: &str,
    lines: usize,
) -> Vec<String> {
    let game_log = recipe.and_then(|r| paths.log_file(r).ok());
    let window_log = paths
        .state_dir()
        .join("launches")
        .join(format!("{}.stderr", product_id.to_ascii_uppercase()));
    let tail = game_log
        .iter()
        .chain(std::iter::once(&window_log))
        .map(|path| tail(path, lines))
        .find(|tail| !tail.is_empty())
        .unwrap_or_default();
    collapse_repeats(tail)
}

/// The last `count` lines of a file, reading no more than its last 256 KiB.
fn tail(path: &Path, count: usize) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    const WINDOW: u64 = 256 * 1024;
    let Ok(mut file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(WINDOW);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut bytes = Vec::new();
    if file.read_to_end(&mut bytes).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&bytes);
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    // A cut line at the start of the window is half a line.
    if start > 0 && !lines.is_empty() {
        lines.remove(0);
    }
    let skip = lines.len().saturating_sub(count);
    lines.split_off(skip)
}

fn collapse_repeats(lines: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut repeats = 0usize;
    for line in lines {
        if out.last() == Some(&line) {
            repeats += 1;
            continue;
        }
        if repeats > 0 {
            if let Some(last) = out.last_mut() {
                last.push_str(&format!("  (×{})", repeats + 1));
            }
        }
        repeats = 0;
        out.push(line);
    }
    if repeats > 0 {
        if let Some(last) = out.last_mut() {
            last.push_str(&format!("  (×{})", repeats + 1));
        }
    }
    out
}

/// The machine, described without naming anyone: distribution, kernel,
/// CPU, GPU and desktop.
pub fn system_lines() -> Vec<(String, String)> {
    let read = |path: &str| std::fs::read_to_string(path).ok();
    let mut lines = Vec::new();
    let distro = crate::client_deps::os_release_path();
    if let Ok(text) = std::fs::read_to_string(distro) {
        if let Some(name) = text.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=")) {
            lines.push(("Distribution".into(), name.trim_matches('"').to_string()));
        }
    }
    if let Some(kernel) = read("/proc/sys/kernel/osrelease") {
        lines.push(("Kernel".into(), kernel.trim().to_string()));
    }
    if let Some(cpu) = read("/proc/cpuinfo").and_then(|t| {
        t.lines()
            .find_map(|l| l.strip_prefix("model name"))
            .and_then(|l| l.split_once(':'))
            .map(|(_, v)| v.trim().to_string())
    }) {
        lines.push(("CPU".into(), cpu));
    }
    if let Ok(output) = std::process::Command::new("lspci").output() {
        let gpus: Vec<String> = String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter(|l| l.contains("VGA") || l.contains("3D controller") || l.contains("Display"))
            .filter_map(|l| l.split_once(": ").map(|(_, gpu)| gpu.trim().to_string()))
            .collect();
        if !gpus.is_empty() {
            lines.push(("GPU".into(), gpus.join("; ")));
        }
    }
    let desktop = [
        std::env::var("XDG_CURRENT_DESKTOP").ok(),
        std::env::var("XDG_SESSION_TYPE").ok(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(", ");
    if !desktop.is_empty() {
        lines.push(("Desktop".into(), desktop));
    }
    lines
}

impl Kind {
    /// The tag a report's title starts with, so the list of issues can be
    /// read, and searched, without labels.
    pub fn tag(self) -> &'static str {
        match self {
            Kind::Crash | Kind::Problem => "[crash]",
            Kind::Playable => "[playable]",
        }
    }

    /// The repository's label for it. The title-report forms carry the same
    /// labels, which GitHub applies for anyone; a `labels` parameter in the
    /// link only sticks for people who can triage, so the tag is what
    /// everyone else's report has.
    pub fn label(self) -> &'static str {
        match self {
            Kind::Crash | Kind::Problem => "bug",
            Kind::Playable => "playable",
        }
    }
}

/// The report's title.
pub fn title(crash: &Crash) -> String {
    let tag = crash.kind.tag();
    match crash.kind {
        Kind::Crash if !crash.how.is_empty() => {
            format!("{tag} {} {}", crash.name, crash.how)
        }
        _ => format!("{tag} {}", crash.name),
    }
}

/// The report's body, in Markdown, every line redacted. Log lines are
/// dropped from the oldest end until the body is at most `limit` bytes.
pub fn body(crash: &Crash, system: &[(String, String)], private: &Private, limit: usize) -> String {
    let r = |text: &str| redact(text, private);
    let mut head = String::new();
    // A note to the person filing it, hidden once submitted.
    match crash.kind {
        Kind::Crash => head.push_str(
            "<!-- Filled in by Ferestre after a crash. Read it, add what you were doing, then submit. -->\n\n",
        ),
        Kind::Problem => head.push_str(
            "<!-- Filled in by Ferestre. Read it, add what went wrong, then submit. -->\n\n",
        ),
        Kind::Playable => {}
    }
    head.push_str(&format!(
        "**Game:** {} (`{}`)\n",
        r(&crash.name),
        r(&crash.product_id)
    ));
    if crash.kind == Kind::Playable {
        head.push_str("**Report:** it plays\n");
    } else if !crash.how.is_empty() {
        head.push_str(&format!("**What happened:** the game {}\n", r(&crash.how)));
    }
    if let Some(reason) = &crash.reason {
        head.push_str(&format!("**Reason in the log:** {}\n", r(reason)));
    }
    head.push_str(&format!("**Ferestre:** {}\n", r(&crash.ferestre_version)));
    for (key, value) in system {
        head.push_str(&format!("**{key}:** {}\n", r(value)));
    }
    if let Some(runtime) = &crash.runtime {
        head.push_str(&format!("**Runtime:** {}\n", r(runtime)));
    }
    head.push_str(match crash.kind {
        Kind::Crash => "\n**What were you doing when it crashed?**\n\n\n",
        Kind::Problem => "\n**What went wrong, and what were you doing?**\n\n\n",
        Kind::Playable => "\n**How far did you play, and did you have to change anything?**\n\n\n",
    });
    let log: Vec<String> = crash.log.iter().map(|l| r(l)).collect();
    let wrap = |lines: &[String]| {
        if lines.is_empty() {
            String::new()
        } else {
            format!(
                "<details><summary>Last {} lines of the launch log</summary>\n\n```\n{}\n```\n</details>\n",
                lines.len(),
                lines.join("\n").replace("```", "'''")
            )
        }
    };
    let mut start = 0;
    loop {
        let body = format!("{head}{}", wrap(&log[start..]));
        if body.len() <= limit || start >= log.len() {
            return body;
        }
        start += 1;
    }
}

/// The new-issue link: for a Store title, the repository's title-report
/// form with its fields filled in; for a local game, a plain issue with
/// `title` and `body`. At most [`MAX_URL`] bytes: the log is shortened to fit.
pub fn issue_url(crash: &Crash, system: &[(String, String)], private: &Private) -> String {
    if crate::recipe::is_store_product_id(&crash.product_id) {
        form_url(crash, system, private)
    } else {
        plain_url(crash, system, private)
    }
}

/// The `title-works` or `title-does-not-work` form, its fields in the
/// link's query (GitHub fills a form field from the parameter named by its
/// id).
fn form_url(crash: &Crash, system: &[(String, String)], private: &Private) -> String {
    let r = |text: &str| redact(text, private);
    let get = |key: &str| {
        system
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| r(v))
            .unwrap_or_default()
    };
    let distro = [get("Distribution"), get("Kernel")]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(", kernel ");
    let mut fields: Vec<(&str, String)> = vec![
        ("title-name", r(&crash.name)),
        ("product-id", crash.product_id.to_ascii_uppercase()),
        (
            "runtime",
            crash.runtime.as_deref().map(r).unwrap_or_default(),
        ),
        (
            "repo-commit",
            format!("Ferestre {}", r(&crash.ferestre_version)),
        ),
        ("distro", distro),
        ("gpu", get("GPU")),
    ];
    let template = match crash.kind {
        Kind::Playable => {
            fields.push((
                "executable",
                crash.executable.as_deref().map(r).unwrap_or_default(),
            ));
            "title-works.yml"
        }
        Kind::Crash | Kind::Problem => {
            let mut symptom = String::new();
            if !crash.how.is_empty() {
                symptom.push_str(&format!("The game {}.", r(&crash.how)));
            }
            if let Some(reason) = &crash.reason {
                symptom.push_str(&format!(" The log says: {}", r(reason)));
            }
            fields.push(("symptom", symptom.trim().to_string()));
            "title-does-not-work.yml"
        }
    };
    let title = format!("{} {}", crash.kind.tag(), r(&crash.name));
    let base = format!(
        "{NEW_ISSUE}?template={template}&labels={}&title={}&{}",
        crash.kind.label(),
        encode(&title),
        fields
            .iter()
            .filter(|(_, v)| !v.is_empty())
            .map(|(k, v)| format!("{k}={}", encode(v)))
            .collect::<Vec<_>>()
            .join("&")
    );
    if crash.kind == Kind::Playable || crash.log.is_empty() {
        return base;
    }
    // The log, as many of its newest lines as fit.
    let log: Vec<String> = crash.log.iter().map(|l| r(l)).collect();
    let mut start = 0;
    loop {
        let url = format!(
            "{base}&log={}",
            encode(&log[start..].join("\n").replace("```", "'''"))
        );
        if url.len() <= MAX_URL || start >= log.len() {
            return url;
        }
        start += (log.len() - start).div_ceil(8).max(1);
    }
}

fn plain_url(crash: &Crash, system: &[(String, String)], private: &Private) -> String {
    let title = redact(&title(crash), private);
    let mut limit = MAX_URL;
    loop {
        let body = if crash.kind == Kind::Playable {
            let mut playable = crash.clone();
            playable.log.clear();
            body(&playable, system, private, limit)
        } else {
            body(crash, system, private, limit)
        };
        let url = format!(
            "{NEW_ISSUE}?labels={}&title={}&body={}",
            crash.kind.label(),
            encode(&title),
            encode(&body)
        );
        if url.len() <= MAX_URL || limit < 500 {
            return url;
        }
        // Encoding grows the text; ask for a body that much smaller.
        limit = limit * MAX_URL / url.len() - 64;
    }
}

fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn private() -> Private {
        Private {
            home: Some("/home/tudor".into()),
            words: vec![
                "MegaTudor99".into(),
                "2533274862689665".into(),
                "tudor".into(),
            ],
        }
    }

    #[test]
    fn personal_data_never_reaches_the_report() {
        let line = "\u{1b}[32mINFO\u{1b}[0m player MegaTudor99 (xuid 2533274862689665) at \
                    /home/tudor/xbox-games/players/a5e3f606462d0237ed807fdbd8f6525d7220c32d383594bef6bba69e663acba7/pfx \
                    user=tudor mail tudor.k@example.com -AUTH_PASSWORD=abc123 \
                    -obfuscationid=cn48A2vDXaavpNdHe0eWHqjhAX-rjw \
                    eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
        let out = redact(line, &private());
        for gone in [
            "MegaTudor99",
            "2533274862689665",
            "/home/tudor",
            "tudor.k@example.com",
            "abc123",
            "cn48A2vDXaavpNdHe0eWHqjhAX-rjw",
            "eyJhbGci",
            "a5e3f606462d0237",
            "\u{1b}[",
        ] {
            assert!(!out.contains(gone), "{gone} left in: {out}");
        }
        assert!(!out.to_lowercase().contains("tudor"), "{out}");
        assert!(out.contains("~/xbox-games/players/<hex>/pfx"), "{out}");
        // Fifteen digits in a row are masked anyhow, but not every game has them.
        let folder = "making SystemAppData/wgs/0009A1B2C3D4E5F6_7A1B2C3D4E5F60718293A4B5C6D7E8F9";
        let out = redact(folder, &private());
        assert_eq!(out, "making SystemAppData/wgs/<hex>");
    }

    #[test]
    fn a_store_title_uses_the_title_report_forms() {
        let mut crash = Crash {
            kind: Kind::Crash,
            name: "Age of Empires".into(),
            product_id: "9NJWTJSVGVLJ".into(),
            runtime: Some("11.0.20261202.1".into()),
            executable: Some("AoEDE.exe".into()),
            how: "exited with code 3".into(),
            reason: Some("player MegaTudor99 not signed in".into()),
            ferestre_version: "0.1.33".into(),
            log: (0..3000).map(|i| format!("line {i}")).collect(),
        };
        let system = [
            ("Distribution".to_string(), "CachyOS".to_string()),
            ("Kernel".to_string(), "7.3.8".to_string()),
            ("GPU".to_string(), "AMD Radeon RX 6600".to_string()),
        ];
        let url = issue_url(&crash, &system, &private());
        assert!(url.len() <= MAX_URL, "{}", url.len());
        assert!(
            url.starts_with("https://github.com/icex/ferestre/issues/new?template=title-does-not-work.yml&labels=bug&title=%5Bcrash%5D%20Age%20of%20Empires"),
            "{url}"
        );
        for field in [
            "title-name=Age%20of%20Empires",
            "product-id=9NJWTJSVGVLJ",
            "runtime=11.0.20261202.1",
            "distro=CachyOS%2C%20kernel%207.3.8",
            "gpu=AMD",
            "symptom=The%20game%20exited%20with%20code%203",
            "&log=",
        ] {
            assert!(url.contains(field), "{field} missing: {url}");
        }
        assert!(!url.contains("MegaTudor99"));
        assert!(url.contains("line%202999"), "the newest log line is kept");

        crash.kind = Kind::Playable;
        let url = issue_url(&crash, &system, &private());
        assert!(
            url.contains("template=title-works.yml&labels=playable&title=%5Bplayable%5D%20Age"),
            "{url}"
        );
        assert!(url.contains("executable=AoEDE.exe"));
        assert!(!url.contains("&log="), "a playable report carries no log");
    }

    #[test]
    fn other_scripts_in_the_line_do_not_turn_off_case_matching() {
        // "İ" lowercases to three bytes: an offset-based match must not give
        // up on the line because of it.
        let out = redact(
            "İstanbul server: megatudor99 joined, MEGATUDOR99 left",
            &private(),
        );
        assert!(!out.to_lowercase().contains("megatudor99"), "{out}");
        assert!(out.starts_with("İstanbul"), "{out}");
        // A name in another script, in another case.
        let p = Private {
            home: None,
            words: vec!["Ștefănel".into()],
        };
        let out = redact("İ joined: ȘTEFĂNEL, ștefănel; Ștefănelescu stays", &p);
        assert_eq!(out, "İ joined: <private>, <private>; Ștefănelescu stays");
        // A word ending in Σ, which lowercases differently at a word's end.
        let p = Private {
            home: None,
            words: vec!["ΟΔΥΣΣΕΑΣ".into()],
        };
        let out = redact("player ΟΔΥΣΣΕΑΣ and οδυσσεας left", &p);
        assert_eq!(out, "player <private> and <private> left");
    }

    #[test]
    fn a_repeated_line_is_kept_once_with_a_count() {
        let lines = ["a", "warn", "warn", "warn", "b", "c", "c"]
            .map(String::from)
            .to_vec();
        assert_eq!(
            collapse_repeats(lines),
            ["a", "warn  (×3)", "b", "c  (×2)"]
                .map(String::from)
                .to_vec()
        );
    }

    #[test]
    fn the_last_run_comes_from_the_games_own_log_first() {
        let home = std::env::temp_dir().join(format!("ferestre-report-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let env = crate::paths::Env::from_map([("HOME", home.to_str().unwrap())]);
        let paths = crate::paths::Paths::resolve(&env).unwrap();
        let recipe = crate::recipe::Recipe::parse(
            "schema = 1\n[title]\nproduct-id = \"LOCAL-TEST\"\nname = \"Test\"\n\
             slug = \"local-test\"\nkind = \"local\"\n[install]\ndir = \"/games/test\"\n\
             [launch]\nexecutable = 'Test.exe'\n[status]\nstate = \"untested\"\n\
             summary = \"x\"\n",
        )
        .unwrap();
        let window = paths.state_dir().join("launches");
        std::fs::create_dir_all(&window).unwrap();
        std::fs::write(window.join("LOCAL-TEST.stderr"), "window line\n").unwrap();
        // No game log yet: the window's record.
        assert_eq!(
            last_run_log(&paths, Some(&recipe), "local-test", 10),
            vec!["window line".to_string()]
        );
        let log = paths.log_file(&recipe).unwrap();
        std::fs::create_dir_all(log.parent().unwrap()).unwrap();
        std::fs::write(&log, "old\nerr:module:import_dll\n").unwrap();
        assert_eq!(
            last_run_log(&paths, Some(&recipe), "LOCAL-TEST", 1),
            vec!["err:module:import_dll".to_string()]
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn ordinary_log_text_survives() {
        let line = "wine: Unhandled page fault on read access to 0000000000000000 at address \
                    00006FFFFBF41234 (thread 0124), starting debugger... AoEDE.exe 9NJWTJSVGVLJ \
                    /usr/lib/ferestre/runtime/files/bin/wine64 err:module:import_dll";
        let out = redact(line, &private());
        assert!(out.contains("Unhandled page fault"), "{out}");
        assert!(out.contains("9NJWTJSVGVLJ"));
        assert!(out.contains("AoEDE.exe"));
        assert!(
            out.contains("/usr/lib/ferestre/runtime/files/bin/wine64"),
            "{out}"
        );
        // A user name inside another word is not touched.
        let p = Private {
            home: None,
            words: vec!["ann".into()],
        };
        assert_eq!(redact("annotation by ann", &p), "annotation by <private>");
    }

    #[test]
    fn the_link_fits_and_drops_the_oldest_log_lines_first() {
        let crash = Crash {
            kind: Kind::Crash,
            name: "Age of Empires".into(),
            product_id: "LOCAL-EPIC-FORTNITE".into(),
            runtime: None,
            executable: None,
            how: "exited with code 3".into(),
            reason: None,
            ferestre_version: "0.1.33".into(),
            log: (0..2000)
                .map(|i| format!("log line number {i} with some text"))
                .collect(),
        };
        let url = issue_url(&crash, &[("Kernel".into(), "7.3.8".into())], &private());
        assert!(url.len() <= MAX_URL, "{}", url.len());
        assert!(url.starts_with(
            "https://github.com/icex/ferestre/issues/new?labels=bug&title=%5Bcrash%5D%20Age%20of%20Empires%20exited"
        ));
        assert!(url.contains("1999"), "the newest line is kept");
        assert!(!url.contains("number%200%20"), "the oldest line is dropped");
        let body = body(&crash, &[], &private(), 100_000);
        assert!(body.contains("**Game:** Age of Empires (`LOCAL-EPIC-FORTNITE`)"));
        assert!(body.contains("What were you doing"));
        assert!(body.contains("Filled in by Ferestre after a crash"));
        // A playable report is no crash, and says nothing of one.
        let playable = Crash {
            kind: Kind::Playable,
            ..crash.clone()
        };
        let body = super::body(&playable, &[], &private(), 100_000);
        assert!(!body.contains("crash"), "{body}");
        assert!(!body.contains("<!--"), "{body}");
        let url = issue_url(&playable, &[], &private());
        assert!(
            url.starts_with("https://github.com/icex/ferestre/issues/new?labels=playable&title=%5Bplayable%5D%20Age%20of%20Empires&"),
            "{url}"
        );
    }
}
