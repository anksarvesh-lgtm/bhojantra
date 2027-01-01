//! Pure-Rust macOS system tray (`NSStatusBar`) and embedded auto-signed-in
//! `WKWebView` dashboard window for OpenWA, using the Objective-C C runtime ABI
//! directly (zero Swift / Objective-C source files).

use bhojantra_ui::openwa_bridge::{self, OpenWaOsHooks};
use std::ffi::{c_char, c_void, CString};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

#[link(name = "objc")]
extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_allocateClassPair(superclass: *mut c_void, name: *const c_char, extra_bytes: usize) -> *mut c_void;
    fn class_addMethod(cls: *mut c_void, name: *mut c_void, imp: *const c_void, types: *const c_char) -> bool;
    fn objc_registerClassPair(cls: *mut c_void);
    fn objc_msgSend();
}

#[link(name = "AppKit", kind = "framework")]
extern "C" {}

#[link(name = "WebKit", kind = "framework")]
extern "C" {}

#[link(name = "Foundation", kind = "framework")]
extern "C" {}

#[link(name = "System")]
extern "C" {
    static _dispatch_main_q: c_void;
    fn dispatch_async_f(queue: *const c_void, context: *mut c_void, work: extern "C" fn(*mut c_void));
    fn signal(sig: i32, handler: extern "C" fn(i32)) -> usize;
    fn atexit(cb: extern "C" fn()) -> i32;
    static _NSConcreteStackBlock: c_void;
}

/// C-ABI Objective-C block layout for `WKHTTPCookieStore.setCookie:completionHandler:`.
#[repr(C)]
struct BlockDescriptor {
    reserved: usize,
    size: usize,
}

#[repr(C)]
struct CookieLoadBlock {
    isa: *const c_void,
    flags: i32,
    reserved: i32,
    invoke: extern "C" fn(*mut CookieLoadBlock),
    descriptor: *const BlockDescriptor,
    webview: usize,
    request: usize,
}

static COOKIE_BLOCK_DESC: BlockDescriptor = BlockDescriptor {
    reserved: 0,
    size: std::mem::size_of::<CookieLoadBlock>(),
};

extern "C" fn on_cookie_stored_load(block: *mut CookieLoadBlock) {
    unsafe {
        let wv = (*block).webview as *mut c_void;
        let req = (*block).request as *mut c_void;
        if !wv.is_null() && !req.is_null() {
            msg1_void_ptr(wv, sel("loadRequest:"), req);
            msg0_ptr(req, sel("release"));
            msg0_ptr(wv, sel("release"));
        }
    }
}

static SIGNAL_QUIT: AtomicBool = AtomicBool::new(false);

extern "C" fn on_term_signal(_sig: i32) {
    SIGNAL_QUIT.store(true, Ordering::SeqCst);
}

extern "C" fn on_process_atexit() {
    openwa_bridge::stop_openwa_sync();
}

fn install_shutdown_handlers() {
    unsafe {
        signal(15, on_term_signal); // SIGTERM
        signal(2, on_term_signal);  // SIGINT
        let _ = atexit(on_process_atexit);
    }
    std::thread::spawn(|| {
        while !SIGNAL_QUIT.load(Ordering::SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(120));
        }
        openwa_bridge::request_quit_with_openwa_stop();
        std::process::exit(0);
    });
}

#[repr(C)]
#[derive(Copy, Clone)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct CGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

struct DashboardLaunch {
    url: String,
    cookie_token: Option<String>,
}

static TRAY_ITEM_PTR: OnceLock<usize> = OnceLock::new();
static DASH_WIN_PTR: OnceLock<Mutex<usize>> = OnceLock::new();
static TRAY_INITIALIZED: AtomicBool = AtomicBool::new(false);

#[inline]
unsafe fn msg0_ptr(obj: *mut c_void, sel: *mut c_void) -> *mut c_void {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
        std::mem::transmute(objc_msgSend as *const ());
    f(obj, sel)
}

