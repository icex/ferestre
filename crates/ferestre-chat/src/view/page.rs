//! One site: its web view with storage of its own, and the rules for what may
//! open in it. The page gets no way to talk to Ferestre: no message handler is
//! registered, and nothing here reads anything a script says.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use ferestre_chat::gate;
use ferestre_chat::sites::{Site, Verdict};
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use webkit2gtk::SettingsExt;
use webkit2gtk::*;

/// Runs in every frame before the page's own scripts. A frame of another
/// address does not get the microphone, even where the page passes its
/// permission on. WebKitGTK does not tell which frame is asking.
const GUARD: &str = "(() => {
    try { void window.top.location.href; return; } catch (_) {}
    const no = () => Promise.reject(new DOMException('Not here', 'NotAllowedError'));
    for (const name of ['getUserMedia', 'getDisplayMedia', 'enumerateDevices'])
        if (window.MediaDevices && name in MediaDevices.prototype)
            Object.defineProperty(MediaDevices.prototype, name,
                { value: no, writable: false, configurable: false });
})();";

/// How a page that did not open looks. Everything is in the middle, and the
/// link looks like the buttons above it.
const FAILED: &str = "<!doctype html><meta charset=utf-8><style>
html { height: 100%; background: #262628; color: #f3f3f4; font: 16px sans-serif; }
body { min-height: 100%; margin: 0; padding: 0 24px; box-sizing: border-box; text-align: center;
    display: flex; flex-direction: column; justify-content: center; align-items: center; }
h1 { margin: 0; font-size: 1.2em; }
p { margin: 12px 0 20px; color: #b9b9be; overflow-wrap: anywhere; }
a { padding: 8px 16px; border-radius: 4px; background: #3c3c3e; color: inherit; text-decoration: none; }
a:hover, a:focus { background: #49494b; }
</style>";

pub enum PageEvent {
    Capture(MediaCaptureState),
    /// The page at this address wants the microphone.
    AskMicrophone(PermissionRequest, String),
    /// The page's process ended without being told to.
    Crashed,
    /// Something was not opened.
    Refused(String),
}

pub struct Page {
    pub site: &'static Site,
    /// The site, and on top of it a window the site opened.
    pub stack: gtk::Stack,
    view: WebView,
    popups: RefCell<Vec<WebView>>,
    browser_opened: Cell<Option<Instant>>,
    ending: Cell<bool>,
    tell: Box<dyn Fn(PageEvent)>,
    this: Weak<Page>,
}

fn settings() -> Settings {
    let settings = Settings::new();
    settings.set_enable_media_stream(true);
    settings.set_enable_webrtc(true);
    settings.set_enable_developer_extras(false);
    settings.set_javascript_can_open_windows_automatically(false);
    settings.set_javascript_can_access_clipboard(false);
    settings.set_allow_modal_dialogs(false);
    settings.set_allow_file_access_from_file_urls(false);
    settings.set_allow_universal_access_from_file_urls(false);
    settings.set_allow_top_navigation_to_data_urls(false);
    settings.set_enable_fullscreen(false);
    #[cfg(feature = "pretend-devices")]
    settings.set_enable_mock_capture_devices(true);
    settings
}

/// Storage of this site's own, for this Player only.
fn context(site: &Site, directory: &Path) -> WebContext {
    let place = |name: &str| directory.join(name).to_string_lossy().into_owned();
    let data = WebsiteDataManager::builder()
        .base_data_directory(place("data"))
        .base_cache_directory(place("cache"))
        .build();
    // This would otherwise put passwords of web servers in the keyring.
    data.set_persistent_credential_storage_enabled(false);
    if let Some(cookies) = data.cookie_manager() {
        cookies.set_persistent_storage(&place("cookies.sqlite"), CookiePersistentStorage::Sqlite);
    }
    let context = WebContext::builder()
        .website_data_manager(&data)
        .process_swap_on_cross_site_navigation_enabled(true)
        .build();
    // Before the first page's process, or WebKit ends this one.
    context.set_sandbox_enabled(true);
    // No other way to the sound server is in there.
    if let Some(socket) = gate::socket(site.id) {
        context.add_path_to_sandbox(socket, false);
    }
    context.connect_download_started(|_, download| download.cancel());
    context
}

impl Page {
    pub fn new(
        site: &'static Site,
        directory: &Path,
        tell: impl Fn(PageEvent) + 'static,
    ) -> Rc<Self> {
        let scripts = UserContentManager::new();
        scripts.add_script(&UserScript::new(
            GUARD,
            UserContentInjectedFrames::AllFrames,
            UserScriptInjectionTime::Start,
            &[],
            &[],
        ));
        let view = WebView::builder()
            .web_context(&context(site, directory))
            .user_content_manager(&scripts)
            .settings(&settings())
            .build();
        let stack = gtk::Stack::new();
        stack.add(&view);
        let page = Rc::new_cyclic(|this| Page {
            site,
            stack,
            view,
            popups: RefCell::default(),
            browser_opened: Cell::new(None),
            ending: Cell::new(false),
            tell: Box::new(tell),
            this: this.clone(),
        });
        page.connect(&page.view);
        page.view.connect_microphone_capture_state_notify({
            let page = Rc::downgrade(&page);
            move |view| {
                if let Some(page) = page.upgrade() {
                    page.say(PageEvent::Capture(view.microphone_capture_state()));
                }
            }
        });
        page.view.connect_web_process_terminated({
            let page = Rc::downgrade(&page);
            move |_, _| {
                if let Some(page) = page.upgrade() {
                    if page.ending.replace(false) {
                        page.open();
                    } else {
                        page.say(PageEvent::Crashed);
                    }
                }
            }
        });
        page.stack.show_all();
        page
    }

    fn say(&self, event: PageEvent) {
        (self.tell)(event);
    }

    pub fn open(&self) {
        self.close_popups();
        self.view.load_uri(self.site.start);
    }

    /// The view that is on top.
    pub fn top(&self) -> WebView {
        let popups = self.popups.borrow();
        popups.last().unwrap_or(&self.view).clone()
    }

    /// Closes the window the site opened last. False if there is none.
    pub fn close_popup(&self) -> bool {
        let popup = self.popups.borrow().last().cloned();
        if let Some(popup) = &popup {
            self.remove_popup(popup);
        }
        popup.is_some()
    }

    fn remove_popup(&self, popup: &WebView) {
        self.popups.borrow_mut().retain(|known| known != popup);
        self.stack.remove(popup);
        // The reference that `create` gives WebKit is never given back, so the
        // page in there would go on, with some 45 MB, until the chat ends.
        // Safety: it is in no window any more, and nothing here uses it again
        // but to compare it.
        unsafe { popup.destroy() };
        self.stack.set_visible_child(&self.top());
        self.top().grab_focus();
    }

    fn close_popups(&self) {
        while self.close_popup() {}
    }

    /// WebKit's word for it, which can be out of date.
    pub fn has_microphone(&self) -> bool {
        self.view.microphone_capture_state() != MediaCaptureState::None
    }

    /// Stops the microphone, then ends the page's process, which ends the call
    /// whatever the page is doing. The site opens again after that if `again`.
    pub fn hang_up(&self, again: bool) {
        self.view
            .set_microphone_capture_state(MediaCaptureState::None);
        self.ending.set(again);
        self.view.terminate_web_process();
    }

    fn connect(&self, view: &WebView) {
        view.set_background_color(&gdk::RGBA::new(0.149, 0.149, 0.157, 1.0));
        let with = |act: fn(&Page, &WebView, &PolicyDecision, PolicyDecisionType)| {
            let page = self.this.clone();
            move |view: &WebView, decision: &PolicyDecision, kind| {
                match page.upgrade() {
                    Some(page) => act(&page, view, decision, kind),
                    None => decision.ignore(),
                }
                true
            }
        };
        view.connect_decide_policy(with(Page::decide));
        let page = self.this.clone();
        view.connect_create(move |view, action| {
            let page = page.upgrade()?;
            // `window.open` comes straight here, without a policy decision.
            let address = action.request().and_then(|request| request.uri());
            let address = address.unwrap_or_default();
            match page.site.new_window(&address, action.is_user_gesture()) {
                Verdict::Open => return Some(page.popup(view).upcast()),
                Verdict::Browser => page.open_in_browser(&address),
                Verdict::Refuse => page.refused(&address),
            }
            None
        });
        let page = self.this.clone();
        view.connect_permission_request(move |view, request| {
            match page.upgrade() {
                Some(page) => page.permission(view, request),
                None => request.deny(),
            }
            true
        });
        // Whatever got here past the rules above does not stay.
        let page = self.this.clone();
        view.connect_load_changed(move |view, event| {
            let Some(page) = page.upgrade() else { return };
            let address = view.uri().unwrap_or_default();
            if event == LoadEvent::Committed && !page.site.may_show(&address) {
                view.stop_loading();
                view.load_uri("about:blank");
                page.refused(&address);
            }
        });
        // WebKit's own page for this is black text, here on dark grey.
        let name = self.site.name;
        view.connect_load_failed(move |view, _, address, error| {
            // Not an error: another page came first, or the rules above.
            if error.matches(NetworkError::Cancelled)
                || error.matches(PolicyError::FrameLoadInterruptedByPolicyChange)
            {
                return false;
            }
            let [link, why] = [address, error.message()].map(glib::markup_escape_text);
            let page = format!(
                "{FAILED}<h1>{name} did not open</h1><p>{why}</p><a href=\"{link}\">Try again</a>"
            );
            view.load_alternate_html(&page, address, None);
            true
        });
        // No windows, dialogs or menus of the page's making over the game, and
        // no files in or out.
        view.connect_run_file_chooser(|_, request| {
            request.cancel();
            true
        });
        view.connect_run_color_chooser(|_, request| {
            request.cancel();
            true
        });
        view.connect_print(|_, _| true);
        view.connect_context_menu(|_, _, _, _| true);
        view.connect_enter_fullscreen(|_| true);
        view.connect_show_notification(|_, _| true);
        view.connect_authenticate(|_, request| {
            request.cancel();
            true
        });
        view.connect_script_dialog(|_, dialog| {
            if dialog.dialog_type() == ScriptDialogType::BeforeUnloadConfirm {
                dialog.confirm_set_confirmed(true);
                return true;
            }
            false
        });
    }

    fn popup(&self, opener: &WebView) -> WebView {
        let mut builder = WebView::builder().related_view(opener);
        if let Some(settings) = WebViewExt::settings(opener) {
            builder = builder.settings(&settings);
        }
        if let Some(scripts) = opener.user_content_manager() {
            builder = builder.user_content_manager(&scripts);
        }
        let popup = builder.build();
        self.connect(&popup);
        let page = self.this.clone();
        popup.connect_close(move |popup| {
            if let Some(page) = page.upgrade() {
                page.remove_popup(popup);
            }
        });
        popup.show();
        self.stack.add(&popup);
        self.stack.set_visible_child(&popup);
        self.popups.borrow_mut().push(popup.clone());
        popup.grab_focus();
        popup
    }

    fn refused(&self, address: &str) {
        // Only the address's beginning: the rest can hold secrets.
        let end = address
            .char_indices()
            .filter(|(_, c)| matches!(c, '/' | '?' | '#' | ','))
            .map(|(at, _)| at)
            .nth(2);
        let shown: String = address[..end.unwrap_or(address.len())]
            .chars()
            .take(100)
            .collect();
        self.say(PageEvent::Refused(shown));
    }

    fn decide(&self, view: &WebView, decision: &PolicyDecision, kind: PolicyDecisionType) {
        let (address, verdict) =
            if let Some(answer) = decision.downcast_ref::<ResponsePolicyDecision>() {
                let response = answer.response();
                let address = response
                    .as_ref()
                    .and_then(URIResponseExt::uri)
                    .unwrap_or_default();
                let attached = response
                    .and_then(|response| response.http_headers())
                    .and_then(|headers| headers.one("Content-Disposition"))
                    .is_some_and(|value| {
                        value
                            .trim_start()
                            .to_ascii_lowercase()
                            .starts_with("attachment")
                    });
                let shown = answer.is_mime_type_supported() && !attached;
                let in_window = answer.is_main_frame_main_resource();
                {
                    let verdict = self.site.answer(&address, in_window, shown);
                    (address, verdict)
                }
            } else {
                let action = decision
                    .downcast_ref::<NavigationPolicyDecision>()
                    .and_then(NavigationPolicyDecisionExt::navigation_action);
                let Some(action) = action else {
                    return decision.ignore();
                };
                let address = action
                    .request()
                    .and_then(|request| request.uri())
                    .unwrap_or_default();
                let clicked = action.is_user_gesture();
                let link = clicked && action.navigation_type() == NavigationType::LinkClicked;
                let verdict = if kind == PolicyDecisionType::NewWindowAction {
                    self.site.new_window(&address, clicked)
                } else {
                    self.site.navigation(&address, link)
                };
                (address, verdict)
            };
        match verdict {
            Verdict::Open => decision.use_(),
            Verdict::Browser => {
                decision.ignore();
                self.open_in_browser(&address);
            }
            Verdict::Refuse => {
                decision.ignore();
                self.refused(&address);
            }
        }
        // A window that has nothing to show is of no use.
        let nothing = view.uri().is_none_or(|address| address.is_empty());
        if verdict != Verdict::Open && *view != self.view && nothing {
            let (page, popup) = (self.this.clone(), view.clone());
            glib::idle_add_local_once(move || {
                if let Some(page) = page.upgrade() {
                    if page.popups.borrow().contains(&popup) {
                        page.remove_popup(&popup);
                    }
                }
            });
        }
    }

    /// One click opens one link, however many the page asks for.
    fn open_in_browser(&self, address: &str) {
        let now = Instant::now();
        let last = self.browser_opened.get();
        if last.is_some_and(|last| now - last < Duration::from_secs(1)) {
            return self.refused(address);
        }
        self.browser_opened.set(Some(now));
        let (page, shown) = (self.this.clone(), address.to_owned());
        gio::AppInfo::launch_default_for_uri_async(
            address,
            Some(&outside()),
            gio::Cancellable::NONE,
            move |result| {
                if let (Err(_), Some(page)) = (result, page.upgrade()) {
                    page.refused(&shown);
                }
            },
        );
    }

    /// Refuses everything but the microphone alone, for the site's own page.
    fn permission(&self, view: &WebView, request: &PermissionRequest) {
        let origin = self
            .site
            .microphone_origin(&view.uri().unwrap_or_default())
            .filter(|_| *view == self.view);
        if let Some(media) = request.downcast_ref::<UserMediaPermissionRequest>() {
            let raw = media.as_ptr();
            let screen = unsafe {
                webkit2gtk_sys::webkit_user_media_permission_is_for_display_device(raw.cast()) != 0
            };
            let microphone = media.is_for_audio_device() && !media.is_for_video_device() && !screen;
            if let Some(origin) = origin.filter(|_| microphone) {
                return self.say(PageEvent::AskMicrophone(request.clone(), origin));
            }
        }
        request.deny();
    }
}

/// For a program that is not a page: without what only those get, and not to
/// end with the bar.
fn outside() -> gio::AppLaunchContext {
    let context = gio::AppLaunchContext::new();
    for (name, value) in gate::environment_before() {
        match value {
            Some(value) => context.setenv(name, value),
            None => context.unsetenv(name),
        }
    }
    context.connect_launched(|_, _, about| {
        if let Ok(Some(process)) = glib::VariantDict::new(Some(about)).lookup::<i32>("pid") {
            give_own_scope(process as u32);
        }
    });
    context
}

/// Has the login's systemd take this process out of the bar's service, as
/// desktops do with what they start. The service ends soon after the last game,
/// and all that is in it with it: a browser that was not open before too.
/// Without systemd nothing ends it.
fn give_own_scope(process: u32) {
    let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
        return;
    };
    let properties = [
        ("Description", "Opened from the in-game chat".to_variant()),
        ("PIDs", vec![process].to_variant()),
        ("Slice", "app.slice".to_variant()),
        ("CollectMode", "inactive-or-failed".to_variant()),
    ];
    let others: [(&str, Vec<(&str, glib::Variant)>); 0] = [];
    let unit = format!("app-ferestre-link-{process}.scope");
    bus.call(
        Some("org.freedesktop.systemd1"),
        "/org/freedesktop/systemd1",
        "org.freedesktop.systemd1.Manager",
        "StartTransientUnit",
        Some(&(unit, "fail", properties.as_slice(), others.as_slice()).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
        // One that only told an open browser has ended by now.
        |_| {},
    );
}

/// Whether WebKit's sandbox works here, tried with an empty page. WebKit ends
/// this process where it cannot start one, and the parent then says why.
pub fn try_sandbox() -> bool {
    let context = WebContext::new_ephemeral();
    context.set_sandbox_enabled(true);
    let view = WebView::builder().web_context(&context).build();
    let done = Rc::new(Cell::new(false));
    let (loaded, ended, late) = (done.clone(), done.clone(), done.clone());
    view.connect_load_changed(move |_, event| {
        if event == LoadEvent::Finished {
            loaded.set(true);
        }
    });
    view.connect_web_process_terminated(move |_, _| ended.set(true));
    glib::timeout_add_local_once(Duration::from_secs(15), move || late.set(true));
    view.load_uri("about:blank");
    while !done.get() {
        glib::MainContext::default().iteration(true);
    }
    ferestre_chat::sandbox::holds()
}

/// Whether text typed now would go anywhere: WebKit's own answer to "can text
/// be inserted", so without a script in the page.
pub fn takes_text(view: &WebView, answer: impl FnOnce(bool) + 'static) {
    type Answer = Box<dyn FnOnce(bool)>;
    unsafe extern "C" fn done(
        view: *mut glib::gobject_ffi::GObject,
        result: *mut gio::ffi::GAsyncResult,
        data: glib::ffi::gpointer,
    ) {
        let answer = Box::from_raw(data.cast::<Answer>());
        let can = webkit2gtk_sys::webkit_web_view_can_execute_editing_command_finish(
            view.cast(),
            result,
            std::ptr::null_mut(),
        );
        answer(can != 0);
    }
    let data: Box<Answer> = Box::new(Box::new(answer));
    unsafe {
        webkit2gtk_sys::webkit_web_view_can_execute_editing_command(
            view.as_ptr(),
            c"InsertText".as_ptr(),
            std::ptr::null_mut(),
            Some(done),
            Box::into_raw(data).cast(),
        );
    }
}
