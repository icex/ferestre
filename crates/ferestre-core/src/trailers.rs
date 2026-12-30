//! The trailers on a game's Store page: which there are, and what to hand a
//! player so that it plays one of them and nothing else.
//!
//! The Store describes a trailer in a DASH manifest: every size, every
//! language, and where the parts are. [`manifest`] keeps of it what fits the
//! page and refuses one that leads anywhere but the Store's own video hosts.

use anyhow::{ensure, Context, Result};
use serde_json::Value;

/// A trailer. Its caption is text, never markup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trailer {
    pub caption: String,
    /// An image address with no size on it, or empty.
    pub preview: String,
    /// Where its manifest is.
    pub manifest: String,
}

/// Where the Store keeps its trailers now.
const HOST: &str = "cdn.trailers.xboxservices.com";
/// Where the catalog says that most of them are. It answers 404 for all of
/// them since they moved; the Store's own page asks [`HOST`] for the same path
/// below [`MOVED_TO`].
const OLD_HOST: &str = "cdn-dynmedia-1.microsoft.com";
const MOVED_TO: &str = "/trailers/53D0C6AE-8844-4518-878D-E4997C834A9F";

const MAX_TRAILERS: usize = 8;
const MAX_MANIFEST: u64 = 4 * 1024 * 1024;

/// Stands in for the Store in a debug build, for the GUI tests: an address on
/// this computer. A release build does not have it.
#[cfg(debug_assertions)]
pub const STAND_IN_ENV: &str = "FERESTRE_TEST_STORE";

pub(crate) fn stand_in() -> Option<String> {
    #[cfg(debug_assertions)]
    if let Ok(address) = std::env::var(STAND_IN_ENV) {
        return address
            .strip_prefix("http://127.0.0.1:")
            .is_some_and(|port| port.parse::<u16>().is_ok())
            .then_some(address);
    }
    None
}

/// Whether a picture may be fetched from this address.
pub(crate) fn is_web(url: &str) -> bool {
    url.starts_with("https://")
        || stand_in().is_some_and(|base| url.starts_with(&format!("{base}/")))
}

/// The trailers of a product, from its `LocalizedProperties`.
pub(crate) fn parse(local: &Value) -> Vec<Trailer> {
    let mut videos: Vec<&Value> = local["CMSVideos"]
        .as_array()
        .into_iter()
        .flatten()
        .collect();
    videos.sort_by_key(|v| v["SortOrder"].as_i64().unwrap_or(i64::MAX));
    let mut all: Vec<Trailer> = Vec::new();
    for video in videos {
        let Some(manifest) = video["DASH"].as_str().and_then(address) else {
            continue;
        };
        if all.iter().any(|t| t.manifest == manifest) {
            continue;
        }
        let caption = video["Caption"].as_str().unwrap_or_default();
        let caption: Vec<&str> = caption.split_whitespace().collect();
        let preview = video["PreviewImage"]["Uri"].as_str().unwrap_or_default();
        let preview = crate::catalog::absolute(preview.trim());
        all.push(Trailer {
            caption: if caption.is_empty() {
                "Trailer".into()
            } else {
                caption.join(" ")
            },
            preview: if is_web(&preview) {
                preview
            } else {
                String::new()
            },
            manifest,
        });
    }
    all.truncate(MAX_TRAILERS);
    all
}

/// Where a manifest that the catalog names is now, if it is the Store's.
fn address(named: &str) -> Option<String> {
    let named = named.trim();
    let now = match named
        .strip_prefix("https://")
        .and_then(|rest| rest.strip_prefix(OLD_HOST))
    {
        Some(path) if path.starts_with('/') => format!("https://{HOST}{MOVED_TO}{path}"),
        _ => named.to_string(),
    };
    allowed(&now).then_some(now)
}

/// Whether a trailer, or a part of one, may be read from this address.
pub fn allowed(url: &str) -> bool {
    if stand_in().is_some_and(|base| url.starts_with(&format!("{base}/"))) {
        return true;
    }
    url.strip_prefix("https://")
        .and_then(|rest| rest.split_once('/'))
        .is_some_and(|(host, path)| {
            [HOST, OLD_HOST].contains(&host)
                && !path.contains(|c: char| c.is_whitespace() || c.is_control())
        })
}

