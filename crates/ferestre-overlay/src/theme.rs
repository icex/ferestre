//! The bar's look: dark translucent panels over a dimmed game, whatever theme
//! the desktop has, with the desktop's accent colour.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

/// Without a desktop that names one: the green Ferestre's window uses.
const ACCENT: (f64, f64, f64) = (0.545, 0.843, 0.482);
/// The panels' background, to judge an accent against.
const PANEL: (f64, f64, f64) = (0.149, 0.149, 0.157);
const PORTAL: &str = "org.freedesktop.portal.Desktop";
const SPACE: &str = "org.freedesktop.appearance";
const KEY: &str = "accent-color";

const CSS: &str = "
window.bar { background: rgba(0, 0, 0, 0); transition: background 110ms ease-out; color: #f3f3f4; font-size: 14px; }
window.bar.dim { background: rgba(0, 0, 0, 0.42); }
window.bar.square { background: #1c1c1e; }
.bar-content { opacity: 0; transition: opacity 110ms ease-out; }
.bar-content.shown { opacity: 1; }

.panel { background: rgba(38, 38, 40, 0.95); color: #f3f3f4; border-radius: 8px;
         border: 1px solid rgba(255, 255, 255, 0.13); box-shadow: 0 6px 18px rgba(0, 0, 0, 0.4); }
.square .panel { background: #262628; border-radius: 0; box-shadow: none; }
/* Weaker than the rules that give some of the text its own colour. */
label { color: inherit; }
.home { background: rgba(28, 28, 30, 0.96); padding: 0 8px; }
.home > .tabs { background: rgba(255, 255, 255, 0.055); }

.panel button { background: none; border: none; box-shadow: none; outline: none; color: inherit;
                min-height: 0; min-width: 0; padding: 0; border-radius: 4px; font-weight: normal; }
.panel button:hover { background: rgba(255, 255, 255, 0.09); }
.panel button:active { background: rgba(255, 255, 255, 0.05); }
.panel button:disabled { opacity: 0.45; }
.panel button:focus, .panel scale:focus > trough > slider, .panel .row:focus, .panel .message:focus {
         outline: 2px solid #ffffff; outline-offset: 1px; }
.panel .message:focus { outline-offset: -6px; border-radius: 8px; }
.home button { min-width: 52px; min-height: 58px; border-radius: 6px; }
.home button:focus { outline-offset: -4px; }
.home button.menu { min-width: 62px; }
.home button.call { min-width: 40px; }
.panel button.bad { color: #ff9d96; }
.home button.call.on { color: #ffcf70; }
.tab-line { min-height: 3px; min-width: 28px; border-radius: 2px; margin-bottom: 7px; }
.shown-tab .tab-line { background: @bar_accent; }
.home .clock { font-size: 19px; font-weight: 600; margin: 0 10px 0 16px; font-feature-settings: 'tnum'; }
.home .battery { font-size: 13px; margin-right: 6px; }

.title-bar { background: rgba(26, 26, 28, 0.96); border-radius: 7px 7px 0 0; min-height: 36px;
             padding-left: 11px; padding-right: 3px; }
.square .title-bar { border-radius: 0; }
.title-bar .title { font-weight: 600; font-size: 14px; }
.title-bar button { min-width: 32px; min-height: 30px; }
.title-bar button.on { color: @bar_accent; }
.grip { background: rgba(255, 255, 255, 0.35); border-radius: 2px; min-width: 20px; min-height: 2px; }
.current .title-bar .title { color: #ffffff; }
.panel.current { border-color: rgba(255, 255, 255, 0.34); }
.panel.moving { border: 2px solid @bar_accent; }

.body { padding: 14px 16px 16px 16px; }
.heading { font-size: 17px; font-weight: 700; }
.strong { font-weight: 600; }
.quiet { color: #b9b9be; font-size: 13px; }
.note { color: #b9b9be; font-size: 12px; }
.section { color: #b9b9be; font-size: 12px; letter-spacing: 0.4px; }
.number { font-size: 30px; font-weight: 700; font-feature-settings: 'tnum'; }
.good { color: @bar_accent; }
.bad { color: #ff9d96; }
.line { background: rgba(255, 255, 255, 0.09); min-height: 1px; }

.panel button.action { background: rgba(255, 255, 255, 0.1); min-height: 36px; padding: 0 16px; font-weight: 600; }
.panel button.action:hover { background: rgba(255, 255, 255, 0.16); }
.panel button.action:active { background: rgba(255, 255, 255, 0.07); }
.panel button.action.danger { background: #a4262c; }
.panel button.action.danger:hover { background: #b93238; }
.panel button.round { background: rgba(255, 255, 255, 0.1); min-width: 40px; min-height: 40px; border-radius: 20px; }
.panel button.round:hover { background: rgba(255, 255, 255, 0.17); }
.panel button.round.on { background: @bar_accent; color: #161617; }

.panel scale { padding: 10px 2px; min-height: 22px; }
.panel scale trough { background: #8a8a8f; min-height: 4px; border-radius: 2px; border: none; outline: none; }
.panel scale highlight { margin: 0; background: @bar_accent; min-width: 0; min-height: 4px; border-radius: 2px; border: none; }
.panel scale slider { background: @bar_accent; min-width: 16px; min-height: 16px; border-radius: 11px;
                      margin: -9px; border: 3px solid #48484c; box-shadow: none; background-clip: border-box; }
.panel scale.off highlight { background: #a8a8ad; }
.panel scale.off slider { background: #a8a8ad; }
.panel scale:disabled { opacity: 0.45; }

.panel button.stat { padding: 5px 12px 5px 16px; border-radius: 0; }
.panel button.stat.on { background: rgba(255, 255, 255, 0.12); }
.panel button.stat:focus { outline-offset: -2px; }
.stat .value { font-weight: 700; font-feature-settings: 'tnum'; }
.graph { color: @bar_accent; }

.row { padding: 8px 10px; border-radius: 4px; }
.row:hover { background: rgba(255, 255, 255, 0.05); }
.panel .row:focus { outline-offset: -2px; background: rgba(255, 255, 255, 0.07); }
.face { background: #4a4a50; color: #f3f3f4; border-radius: 18px; min-width: 36px; min-height: 36px; font-weight: 700; }
.face.done { background: @bar_accent; color: #161617; }
.photo { border-radius: 18px; }
.tile, .art { border-radius: 6px; min-width: 104px; min-height: 58px; background: #4a4a50; }
.tile.done { background: @bar_accent; color: #161617; }
.art { background: #1c1c1e; }
.art.locked { filter: saturate(0.75) brightness(0.82); }
.lock { min-width: 20px; min-height: 20px; border-radius: 10px; margin: 4px; background: rgba(18, 18, 20, 0.85); }
.dot { min-width: 10px; min-height: 10px; border-radius: 7px; background: #8a8a8f; border: 2px solid #262628; }
.dot.online { background: #6ccb5f; }
.dot.away { background: #f0b429; }

.own { padding: 10px 8px 8px 16px; }
.badge { min-width: 16px; min-height: 16px; border-radius: 10px; border: 2px solid #262628; margin: 0 -4px -4px 0; }
.badge.online { background: #6ccb5f; color: #10240d; }
.badge.offline { background: #8a8a8f; color: #161617; }
.face.large { min-width: 80px; min-height: 80px; border-radius: 40px; font-size: 30px; }
.portrait { border-radius: 40px; }
.face.plain { background: rgba(255, 255, 255, 0.1); }
.face.game { min-width: 44px; min-height: 44px; border-radius: 4px; }
.cover { border-radius: 4px; }
.field { background: rgba(0, 0, 0, 0.28); border: 1px solid rgba(255, 255, 255, 0.18); border-radius: 18px;
         min-height: 34px; padding: 0 12px; margin: 0 14px 6px 14px; color: #b9b9be; }
.field:focus-within { border-color: #ffffff; outline: 1px solid #ffffff; }
.field entry { background: none; border: none; box-shadow: none; outline: none; padding: 0; min-height: 0; }
.field entry > text { color: #f3f3f4; background: none; outline: none; caret-color: #ffffff; }
.field entry > text > placeholder { color: #b9b9be; }
.pages { padding: 0 14px; }
.panel .pages button { min-height: 38px; border-radius: 4px 4px 0 0; border-bottom: 3px solid transparent;
         font-weight: 600; color: #b9b9be; }
.panel .pages button.on { color: #ffffff; border-bottom-color: @bar_accent; }
.panel .pages button:focus { outline-offset: -3px; }
.count { background: @bar_accent; color: #161617; border-radius: 9px; min-width: 18px; padding: 0 0 0 0; min-height: 18px;
         font-size: 12px; font-weight: 700; }
.page-head { padding: 8px 8px 8px 6px; min-height: 40px; }
.panel button.sign { min-width: 34px; min-height: 34px; border-radius: 17px; }
.panel button.face-button { border-radius: 20px; padding: 2px; }
.entries { padding: 4px 6px 8px 6px; }
.heading-row { padding: 12px 10px 4px 10px; }
.note-row { padding: 6px 10px; }
.panel button.row { padding: 8px 10px; min-height: 40px; }
.invite { background: rgba(255, 255, 255, 0.06); border-radius: 6px; margin: 4px 4px 6px 4px; padding-bottom: 10px; }
.invite > button.action { margin: 2px 10px 0 10px; }
.new { color: #f3f3f4; font-weight: 600; }
.unread { background: @bar_accent; min-width: 10px; min-height: 10px; border-radius: 5px; }
.dim { color: #b9b9be; }
.line.between { margin: 5px 10px; }
.panel button.action.main { background: #107c10; color: #ffffff; }
.panel button.action.main:hover { background: #1a8f1a; }
.time-row { padding: 10px 14px 2px 14px; }
.message-row { padding: 2px 8px; border-radius: 6px; }
.panel .message-row:focus { outline: 2px solid #ffffff; outline-offset: -1px; }
.bubble { background: #3a3a3f; border-radius: 12px 12px 12px 2px; padding: 7px 12px; }
.bubble.mine { background: #0b6a34; border-radius: 12px 12px 2px 12px; }
.bubble.about-it { font-style: italic; color: #d0d0d4; }
.foot { padding: 10px 14px 12px 14px; border-top: 1px solid rgba(255, 255, 255, 0.09); }
.about { padding: 10px; border-radius: 6px; }
.panel .about:focus { outline: 2px solid #ffffff; outline-offset: -2px; }
.shade { background: rgba(10, 10, 12, 0.55); }
.menu-title { padding: 6px 12px; color: #b9b9be; font-size: 12px; }
.question { padding: 16px; }
.said { background: #111113; border: 1px solid rgba(255, 255, 255, 0.25); border-radius: 8px; padding: 10px 14px;
        margin: 0 12px; }
progressbar.thin > trough, progressbar.thin > trough > progress { min-height: 4px; border-radius: 2px; border: none; }
progressbar.thin > trough { background: rgba(255, 255, 255, 0.16); }
progressbar.thin > trough > progress { background: @bar_accent; }
.panel scrollbar { background: none; border: none; }
.panel scrollbar slider { background: rgba(255, 255, 255, 0.32); min-width: 4px; border-radius: 2px; border: none; }

.menu, .panel.keyboard { background: #252527; }
.menu { padding: 6px; }
.panel button.item { padding: 0 12px; min-height: 38px; }
.hints { background: rgba(18, 18, 20, 0.88); border-radius: 18px; padding: 5px 16px; color: #f3f3f4; font-size: 13px; }
.square .hints { border-radius: 0; background: #1c1c1e; }
.tip { font-size: 13px; }
.key { background: rgba(255, 255, 255, 0.14); border: 1px solid rgba(255, 255, 255, 0.28); border-radius: 12px;
       min-width: 22px; min-height: 22px; padding: 0 1px; font-size: 12px; font-weight: 700; }
.key.wide { padding: 0 7px; }
.keyboard { padding: 12px; }
.panel.keyboard button.cap { background: rgba(255, 255, 255, 0.1); min-width: 46px; min-height: 42px; font-size: 16px; }
.panel.keyboard button.word { font-size: 13px; padding: 0 5px; }
.panel.keyboard button.cap:hover { background: rgba(255, 255, 255, 0.17); }
.panel.keyboard button.cap.on { background: @bar_accent; color: #161617; }

window.passive { background: transparent; color: #f3f3f4; font-size: 14px; }
window.passive.square { background: #1c1c1e; }
.passive .panel { box-shadow: none; }
.counter { padding: 6px 12px; background: rgba(28, 28, 30, 0.78); }
.counter .value { font-weight: 700; font-size: 16px; font-feature-settings: 'tnum'; }
.microphone { padding: 5px; border-radius: 15px; background: rgba(28, 28, 30, 0.78); color: #ff9d96; }
.square .microphone { border-radius: 0; }
.notice { padding: 10px 20px 10px 10px; border-radius: 14px; }
.square .notice { border-radius: 0; }
";

/// Loads the look for the whole program, and follows the accent colour.
pub fn install(display: &gdk::Display) {
    let load = |css: &str| {
        let provider = gtk::CssProvider::new();
        provider.load_from_data(css);
        gtk::style_context_add_provider_for_display(
            display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_USER + 1,
        );
        provider
    };
    let accent = load(&definition(ACCENT));
    load(CSS);
    glib::spawn_future_local(async move {
        // Kept for as long as the program runs.
        let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await else {
            return;
        };
        let current = Rc::new(Cell::new(ACCENT));
        let set = move |value: Option<(f64, f64, f64)>| {
            let wanted = value.map_or(ACCENT, readable);
            if current.replace(wanted) != wanted {
                accent.load_from_data(&definition(wanted));
            }
        };
        let changed = set.clone();
        #[allow(deprecated)]
        bus.signal_subscribe(
            Some(PORTAL),
            Some("org.freedesktop.portal.Settings"),
            Some("SettingChanged"),
            None,
            Some(SPACE),
            gio::DBusSignalFlags::NONE,
            move |_, _, _, _, _, body| {
                if body.child_value(1).str() == Some(KEY) {
                    changed(colour(&body.child_value(2)));
                }
            },
        );
        let answer = bus
            .call_future(
                Some(PORTAL),
                "/org/freedesktop/portal/desktop",
                "org.freedesktop.portal.Settings",
                "ReadOne",
                Some(&(SPACE, KEY).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                3000,
            )
            .await;
        if let Ok(answer) = answer {
            set(colour(&answer.child_value(0)));
        }
        // The subscription ends with the connection.
        std::mem::forget(bus);
    });
}

fn definition((r, g, b): (f64, f64, f64)) -> String {
    let part = |value: f64| (value * 255.0).round() as u8;
    format!(
        "@define-color bar_accent rgb({}, {}, {});",
        part(r),
        part(g),
        part(b)
    )
}

/// The portal's value: three numbers from 0 to 1. Anything outside means that
/// the desktop has no accent colour.
fn colour(value: &glib::Variant) -> Option<(f64, f64, f64)> {
    let mut value = value.clone();
    while let Some(inner) = value
        .is::<glib::Variant>()
        .then(|| value.as_variant())
        .flatten()
    {
        value = inner;
    }
    let (r, g, b) = value.get::<(f64, f64, f64)>()?;
    [r, g, b]
        .iter()
        .all(|part| (0.0..=1.0).contains(part))
        .then_some((r, g, b))
}

/// The same colour, as much lighter as it takes to see it on a dark panel.
fn readable(colour: (f64, f64, f64)) -> (f64, f64, f64) {
    let mix = |share: f64| {
        let part = |value: f64| value + (1.0 - value) * share;
        (part(colour.0), part(colour.1), part(colour.2))
    };
    (0..=20)
        .map(|step| mix(f64::from(step) / 20.0))
        .find(|colour| contrast(*colour, PANEL) >= 4.5)
        .unwrap_or((1.0, 1.0, 1.0))
}

/// As WCAG 2 defines it.
fn contrast(one: (f64, f64, f64), two: (f64, f64, f64)) -> f64 {
    let light = |(r, g, b): (f64, f64, f64)| {
        let part = |value: f64| {
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * part(r) + 0.7152 * part(g) + 0.0722 * part(b) + 0.05
    };
    let (one, two) = (light(one), light(two));
    one.max(two) / one.min(two)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_accent_can_be_seen_on_the_panels() {
        assert_eq!(readable(ACCENT), ACCENT, "a light one is left alone");
        for colour in [
            (0.0, 0.0, 0.0),
            (0.1, 0.1, 0.6),
            (0.5, 0.0, 0.0),
            (0.2, 0.2, 0.2),
        ] {
            assert!(contrast(readable(colour), PANEL) >= 4.5, "{colour:?}");
        }
    }

    #[test]
    fn reads_the_portals_value() {
        let boxed = (0.1, 0.2, 0.3).to_variant().to_variant().to_variant();
        assert_eq!(colour(&boxed), Some((0.1, 0.2, 0.3)));
        assert_eq!(colour(&(-1.0, -1.0, -1.0).to_variant()), None);
        assert_eq!(colour(&"blue".to_variant()), None);
    }
}
