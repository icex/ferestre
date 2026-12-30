use super::*;

macro_rules! notes {
    ($name:literal) => {
        include_str!(concat!("../../tests/fixtures/release-notes/", $name, ".md"))
    };
}

fn one(body: &str) -> String {
    let items = items(body);
    assert_eq!(items.len(), 1, "{body:?} gave {items:?}");
    items.into_iter().next().unwrap()
}

#[test]
fn the_bold_beginnings_of_our_notes_are_the_lines() {
    assert_eq!(
        items(notes!("0.1.37")),
        [
            "Owned DLC shows as owned",
            "Quitting a Unity game no longer reports a crash",
            "New recipes",
            "A save made just before quitting is no longer lost",
            "OptiScaler and GE-Proton's FSR, DLSS and XeSS upgrades work for local games",
            "The screen stays on for Epic and Steam games with Ferestre closed",
            "The performance profile is held for every game Ferestre launches, Steam's included",
            "Remove from library",
        ]
    );
    assert_eq!(
        items(notes!("0.1.36")),
        [
            "Minecraft Dungeons II passes ownership verification again",
            "The Xodus client is up to date with upstream",
        ]
    );
    let earlier = items(notes!("0.1.33"));
    assert_eq!(earlier.len(), 7, "{earlier:?}");
    assert_eq!(earlier[0], "Install the AppImage into the system");
}

#[test]
fn an_item_without_bold_text_is_its_first_sentence() {
    assert_eq!(
        items(notes!("0.1.30"))[0],
        "Fixes .NET games such as Stardew Valley closing with no window on systems without ntsync"
    );
    for (body, line) in [
        ("- One thing. Another thing.", "One thing"),
        (
            "- Works on 22.3 with e.g. Mint. Not on others",
            "Works on 22.3 with e.g. Mint",
        ),
        ("- Is it \"done?\" Yes", "Is it \"done?\""),
        (
            "- Crash Bandicoot N. Sane Trilogy works. More",
            "Crash Bandicoot N. Sane Trilogy works",
        ),
        ("- No end, **bold** later", "No end, bold later"),
        ("- The following:\n  - this\n  - that", "The following"),
        (
            "1. A numbered\n   line that goes on",
            "A numbered line that goes on",
        ),
        ("- [x] Done", "Done"),
        ("- **** odd", "**** odd"),
        ("- ** not bold ** text", "** not bold ** text"),
        ("- **open bold text", "open bold text"),
        ("- __Bold.__ Rest.", "Bold"),
        ("- ***Both.*** Rest.", "Both"),
        ("- **`a**b` in bold.** Rest.", "a**b in bold"),
    ] {
        assert_eq!(one(body), line, "{body:?}");
    }
}

#[test]
fn a_runtime_template_has_no_lines() {
    assert!(items(notes!("runtime-11.0.20261223.1")).is_empty());
}