/// The address to give a player: the trailer's manifest itself, with only the
/// sizes up to `height` and the main sound.
pub fn playable(url: &str, height: u32) -> Result<String> {
    ensure!(allowed(url), "not an address of the Store's trailers");
    let text = if stand_in().is_some() {
        crate::http::get_text(url)?
    } else {
        crate::http::get_release_text(url, MAX_MANIFEST)?
    };
    let manifest = manifest(&text, url, height)?;
    let mut address = String::from("data:application/dash+xml,");
    for byte in manifest.bytes() {
        if byte.is_ascii_alphanumeric() {
            address.push(byte.into());
        } else {
            address.push_str(&format!("%{byte:02X}"));
        }
    }
    Ok(address)
}

fn manifest(text: &str, url: &str, height: u32) -> Result<String> {
    // What could name another address in a way that is not looked for below.
    for word in ["<!DOCTYPE", "<!ENTITY", "xlink:href", "&#", "<![CDATA["] {
        ensure!(!text.contains(word), "a manifest with {word}");
    }
    let period = text.find("<Period").context("a manifest without a part")?;
    ensure!(
        elements(text, "Period").len() == 1,
        "a manifest of several parts"
    );
    let sets = elements(text, "AdaptationSet");
    let of = |kind: &str| -> Vec<&str> {
        sets.iter()
            .copied()
            .filter(|set| {
                let tag = tag(set);
                attribute(tag, "contentType") == Some(kind)
                    || attribute(tag, "mimeType")
                        .is_some_and(|t| t.starts_with(&format!("{kind}/")))
            })
            .collect()
    };
    let video = of("video")
        .into_iter()
        .find_map(|set| fitting(set, height))
        .context("a manifest without a picture that can be played")?;
    let sounds = of("audio");
    let main = |set: &&&str| set.contains("value=\"main\"");
    let sound = sounds.iter().find(main).or(sounds.first());
    let first = text.find("<AdaptationSet").context("an empty manifest")?;
    ensure!(first > period, "a manifest in another order");
    // Written anew: only what a player needs to know of all of it.
    let about = tag(&text[text.find("<MPD").context("no manifest")?..]);
    let mut head = String::from("<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\"");
    for name in ["profiles", "minBufferTime", "mediaPresentationDuration"] {
        if let Some(value) = attribute(about, name) {
            let plain = |c: char| c.is_ascii_alphanumeric() || ":,.- ".contains(c);
            ensure!(value.chars().all(plain), "a manifest with {name}={value}");
            head.push_str(&format!(" {name}=\"{value}\""));
        }
    }
    let folder = url.split(['?', '#']).next().unwrap_or_default();
    let folder = &folder[..=folder.rfind('/').unwrap_or_default()];
    let part = &text[period..first];
    let kept = format!("{part}{video}{}", sound.copied().unwrap_or_default());
    addresses_allowed(&kept)?;
    Ok(format!(
        "{head}><BaseURL>{folder}</BaseURL>{kept}</Period></MPD>"
    ))
}

/// A set of sizes without those over `height`, or with the smallest if all are.
fn fitting(set: &str, height: u32) -> Option<String> {
    let all: Vec<(&str, u32)> = elements(set, "Representation")
        .into_iter()
        .filter(|one| {
            // The one kind that every player here can show.
            let codecs = attribute(tag(one), "codecs").or(attribute(tag(set), "codecs"));
            codecs.is_none_or(|c| c.starts_with("avc"))
        })
        .filter_map(|one| Some((one, attribute(tag(one), "height")?.parse().ok()?)))
        .collect();
    let smallest = all.iter().map(|(_, h)| *h).min()?;
    let most = height.max(smallest);
    let mut kept = set.to_string();
    for one in elements(set, "Representation") {
        if !all.iter().any(|(ok, h)| *ok == one && *h <= most) {
            kept = kept.replace(one, "");
        }
    }
    Some(kept)
}