#[inline]
unsafe fn msg1_ptr_ptr(obj: *mut c_void, sel: *mut c_void, a: *mut c_void) -> *mut c_void {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void =
        std::mem::transmute(objc_msgSend as *const ());
    f(obj, sel, a)
}

#[inline]
unsafe fn msg1_void_ptr(obj: *mut c_void, sel: *mut c_void, a: *mut c_void) {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) =
        std::mem::transmute(objc_msgSend as *const ());
    f(obj, sel, a);
}

#[inline]
unsafe fn msg1_void_bool(obj: *mut c_void, sel: *mut c_void, a: bool) {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, bool) =
        std::mem::transmute(objc_msgSend as *const ());
    f(obj, sel, a);
}

#[inline]
unsafe fn msg1_ptr_f64(obj: *mut c_void, sel: *mut c_void, a: f64) -> *mut c_void {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, f64) -> *mut c_void =
        std::mem::transmute(objc_msgSend as *const ());
    f(obj, sel, a)
}

unsafe fn sel(name: &str) -> *mut c_void {
    let c = CString::new(name).unwrap();
    sel_registerName(c.as_ptr())
}

unsafe fn cls(name: &str) -> *mut c_void {
    let c = CString::new(name).unwrap();
    objc_getClass(c.as_ptr())
}

unsafe fn nsstring(s: &str) -> *mut c_void {
    let c = CString::new(s).unwrap_or_else(|_| CString::new("").unwrap());
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_char) -> *mut c_void =
        std::mem::transmute(objc_msgSend as *const ());
    f(cls("NSString"), sel("stringWithUTF8String:"), c.as_ptr())
}

extern "C" fn act_show_window(_this: *mut c_void, _cmd: *mut c_void, _sender: *mut c_void) {
    show_main_window();
}

extern "C" fn act_open_panel(_this: *mut c_void, _cmd: *mut c_void, _sender: *mut c_void) {
    openwa_bridge::request_open_whatsapp_panel();
}

extern "C" fn act_restart_openwa(_this: *mut c_void, _cmd: *mut c_void, _sender: *mut c_void) {
    openwa_bridge::restart_openwa(false);
}

extern "C" fn act_quit_app(_this: *mut c_void, _cmd: *mut c_void, _sender: *mut c_void) {
    openwa_bridge::request_quit_with_openwa_stop();
}

fn shared_app() -> *mut c_void {
    unsafe { msg0_ptr(cls("NSApplication"), sel("sharedApplication")) }
}

extern "C" fn show_main_on_main(_ctx: *mut c_void) {
    unsafe {
        let app = shared_app();
        if app.is_null() {
            return;
        }
        msg1_void_ptr(app, sel("unhide:"), std::ptr::null_mut());
        msg1_void_bool(app, sel("activateIgnoringOtherApps:"), true);
        let windows = msg0_ptr(app, sel("windows"));
        if !windows.is_null() {
            let count_f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> u64 =
                std::mem::transmute(objc_msgSend as *const ());
            let at_f: unsafe extern "C" fn(*mut c_void, *mut c_void, u64) -> *mut c_void =
                std::mem::transmute(objc_msgSend as *const ());
            let count = count_f(windows, sel("count"));
            if count > 0 {
                let w = at_f(windows, sel("objectAtIndex:"), 0);
                if !w.is_null() {
                    msg1_void_ptr(w, sel("makeKeyAndOrderFront:"), std::ptr::null_mut());
                }
            }
        }
    }
}

extern "C" fn hide_main_on_main(_ctx: *mut c_void) {
    unsafe {
        let app = shared_app();
        if !app.is_null() {
            msg1_void_ptr(app, sel("hide:"), std::ptr::null_mut());
        }
    }
}