#[test]
fn only_lists_of_changes_count() {
    let body = "\
# Title\r
\r
A paragraph\r
11. of December\r
\r
- First\r
  - nested\r
\r
  a second paragraph\r
\r
      - code\r
- Second\r
  | a | table |\r
\r
| - a | b |\r
|---|---|\r
> - quoted\r
\r
```\r
- in a code block\r
```\r
\r
    - indented code\r
\r
<pre>\r
- raw\r
</pre>\r
<!--\r
- a comment\r
-->\r
---\r
* * *\r
* Third\r
-not an item\r
- > quoted\r
- - doubled\r
- # heading\r
- ![only a picture](https://example.com/a.png)\r
- ```\r
  - code\r
  ```\r
+ Fourth";
    assert_eq!(
        items(body),
        ["First", "Second", "Third -not an item", "Fourth"]
    );
}

/// GitHub counts a tab as the spaces up to the next fourth column.
#[test]
fn a_tab_nests_a_list_too() {
    for (body, lines) in [
        (
            "- One\n\t- nested\n \t- nested too\n\t\t- deeper\n- Two",
            &["One", "Two"][..],
        ),
        ("-\tOne\n\n\t- nested\n-\tTwo", &["One", "Two"]),
        ("1.\tOne\n\t1. nested\n2.\tTwo", &["One", "Two"]),
        ("\t- indented code\n\n- One\there", &["One here"]),
    ] {
        assert_eq!(items(body), lines, "{body:?}");
    }
}

#[test]
fn a_comment_that_is_not_closed_hides_the_rest() {
    assert_eq!(items("- One\n\n<!--\n- hidden\n"), ["One"]);
    assert_eq!(
        items("- Reads `<!--` in a file\n- Two"),
        ["Reads <!-- in a file", "Two"]
    );
}

#[test]
fn what_was_tested_or_does_not_work_is_left_out() {
    for heading in [
        "## Tested",
        "## Checked with",
        "## Validation",
        "## **Known issues**",
        "## Not tested by us",
        "## Runtime and verification",
        "Known issues\n---",
        "**Tested**\n",
        "Known problems:\n",
    ] {
        let body =
            format!("- Before\n\n{heading}\n- Out\n\n### Details\n- Out too\n\n# Next\n- After");
        let expected: &[&str] = if heading.starts_with('#') || heading.contains("---") {
            &["Before", "After"]
        } else {
            // Not a real heading: any heading ends its section.
            &["Before", "Out too", "After"]
        };
        assert_eq!(items(&body), expected, "{heading:?}");
    }
    assert_eq!(items("## Unknown games\n- Kept"), ["Kept"]);
}

#[test]
fn marks_addresses_and_issue_numbers_are_removed() {
    for (body, line) in [
        (
            "- See [the *guide*](https://example.com/a_(b) \"title\") now",
            "See the guide now",
        ),
        ("- A [link][ref] and a note[^1]", "A link and a note"),
        ("- [Nested [brackets]](x) stay", "Nested [brackets] stay"),
        ("- Text ![shot](a.png)here", "Text here"),
        (
            "- Read https://example.com/x?y=1, then <https://example.com>",
            "Read, then",
        ),
        ("- **Move `~/Games`** elsewhere", "Move ~/Games"),
        (
            "- `snake_case` and snake_case, 2 * 3, ~~old~~ ~5",
            "snake_case and snake_case, 2 * 3, old ~5",
        ),
        (
            "- Q&amp;A &lt;b&gt; &#39;x&#x27; &nope; & so",
            "Q&A <b> 'x' &nope; & so",
        ),
        (
            "- <b onclick=\"x()\">Loud</b><br>text<script>alert(1)</script>",
            "Loud text",
        ),
        ("- 1 < 2 and \\*stars\\*", "1 < 2 and *stars*"),
        ("- Fixed crash (Refs #58).", "Fixed crash"),
        ("- Fixed crash (#58, #59) today", "Fixed crash today"),
        ("- Fixed crash, see #58 and icex/ferestre#59", "Fixed crash"),
        ("- Fixes #58: a crash", "a crash"),
        (
            "- Faster start [PR #63](https://github.com/icex/ferestre/pull/63)",
            "Faster start",
        ),
        ("- C#7, #abc and #1a stay", "C#7, #abc and #1a stay"),
        (
            "* Add things by @somebody in https://github.com/icex/ferestre/pull/12",
            "Add things",
        ),
    ] {
        assert_eq!(one(body), line, "{body:?}");
    }
}

#[test]
fn hostile_text_comes_out_plain_and_short() {
    assert_eq!(
        one("- \u{1b}[31mred\u{202e}txt\u{2066}\u{200b}\u{0}\u{1}&#x202e;&#27;&#0;\tend"),
        "[31mredtxt end"
    );
    // No markup is made of it later, but it is no surprise either.
    assert_eq!(one("- <a href='x'>click</a> <span>me</span>"), "click me");
    let long = one(&format!("- {}", "word ".repeat(5000)));
    assert!(long.ends_with("word…") && long.chars().count() <= MOST_CHARS + 1);
    let endless = one(&format!("- {}", "ü".repeat(5000)));
    assert_eq!(endless.chars().count(), MOST_CHARS + 1);
    let many: String = (0..5000).map(|n| format!("- Item {n}\n")).collect();
    assert_eq!(items(&many).len(), MOST_ITEMS);
    for body in [
        "",
        "-",
        "- ",
        "- \u{3164}\u{2800}",
        "- **",
        "- `",
        "- [",
        "- &#;",
        "- \\",
        "- <",
        "```\n- a",
        "- ()",
    ] {
        assert!(items(body).is_empty(), "{body:?}");
    }
    assert!(items("- ()\n- …\n- **.** ").is_empty());
}

/// Whatever is in the notes, reading them ends, and soon.
#[test]
fn no_text_makes_reading_slow_or_fail() {
    let parts = [
        "[", "](", ")", "**", "`", "``", "<", "<!--", "&#", "#1", "\\", "- ", "\n", "\n  - ", "é",
        "(", "!", "https://", "~", "|", "```", "\n# ", "and ", "Refs ", "\u{202e}", ". ",
    ];
    let begun = std::time::Instant::now();
    for part in parts {
        items(&format!("- {}", part.repeat(200_000 / part.len())));
        items(&format!("- {part}\n").repeat(20_000));
    }
    let mut seed = 1u64;
    for _ in 0..3000 {
        let body: String = (0..60)
            .map(|_| {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                parts[(seed >> 33) as usize % parts.len()]
            })
            .collect();
        for item in items(&format!("- {body}")) {
            assert!(!item.contains(['\n', REFERENCE, '\u{202e}']), "{body:?}");
        }
    }
    assert!(begun.elapsed().as_secs() < 60);
}
