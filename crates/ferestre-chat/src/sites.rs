//! The two sites, and the only addresses that may open in the chat window.
//!
//! The lists are exact host names, HTTPS on its usual port. They come from
//! public documentation and have not been tried with a real account; each
//! entry in docs/CHAT.md says where it is from. A page may still fetch
//! pictures and data from elsewhere, under its own rules.

#[derive(Debug, PartialEq, Eq)]
pub struct Site {
    pub id: &'static str,
    pub name: &'static str,
    pub start: &'static str,
    /// What the window itself, and a window it opens, may show.
    pub pages: &'static [&'static str],
    /// What may be in a frame, besides those.
    pub frames: &'static [&'static str],
    /// Which of the pages may ask for the microphone.
    pub microphone: &'static [&'static str],
}

pub const SITES: [Site; 2] = [
    Site {
        id: "xbox",
        name: "Xbox",
        start: "https://www.xbox.com/play",
        pages: &[
            "www.xbox.com",
            "login.live.com",
            "login.microsoftonline.com",
            "account.live.com",
            "signup.live.com",
            "account.xbox.com",
            "sisu.xboxlive.com",
        ],
        frames: &[],
        microphone: &["www.xbox.com"],
    },
    Site {
        id: "discord",
        name: "Discord",
        start: "https://discord.com/app",
        pages: &["discord.com"],
        frames: &["hcaptcha.com", "newassets.hcaptcha.com"],
        microphone: &["discord.com"],
    },
];

/// What to do with an address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Open,
    /// Hand it to the player's own browser.
    Browser,
    Refuse,
}

/// The host of an HTTPS address on the usual port. WebKit passes addresses in
/// their normal form, so anything unusual is not taken apart but refused.
pub fn https_host(address: &str) -> Option<&str> {
    host(address, "https://", ":443")
}

fn host<'a>(address: &'a str, scheme: &str, port: &str) -> Option<&'a str> {
    let rest = address.strip_prefix(scheme)?;
    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let host = authority.strip_suffix(port).unwrap_or(authority);
    let plain = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'-');
    (!host.is_empty() && host.bytes().all(plain)).then_some(host)
}

fn for_browser(address: &str) -> bool {
    let secure = address.strip_prefix("https://");
    // An address with a name and password in it is a trick more often than not.
    secure
        .or_else(|| address.strip_prefix("http://"))
        .is_some_and(|rest| {
            let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
            end > 0 && !rest[..end].contains(['@', '\\'])
        })
        && !address.contains(char::is_control)
}

/// An empty document, which belongs to the page that made it.
fn empty(address: &str) -> bool {
    matches!(address, "about:blank" | "about:srcdoc" | "")
}