extern "C" fn quit_on_main(_ctx: *mut c_void) {
    unsafe {
        let app = shared_app();
        if !app.is_null() {
            msg1_void_ptr(app, sel("terminate:"), std::ptr::null_mut());
        }
    }
}

fn show_main_window() {
    unsafe {
        dispatch_async_f(&_dispatch_main_q, std::ptr::null_mut(), show_main_on_main);
    }
}

fn hide_main_window() {
    unsafe {
        dispatch_async_f(&_dispatch_main_q, std::ptr::null_mut(), hide_main_on_main);
    }
}

fn quit_application() {
    unsafe {
        dispatch_async_f(&_dispatch_main_q, std::ptr::null_mut(), quit_on_main);
    }
}

extern "C" fn update_tooltip_on_main(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    let text = unsafe { Box::from_raw(ctx as *mut String) };
    if let Some(&ptr) = TRAY_ITEM_PTR.get() {
        unsafe {
            let item = ptr as *mut c_void;
            let button = msg0_ptr(item, sel("button"));
            if !button.is_null() {
                msg1_void_ptr(button, sel("setToolTip:"), nsstring(&text));
            }
        }
    }
}

fn update_tray_status(label: &str) {
    if TRAY_ITEM_PTR.get().is_none() {
        return;
    }
    let boxed = Box::into_raw(Box::new(label.to_owned())) as *mut c_void;
    unsafe {
        dispatch_async_f(&_dispatch_main_q, boxed, update_tooltip_on_main);
    }
}

extern "C" fn close_dashboard_on_main(_ctx: *mut c_void) {
    let cell = DASH_WIN_PTR.get_or_init(|| Mutex::new(0));
    let ptr = *cell.lock().unwrap_or_else(|e| e.into_inner());
    if ptr != 0 {
        unsafe {
            msg1_void_ptr(ptr as *mut c_void, sel("orderOut:"), std::ptr::null_mut());
        }
    }
}

fn close_dashboard() {
    unsafe {
        dispatch_async_f(&_dispatch_main_q, std::ptr::null_mut(), close_dashboard_on_main);
    }
}