/// Every address in a part of a manifest is the Store's, or below the
/// manifest's own. It is looked for in every word, whatever holds it, and a
/// name with a prefix reads like an address: a trailer needs none.
fn addresses_allowed(part: &str) -> Result<()> {
    // Words are looked at as they are written: nothing may join or change them.
    for joins in ["<!", "<?", "&#"] {
        ensure!(!part.contains(joins), "a manifest with {joins}");
    }
    for base in elements(part, "BaseURL") {
        let inner = base[tag(base).len()..]
            .trim_end_matches("</BaseURL>")
            .trim();
        ensure!(
            !inner.contains(|c: char| c == '<' || c.is_whitespace()),
            "a manifest that leads to {inner}"
        );
    }
    // The player puts the name of a size into addresses.
    for (at, _) in part.match_indices("id") {
        let value = part[at + 2..].trim_start().strip_prefix('=');
        let Some(value) = value.filter(|_| part[..at].ends_with(char::is_whitespace)) else {
            continue;
        };
        let value = value.trim_start().get(1..).unwrap_or_default();
        let name = value.split(['"', '\'']).next().unwrap_or_default();
        let leads = |c: char| "/\\:$&%".contains(c);
        ensure!(!name.contains(leads), "a manifest with the name {name}");
    }
    for word in part.split(|c: char| c.is_whitespace() || "\"'<>".contains(c)) {
        // `urn:` and `xml:lang` only name things. A time has no letter before
        // its colon.
        let elsewhere = word.contains("//")
            || (word.contains('$') && word.contains(':'))
            || word.split_once(':').is_some_and(|(scheme, _)| {
                scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                    && !["urn", "xml"].contains(&scheme)
            });
        ensure!(
            !elsewhere || allowed(word),
            "a manifest that leads to {word}"
        );
    }
    Ok(())
}

/// The elements called `name`, which hold none of their own kind.
fn elements<'a>(text: &'a str, name: &str) -> Vec<&'a str> {
    let (open, close) = (format!("<{name}"), format!("</{name}>"));
    let mut all = Vec::new();
    let mut at = 0;
    while let Some(start) = text[at..].find(&open).map(|i| at + i) {
        let after = text[start + open.len()..].chars().next();
        if !after.is_some_and(|c| c.is_whitespace() || c == '>' || c == '/') {
            at = start + open.len();
            continue;
        }
        let one = tag(&text[start..]);
        let end = if one.ends_with("/>") {
            start + one.len()
        } else {
            match text[start..].find(&close) {
                Some(i) => start + i + close.len(),
                None => break,
            }
        };
        all.push(&text[start..end]);
        at = end;
    }
    all
}

/// The opening tag that an element begins with.
fn tag(element: &str) -> &str {
    &element[..element.find('>').map_or(element.len(), |i| i + 1)]
}

fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let named = format!("{name}=\"");
    let (at, _) = tag
        .match_indices(&named)
        .find(|(at, _)| tag[..*at].ends_with(char::is_whitespace))?;
    let value = &tag[at + named.len()..];
    value.split_once('"').map(|(value, _)| value)
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "https://cdn.trailers.xboxservices.com/trailers/0/a/manifest.mpd";

    fn mpd(sets: &str) -> String {
        format!(
            r#"<?xml version="1.0"?><MPD xmlns="urn:mpeg:dash:schema:mpd:2011" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><Period duration="PT9S">{sets}</Period></MPD>"#
        )
    }

    fn size(height: u32, address: &str) -> String {
        format!(
            r#"<Representation codecs="avc1.64001f" height="{height}" id="{height}"><BaseURL>{address}</BaseURL></Representation>"#
        )
    }

    fn video(sizes: &str) -> String {
        format!(
            r#"<AdaptationSet contentType="video" mimeType="video/mp4">{sizes}</AdaptationSet>"#
        )
    }

    #[test]
    fn trailers_are_read_in_order_from_where_they_are_now() {
        let local: Value = serde_json::from_str(
            r#"{"CMSVideos":[
            {"DASH":"https://cdn.trailers.xboxservices.com/trailers/0/b.mpd","Caption":"  <b>Two</b>\n & more ","SortOrder":2,"PreviewImage":null},
            {"DASH":"https://cdn-dynmedia-1.microsoft.com/is/content/a-AVS.mpd","Caption":"One","SortOrder":1,"PreviewImage":{"Uri":"//img/a"}},
            {"DASH":"https://cdn-dynmedia-1.microsoft.com/is/content/a-AVS.mpd","Caption":"One again","SortOrder":3},
            {"DASH":"http://cdn.trailers.xboxservices.com/c.mpd"},
            {"DASH":"https://cdn.trailers.xboxservices.com.example/c.mpd"},
            {"DASH":"https://cdn-dynmedia-1.microsoft.com.example/c.mpd"},
            {"DASH":"https://me@cdn.trailers.xboxservices.com/c.mpd"},
            {"DASH":"file:///etc/passwd"}, {"DASH":null}, 7,
            {"DASH":"https://cdn.trailers.xboxservices.com/d.mpd","PreviewImage":{"Uri":"file:///etc/passwd"}}]}"#,
        )
        .unwrap();
        let all = parse(&local);
        assert_eq!(all.len(), 3, "{all:?}");
        assert_eq!(all[0].caption, "One");
        assert_eq!(all[0].preview, "https://img/a");
        assert_eq!(
            all[0].manifest,
            "https://cdn.trailers.xboxservices.com/trailers/53D0C6AE-8844-4518-878D-E4997C834A9F/is/content/a-AVS.mpd"
        );
        assert_eq!(
            all[1].caption, "<b>Two</b> & more",
            "as written, on one line"
        );
        assert_eq!(all[2].caption, "Trailer");
        assert_eq!(all[2].preview, "");
        for none in ["{}", r#"{"CMSVideos":null}"#, r#"{"CMSVideos":[]}"#] {
            assert!(parse(&serde_json::from_str(none).unwrap()).is_empty());
        }
    }

    #[test]
    fn the_sizes_that_fit_and_the_main_sound_are_kept() {
        let sound = |lang: &str, role: &str| {
            format!(
                r#"<AdaptationSet contentType="audio" lang="{lang}"><Representation codecs="mp4a.40.2" id="{lang}"/><Role value="{role}" /></AdaptationSet>"#
            )
        };
        let sizes = [2160, 720, 360, 1080].map(|h| size(h, "Video/$Number$.m4s"));
        let text = mpd(&format!(
            "{}{}{}<AdaptationSet contentType=\"text\" mimeType=\"text/vtt\"><Representation id=\"t\"><BaseURL>https://example.com/t.vtt</BaseURL></Representation></AdaptationSet>",
            video(&sizes.concat()),
            sound("nor", "alternate"),
            sound("eng", "main")
        ));
        let kept = manifest(&text, URL, 720).unwrap();
        for (what, there) in [
            ("id=\"720\"", true),
            ("id=\"360\"", true),
            ("id=\"1080\"", false),
            ("id=\"2160\"", false),
            ("id=\"eng\"", true),
            ("id=\"nor\"", false),
            ("vtt", false),
        ] {
            assert_eq!(kept.contains(what), there, "{what} in {kept}");
        }
        assert!(kept.contains(
            "<BaseURL>https://cdn.trailers.xboxservices.com/trailers/0/a/</BaseURL><Period"
        ));
        let large = manifest(
            &mpd(&video(&(size(2160, "a") + &size(1440, "b")))),
            URL,
            720,
        );
        assert!(
            large.unwrap().contains("id=\"1440\""),
            "the smallest of them"
        );
    }

    #[test]
    fn a_manifest_that_leads_elsewhere_is_refused() {
        let good = "https://cdn.trailers.xboxservices.com/trailers/0/v.mp4?a=b";
        assert!(manifest(&mpd(&video(&size(720, good))), URL, 720).is_ok());
        for address in [
            "https://example.com/v.mp4",
            "http://cdn.trailers.xboxservices.com/v.mp4",
            "//example.com/v.mp4",
            "file:///etc/passwd",
            "https://example.com/?a=",
            "data:video/mp4,AAAA",
            "https:&#47;/example.com/v.mp4",
            "https://cdn.trailers.xboxservices.com@example.com/v.mp4",
        ] {
            let text = mpd(&video(&size(720, address)));
            assert!(manifest(&text, URL, 720).is_err(), "{address}");
        }
        for template in [
            r#"<SegmentTemplate media="https://example.com/$Number$" initialization="i"/>"#,
            r#"<SegmentTemplate media="m" initialization="file:/etc/passwd"/>"#,
            r#"<SegmentTemplate media='https://example.com/a' initialization="i"/>"#,
            r#"<SegmentTemplate media='file:/etc/passwd' initialization="i"/>"#,
            r#"<x:BaseURL xmlns:x="urn:mpeg:dash:schema:mpd:2011">v.mp4</x:BaseURL>"#,
            "<BaseURL\n>file:/etc/passwd</BaseURL>",
            "<BaseURL>/<!-- -->/example.com/</BaseURL>",
            "<BaseURL>/<?x?>/example.com/</BaseURL>",
            "<BaseURL>/<![CDATA[/example.com/]]></BaseURL>",
            "<BaseURL>/<x/>/example.com/</BaseURL>",
            "<BaseURL>/\n/example.com/</BaseURL>",
            "<BaseURL>/&#47;example.com/</BaseURL>",
            r#"<SegmentTemplate media="/&#x2f;example.com/a" initialization="i"/>"#,
            r#"<SegmentTemplate media="$RepresentationID$:/x" initialization="i"/>"#,
            r#"<Representation codecs="avc1.64001f" height="360" id="/"><SegmentTemplate media="/$RepresentationID$example.com/a"/></Representation>"#,
            r#"<Representation codecs="avc1.64001f" height="360" id = '/'><SegmentTemplate media="/$RepresentationID$example.com/a"/></Representation>"#,
        ] {
            let text = mpd(&video(&(template.to_string() + &size(720, "a"))));
            assert!(manifest(&text, URL, 720).is_err(), "{template}");
        }
        assert!(playable("https://example.com/a.mpd", 720).is_err());
    }

    #[test]
    fn nothing_before_the_part_is_handed_on() {
        let text = mpd(&video(&size(720, "a")));
        for more in [
            "<x:BaseURL xmlns:x='urn:mpeg:dash:schema:mpd:2011'>https://example.com/</x:BaseURL>",
            "<BaseURL>https://example.com/</BaseURL>",
            "<Location>https://example.com/</Location>",
        ] {
            let text = text.replace("<Period", &format!("{more}<Period"));
            let kept = manifest(&text, URL, 720).unwrap();
            assert!(!kept.contains("example.com"), "{kept}");
        }
        let about = |more: &str| text.replace("<MPD", &format!("<MPD\n\t{more}"));
        let kept = manifest(
            &about("mediaPresentationDuration=\"PT1M44.404S\""),
            URL,
            720,
        );
        assert!(kept
            .unwrap()
            .contains(" mediaPresentationDuration=\"PT1M44.404S\"><BaseURL>"));
        assert!(manifest(&about("profiles=\"a&amp;b\""), URL, 720).is_err());
    }

    #[test]
    fn what_is_no_manifest_of_a_trailer_is_an_error() {
        let hevc = size(720, "a").replace("avc1", "hvc1");
        for text in [
            "",
            "<html>Image not found</html>",
            &mpd(""),
            &mpd(&video("")),
            &mpd(&video(&hevc)),
            &mpd("<AdaptationSet contentType=\"video\""),
            &(mpd(&video(&size(720, "a"))) + "<Period></Period>"),
            &format!("<!DOCTYPE x>{}", mpd(&video(&size(720, "a")))),
        ] {
            assert!(manifest(text, URL, 720).is_err(), "{text}");
        }
    }
}
