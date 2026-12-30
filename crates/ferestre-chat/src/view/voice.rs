//! Whether this system's WebKit can make calls.
//!
//! WebRTC is a build option of WebKitGTK that some distributions leave out,
//! and it needs a few GStreamer plugins. All of it is looked up at run time.

use std::ffi::{c_char, c_int, c_void, CStr};

/// What a call needs, and the package that usually has it.
const ELEMENTS: [(&CStr, &str); 4] = [
    (c"webrtcbin", "the GStreamer \"bad\" plugins"),
    (c"nicesrc", "the GStreamer plugin of libnice"),
    (c"opusenc", "the GStreamer \"base\" plugins"),
    (c"rtpopuspay", "the GStreamer \"good\" plugins"),
];

unsafe fn symbol<T: Copy>(library: *mut c_void, name: &CStr) -> Option<T> {
    assert_eq!(size_of::<T>(), size_of::<*mut c_void>());
    let address = libc::dlsym(library, name.as_ptr());
    (!address.is_null()).then(|| std::mem::transmute_copy(&address))
}

/// Whether WebKit lists the feature. The list is newer (2.42) than the
/// oldest WebKit this runs with.
fn webkit_has(feature: &CStr) -> Option<bool> {
    type All = unsafe extern "C" fn() -> *mut c_void;
    type Length = unsafe extern "C" fn(*mut c_void) -> usize;
    type Get = unsafe extern "C" fn(*mut c_void, usize) -> *mut c_void;
    type Name = unsafe extern "C" fn(*mut c_void) -> *const c_char;
    type Unref = unsafe extern "C" fn(*mut c_void);
    unsafe {
        let all: All = symbol(libc::RTLD_DEFAULT, c"webkit_settings_get_all_features")?;
        let length: Length = symbol(libc::RTLD_DEFAULT, c"webkit_feature_list_get_length")?;
        let get: Get = symbol(libc::RTLD_DEFAULT, c"webkit_feature_list_get")?;
        let name: Name = symbol(libc::RTLD_DEFAULT, c"webkit_feature_get_identifier")?;
        let unref: Unref = symbol(libc::RTLD_DEFAULT, c"webkit_feature_list_unref")?;
        let list = all();
        let found = (0..length(list)).any(|at| CStr::from_ptr(name(get(list, at))) == feature);
        unref(list);
        Some(found)
    }
}

/// Which plugin packages are missing.
fn missing_plugins() -> Option<Vec<&'static str>> {
    type Init = unsafe extern "C" fn(*mut c_int, *mut *mut *mut c_char, *mut c_void) -> c_int;
    type Find = unsafe extern "C" fn(*const c_char) -> *mut c_void;
    unsafe {
        let library = libc::dlopen(c"libgstreamer-1.0.so.0".as_ptr(), libc::RTLD_LAZY);
        if library.is_null() {
            return None;
        }
        let init: Init = symbol(library, c"gst_init_check")?;
        let find: Find = symbol(library, c"gst_element_factory_find")?;
        if init(
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        ) == 0
        {
            return None;
        }
        // What is found stays loaded; WebKit's own processes load it again.
        Some(
            ELEMENTS
                .iter()
                .filter(|(element, _)| find(element.as_ptr()).is_null())
                .map(|(_, package)| *package)
                .collect(),
        )
    }
}

pub fn check() -> Result<(), String> {
    if webkit_has(c"PeerConnection") == Some(false) {
        return Err("this system's WebKitGTK is built without calls (WebRTC)".into());
    }
    match missing_plugins() {
        None => Err("GStreamer does not start".into()),
        Some(missing) if missing.is_empty() => Ok(()),
        Some(missing) => Err(format!("calls need {}", missing.join(" and "))),
    }
}