extern "C" fn open_dashboard_on_main(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    let launch = unsafe { Box::from_raw(ctx as *mut DashboardLaunch) };
    unsafe {
        let win_cell = DASH_WIN_PTR.get_or_init(|| Mutex::new(0));
        let mut guard = win_cell.lock().unwrap_or_else(|e| e.into_inner());

        let rect = CGRect {
            origin: CGPoint { x: 80.0, y: 80.0 },
            size: CGSize { width: 1180.0, height: 780.0 },
        };
        let win = if *guard != 0 {
            *guard as *mut c_void
        } else {
            // NSWindowStyleMask: Titled(1) | Closable(2) | Miniaturizable(4) | Resizable(8) = 15
            let alloc = msg0_ptr(cls("NSWindow"), sel("alloc"));
            let init_f: unsafe extern "C" fn(
                *mut c_void,
                *mut c_void,
                CGRect,
                u64,
                u64,
                bool,
            ) -> *mut c_void = std::mem::transmute(objc_msgSend as *const ());
            let w = init_f(alloc, sel("initWithContentRect:styleMask:backing:defer:"), rect, 15, 2, false);
            msg1_void_bool(w, sel("setReleasedWhenClosed:"), false);
            msg1_void_ptr(
                w,
                sel("setTitle:"),
                nsstring("Campus wali coffee — OpenWA Dashboard"),
            );
            *guard = w as usize;
            w
        };

        let cfg = msg0_ptr(cls("WKWebViewConfiguration"), sel("new"));
        let data_store = msg0_ptr(cls("WKWebsiteDataStore"), sel("defaultDataStore"));
        msg1_void_ptr(cfg, sel("setWebsiteDataStore:"), data_store);

        let wv_alloc = msg0_ptr(cls("WKWebView"), sel("alloc"));
        let wv_init_f: unsafe extern "C" fn(
            *mut c_void,
            *mut c_void,
            CGRect,
            *mut c_void,
        ) -> *mut c_void = std::mem::transmute(objc_msgSend as *const ());
        let webview = wv_init_f(
            wv_alloc,
            sel("initWithFrame:configuration:"),
            CGRect {
                origin: CGPoint { x: 0.0, y: 0.0 },
                size: CGSize { width: 1180.0, height: 780.0 },
            },
            cfg,
        );
        msg1_void_ptr(win, sel("setContentView:"), webview);

        let nsurl = msg1_ptr_ptr(cls("NSURL"), sel("URLWithString:"), nsstring(&launch.url));
        let req = if !nsurl.is_null() {
            msg1_ptr_ptr(cls("NSURLRequest"), sel("requestWithURL:"), nsurl)
        } else {
            std::ptr::null_mut()
        };

        // Parse the exact Set-Cookie header OpenWA issues via NSHTTPCookie, then wait for
        // WKHTTPCookieStore.setCookie:completionHandler: BEFORE calling loadRequest: (zero race!).
        let mut loaded_async = false;
        if let (Some(tok), false, false) = (launch.cookie_token.as_deref(), nsurl.is_null(), req.is_null()) {
            let hdr_dict = msg0_ptr(cls("NSMutableDictionary"), sel("dictionary"));
            let set_kv: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void) =
                std::mem::transmute(objc_msgSend as *const ());
            let set_cookie_hdr = format!("openwa_session={tok}; HttpOnly; SameSite=Strict; Path=/");
            set_kv(hdr_dict, sel("setObject:forKey:"), nsstring(&set_cookie_hdr), nsstring("Set-Cookie"));
            let parse_f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void) -> *mut c_void =
                std::mem::transmute(objc_msgSend as *const ());
            let cookies = parse_f(
                cls("NSHTTPCookie"),
                sel("cookiesWithResponseHeaderFields:forURL:"),
                hdr_dict,
                nsurl,
            );
            if !cookies.is_null() {
                let count_f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> u64 =
                    std::mem::transmute(objc_msgSend as *const ());
                let at_f: unsafe extern "C" fn(*mut c_void, *mut c_void, u64) -> *mut c_void =
                    std::mem::transmute(objc_msgSend as *const ());
                if count_f(cookies, sel("count")) > 0 {
                    let cookie = at_f(cookies, sel("objectAtIndex:"), 0);
                    let store = msg0_ptr(data_store, sel("httpCookieStore"));
                    if !cookie.is_null() && !store.is_null() {
                        msg0_ptr(webview, sel("retain"));
                        msg0_ptr(req, sel("retain"));
                        let blk = CookieLoadBlock {
                            isa: &_NSConcreteStackBlock as *const c_void,
                            flags: 0,
                            reserved: 0,
                            invoke: on_cookie_stored_load,
                            descriptor: &COOKIE_BLOCK_DESC,
                            webview: webview as usize,
                            request: req as usize,
                        };
                        let set_cookie: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *const CookieLoadBlock) =
                            std::mem::transmute(objc_msgSend as *const ());
                        // WKHTTPCookieStore copies the stack block before returning.
                        set_cookie(store, sel("setCookie:completionHandler:"), cookie, &blk);
                        loaded_async = true;
                    }
                }
            }
        }
        if !loaded_async && !req.is_null() {
            msg1_void_ptr(webview, sel("loadRequest:"), req);
        }
        msg1_void_ptr(win, sel("makeKeyAndOrderFront:"), std::ptr::null_mut());
        msg1_void_bool(shared_app(), sel("activateIgnoringOtherApps:"), true);
    }
}