impl Site {
    pub fn by_id(id: &str) -> Option<&'static Site> {
        SITES.iter().find(|site| site.id == id)
    }

    fn is_page(&self, address: &str) -> bool {
        https_host(address).is_some_and(|host| self.pages.contains(&host))
    }

    fn is_frame(&self, address: &str) -> bool {
        self.is_page(address) || https_host(address).is_some_and(|host| self.frames.contains(&host))
    }

    /// Before a page or frame goes somewhere, for each step of a redirect.
    /// WebKit does not say here which of the two it is, so an address allowed
    /// only in frames passes, and `answer` stops it in the window.
    pub fn navigation(&self, address: &str, clicked_link: bool) -> Verdict {
        if empty(address) || self.is_frame(address) {
            Verdict::Open
        } else if clicked_link && for_browser(address) {
            Verdict::Browser
        } else {
            Verdict::Refuse
        }
    }

    /// Before a new window opens.
    pub fn new_window(&self, address: &str, clicked: bool) -> Verdict {
        if !clicked {
            Verdict::Refuse
        } else if empty(address) || self.is_page(address) {
            Verdict::Open
        } else if for_browser(address) {
            Verdict::Browser
        } else {
            Verdict::Refuse
        }
    }

    /// Once a server has answered, before anything of it is shown. `shown` is
    /// whether WebKit can show it; it would otherwise become a download.
    pub fn answer(&self, address: &str, in_window: bool, shown: bool) -> Verdict {
        let allowed = if in_window {
            self.is_page(address)
        } else {
            self.is_frame(address)
        };
        if shown && (allowed || empty(address)) {
            Verdict::Open
        } else {
            Verdict::Refuse
        }
    }

    /// Whether this may stay in the window.
    pub fn may_show(&self, address: &str) -> bool {
        empty(address) || self.is_page(address)
    }

    /// The site address to ask the player about when the page wants the
    /// microphone.
    pub fn microphone_origin(&self, page: &str) -> Option<String> {
        https_host(page)
            .filter(|host| self.microphone.contains(host))
            .map(|host| format!("https://{host}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn discord() -> &'static Site {
        Site::by_id("discord").unwrap()
    }

    #[test]
    fn every_site_can_open_its_own_start_page() {
        for site in &SITES {
            assert!(site.may_show(site.start), "{}", site.id);
            assert!(site.microphone_origin(site.start).is_some(), "{}", site.id);
            for host in site.microphone {
                assert!(site.pages.contains(host));
            }
        }
    }

    #[test]
    fn only_the_exact_host_counts() {
        for address in [
            "http://discord.com/",
            "https://discord.com:8443/",
            "https://discord.com.example/",
            "https://evil.discord.com/",
            "https://notdiscord.com/",
            "https://discord.com@evil.example/",
            "https://a:b@discord.com/",
            "https://discord.com\\.evil.example/",
            "https://DISCORD.com/",
            "https://discord.com./",
            "https://evil.example/https://discord.com/",
            "https://evil.example?https://discord.com/",
            "https://evil.example#discord.com",
            "https://",
            "https:/discord.com/",
            " https://discord.com/",
            "data:text/html,x",
            "blob:https://discord.com/1",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "filesystem:https://discord.com/",
            "about:config",
            "ftp://discord.com/",
        ] {
            assert_eq!(
                discord().navigation(address, false),
                Verdict::Refuse,
                "{address}"
            );
            assert_eq!(
                discord().answer(address, false, true),
                Verdict::Refuse,
                "{address}"
            );
            assert!(!discord().may_show(address), "{address}");
            assert!(discord().microphone_origin(address).is_none(), "{address}");
        }
        for address in [
            "https://discord.com",
            "https://discord.com/app?x#y",
            "https://discord.com:443/",
            "https://discord.com?x",
        ] {
            assert_eq!(
                discord().navigation(address, false),
                Verdict::Open,
                "{address}"
            );
            assert!(discord().may_show(address));
        }
    }

    #[test]
    fn a_frame_address_does_not_get_the_window() {
        let captcha = "https://newassets.hcaptcha.com/x";
        assert_eq!(discord().navigation(captcha, false), Verdict::Open);
        assert_eq!(discord().answer(captcha, false, true), Verdict::Open);
        assert_eq!(discord().answer(captcha, true, true), Verdict::Refuse);
        assert!(!discord().may_show(captcha));
        assert_ne!(discord().new_window(captcha, true), Verdict::Open);
        assert_eq!(discord().microphone_origin(captcha), None);
    }

    #[test]
    fn one_site_does_not_open_the_other() {
        let xbox = Site::by_id("xbox").unwrap();
        assert!(!xbox.may_show(discord().start));
        assert!(!discord().may_show(xbox.start));
    }

    #[test]
    fn the_browser_gets_web_links_and_only_after_a_click() {
        let link = "https://example.com/a";
        assert_eq!(discord().navigation(link, true), Verdict::Browser);
        assert_eq!(discord().navigation(link, false), Verdict::Refuse);
        assert_eq!(discord().new_window(link, true), Verdict::Browser);
        assert_eq!(discord().new_window(link, false), Verdict::Refuse);
        assert_eq!(
            discord().new_window("http://example.com", true),
            Verdict::Browser
        );
        for address in [
            "mailto:a@example.com",
            "steam://run/1",
            "file:///etc/passwd",
            "data:text/html,x",
            "blob:https://discord.com/1",
            "javascript:alert(1)",
            "https://discord.com@evil.example/",
            "https:///",
            "https://example.com/\nx",
        ] {
            assert_eq!(
                discord().navigation(address, true),
                Verdict::Refuse,
                "{address:?}"
            );
            assert_eq!(
                discord().new_window(address, true),
                Verdict::Refuse,
                "{address:?}"
            );
        }
        // Not even the site itself opens a window without a click.
        assert_eq!(
            discord().new_window("https://discord.com/", false),
            Verdict::Refuse
        );
    }

    #[test]
    fn what_cannot_be_shown_is_not_downloaded() {
        assert_eq!(
            discord().answer("https://discord.com/a.zip", true, false),
            Verdict::Refuse
        );
    }
}