fn open_dashboard(url: &str, cookie_token: Option<&str>) -> Result<(), String> {
    if !(url.starts_with("http://127.0.0.1:") || url.starts_with("http://localhost:")) {
        return Err("Refusing to open non-loopback dashboard URL".to_owned());
    }
    let payload = Box::new(DashboardLaunch {
        url: url.to_owned(),
        cookie_token: cookie_token.map(str::to_owned),
    });
    unsafe {
        dispatch_async_f(
            &_dispatch_main_q,
            Box::into_raw(payload) as *mut c_void,
            open_dashboard_on_main,
        );
    }
    Ok(())
}

/// Initializes the macOS menu-bar status item (`NSStatusBar`) once on the main thread
/// and registers all OpenWA OS hooks into `bhojantra_ui::openwa_bridge`.
pub fn init_tray_and_hooks() {
    if TRAY_INITIALIZED.swap(true, Ordering::SeqCst) {
        return;
    }
    install_shutdown_handlers();
    unsafe {
        let target_cls_name = CString::new("BhojantraOpenWaTrayTarget").unwrap();
        let existing = objc_getClass(target_cls_name.as_ptr());
        let target_cls = if existing.is_null() {
            let pair = objc_allocateClassPair(cls("NSObject"), target_cls_name.as_ptr(), 0);
            let types = CString::new("v@:@").unwrap();
            class_addMethod(pair, sel("showMainWindow:"), act_show_window as *const c_void, types.as_ptr());
            class_addMethod(pair, sel("openWhatsappPanel:"), act_open_panel as *const c_void, types.as_ptr());
            class_addMethod(pair, sel("restartOpenWa:"), act_restart_openwa as *const c_void, types.as_ptr());
            class_addMethod(pair, sel("quitApp:"), act_quit_app as *const c_void, types.as_ptr());
            objc_registerClassPair(pair);
            pair
        } else {
            existing
        };

        let target = msg0_ptr(target_cls, sel("new"));
        let bar = msg0_ptr(cls("NSStatusBar"), sel("systemStatusBar"));
        let item = msg1_ptr_f64(bar, sel("statusItemWithLength:"), -1.0);
        if !item.is_null() {
            // Retain status item for app lifetime
            msg0_ptr(item, sel("retain"));
            let button = msg0_ptr(item, sel("button"));
            if !button.is_null() {
                msg1_void_ptr(button, sel("setTitle:"), nsstring("CWC WA"));
                msg1_void_ptr(button, sel("setToolTip:"), nsstring("Campus wali coffee — OpenWA WhatsApp"));
            }

            let menu = msg0_ptr(cls("NSMenu"), sel("new"));
            let add_item = |title: &str, action: &str| {
                let it_alloc = msg0_ptr(cls("NSMenuItem"), sel("alloc"));
                let init_f: unsafe extern "C" fn(
                    *mut c_void,
                    *mut c_void,
                    *mut c_void,
                    *mut c_void,
                    *mut c_void,
                ) -> *mut c_void = std::mem::transmute(objc_msgSend as *const ());
                let mi = init_f(
                    it_alloc,
                    sel("initWithTitle:action:keyEquivalent:"),
                    nsstring(title),
                    sel(action),
                    nsstring(""),
                );
                msg1_void_ptr(mi, sel("setTarget:"), target);
                msg1_void_ptr(menu, sel("addItem:"), mi);
            };
            add_item("Show Campus wali coffee", "showMainWindow:");
            add_item("Open WhatsApp Panel", "openWhatsappPanel:");
            add_item("Restart OpenWA Engine", "restartOpenWa:");
            let sep = msg0_ptr(cls("NSMenuItem"), sel("separatorItem"));
            msg1_void_ptr(menu, sel("addItem:"), sep);
            add_item("Quit (Stops OpenWA)", "quitApp:");
            msg1_void_ptr(item, sel("setMenu:"), menu);
            let _ = TRAY_ITEM_PTR.set(item as usize);
        }
    }

    openwa_bridge::register_os_hooks(OpenWaOsHooks {
        show_main_window,
        hide_main_window,
        quit_application,
        open_dashboard,
        close_dashboard,
        update_tray_status,
    });
}
