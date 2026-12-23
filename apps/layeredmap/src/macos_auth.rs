//! Mac App Store sign-in: native Sign in with Apple, and `ASWebAuthenticationSession` for the
//! other providers. Lives in the app's macOS module so `unsafe` stays in the one allowed place.
//! The loopback redirect is unchanged: the web-auth session opens the authorize URL, the
//! provider still returns to `127.0.0.1`, and the session is cancelled once the app has the code.
//!
//! `extern_protocol!` does not keep a `# Safety` doc on the generated trait, so this module
//! allows that Clippy lint and records the Objective-C contract in a SAFETY comment instead.
#![allow(clippy::missing_safety_doc)]

use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, NSObject, NSObjectProtocol};
use objc2::{ClassType, DeclaredClass, ProtocolType, declare_class, extern_protocol, msg_send, msg_send_id, mutability};
use objc2_app_kit::{NSApplication, NSWindow};
use objc2_foundation::{MainThreadMarker, NSArray, NSData, NSError, NSInteger, NSOperationQueue, NSString, NSURL};

#[link(name = "AuthenticationServices", kind = "framework")]
unsafe extern "C" {}

/// How long native Sign in with Apple may wait for the sheet.
const APPLE_WAIT: Duration = Duration::from_secs(600);
/// `ASAuthorizationErrorCanceled`.
const APPLE_CANCELED: NSInteger = 1001;

/// Holds a main-thread Objective-C object in a process-wide slot.
///
/// AuthenticationServices objects are not `Send`. Every read and write of these slots happens
/// on the main thread (`on_main` / the authorization callbacks).
struct MainSlot<T>(T);

// SAFETY: the inner object is created, used, and dropped only on the main thread. The `Mutex`
// only moves the slot between those main-thread calls.
unsafe impl<T> Send for MainSlot<T> {}
// SAFETY: same as `Send`: the slot is never accessed off the main thread.
unsafe impl<T> Sync for MainSlot<T> {}

static WEB_SESSION: Mutex<Option<MainSlot<Retained<AnyObject>>>> = Mutex::new(None);
static APPLE_KEEP: Mutex<Option<AppleKeep>> = Mutex::new(None);
static ANCHOR: OnceLock<MainSlot<Retained<Anchor>>> = OnceLock::new();

struct AppleKeep {
    _controller: MainSlot<Retained<AnyObject>>,
    _delegate: MainSlot<Retained<AppleDelegate>>,
}

/// Installs the hooks `lm-account` calls on a sandboxed Mac App Store build.
pub fn install() {
    lm_ui::account_ui::install_mas_auth(lm_ui::account_ui::MasAuth { native_apple, web_auth, cancel_web_auth });
}

fn native_apple(hashed_nonce: &str) -> Result<String, String> {
    let rx = on_main({
        let nonce = hashed_nonce.to_string();
        move || start_apple(&nonce)
    })??;
    rx.recv_timeout(APPLE_WAIT).map_err(|_| "Sign in with Apple didn't finish.".to_string())?
}

fn web_auth(url: &str) -> Result<(), String> {
    on_main({
        let url = url.to_string();
        move || start_web_auth(&url)
    })?
}

fn cancel_web_auth() {
    let _ = on_main(|| {
        if let Some(session) = WEB_SESSION.lock().unwrap_or_else(|e| e.into_inner()).take() {
            // SAFETY: `cancel` dismisses the session's browser view; calling it twice is a no-op.
            unsafe {
                let _: () = msg_send![&*session.0, cancel];
            }
        }
    });
}

fn start_apple(hashed_nonce: &str) -> Result<Receiver<Result<String, String>>, String> {
    if MainThreadMarker::new().is_none() {
        return Err("Sign in with Apple needs the main thread.".into());
    }
    let (tx, rx) = sync_channel(1);
    let provider_cls = class("ASAuthorizationAppleIDProvider")?;
    let controller_cls = class("ASAuthorizationController")?;
    // SAFETY: AuthenticationServices constructors; the controller and delegate stay retained in
    // APPLE_KEEP until a callback. The nonce is the SHA-256 hex Apple asks for. `alloc` returns
    // an uninitialized object; `initWithAuthorizationRequests:` consumes it.
    unsafe {
        let provider: Retained<AnyObject> = msg_send_id![provider_cls, new];
        let request: Retained<AnyObject> = msg_send_id![&*provider, createRequest];
        let nonce = NSString::from_str(hashed_nonce);
        let _: () = msg_send![&*request, setNonce: &*nonce];
        let requests = NSArray::from_vec(vec![request]);
        let allocated: Allocated<AnyObject> = msg_send_id![controller_cls, alloc];
        let controller: Retained<AnyObject> = msg_send_id![allocated, initWithAuthorizationRequests: &*requests];
        let delegate = AppleDelegate::new(tx);
        let anchor = anchor();
        let _: () = msg_send![&*controller, setDelegate: &*delegate];
        let _: () = msg_send![&*controller, setPresentationContextProvider: &*anchor];
        let _: () = msg_send![&*controller, performRequests];
        *APPLE_KEEP.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(AppleKeep { _controller: MainSlot(controller), _delegate: MainSlot(delegate) });
    }
    Ok(rx)
}

fn start_web_auth(url: &str) -> Result<(), String> {
    if MainThreadMarker::new().is_none() {
        return Err("Sign-in needs the main thread.".into());
    }
    // SAFETY: `URLWithString` parses the authorize URL the account code already built.
    let nsurl = unsafe { NSURL::URLWithString(&NSString::from_str(url)) }.ok_or_else(|| format!("{url}: not a URL"))?;
    // The loopback redirect is http://127.0.0.1, which is not a custom scheme. The session still
    // presents the authorize URL; the app's loopback listener takes the code, then we cancel.
    let scheme = NSString::from_str("layeredmap-auth");
    let handler = RcBlock::new(|_url: *mut NSURL, _err: *mut NSError| {});
    let cls = class("ASWebAuthenticationSession")?;
    // SAFETY: AuthenticationServices initialiser; the session is retained in WEB_SESSION until
    // cancel. The completion handler ignores the unused custom-scheme callback. `alloc` returns
    // an uninitialized object; the `initWithURL:…` call consumes it.
    unsafe {
        let allocated: Allocated<AnyObject> = msg_send_id![cls, alloc];
        let session: Retained<AnyObject> =
            msg_send_id![allocated, initWithURL: &*nsurl, callbackURLScheme: &*scheme, completionHandler: &*handler];
        let anchor = anchor();
        let _: () = msg_send![&*session, setPresentationContextProvider: &*anchor];
        let started: bool = msg_send![&*session, start];
        if !started {
            return Err("the sign-in session couldn't be started".into());
        }
        let mut slot = WEB_SESSION.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = slot.take() {
            let _: () = msg_send![&*old.0, cancel];
        }
        *slot = Some(MainSlot(session));
    }
    Ok(())
}

fn on_main<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> Result<R, String> {
    if MainThreadMarker::new().is_some() {
        return Ok(f());
    }
    let (tx, rx) = sync_channel(1);
    let job = Mutex::new(Some(f));
    let block = RcBlock::new(move || {
        if let Some(f) = job.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = tx.send(f());
        }
    });
    // SAFETY: the main queue runs the block on the main thread; we wait for that one result.
    // The queue retains the block for the duration of the operation.
    unsafe {
        let queue = NSOperationQueue::mainQueue();
        queue.addOperationWithBlock(&block);
    }
    rx.recv().map_err(|_| "the main thread didn't answer".into())
}

fn class(name: &str) -> Result<&'static AnyClass, String> {
    AnyClass::get(name).ok_or_else(|| format!("{name} isn't available"))
}

fn anchor() -> Retained<Anchor> {
    ANCHOR.get_or_init(|| MainSlot(Anchor::new())).0.clone()
}

fn presentation_window() -> Retained<NSWindow> {
    let Some(mtm) = MainThreadMarker::new() else {
        // AuthenticationServices asks for the anchor on the main thread. If that ever fails,
        // a marker is still required to allocate a window; the caller is AppKit itself.
        // SAFETY: this fallback runs only if the main-thread check failed, which AppKit does
        // not do for presentation anchors. `new_unchecked` is the remaining way to call
        // `NSWindow::new`.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        return unsafe { NSWindow::new(mtm) };
    };
    let app = NSApplication::sharedApplication(mtm);
    if let Some(w) = app.keyWindow() {
        return w;
    }
    // SAFETY: `mainWindow` is a plain AppKit getter, called on the main thread.
    if let Some(w) = unsafe { app.mainWindow() } {
        return w;
    }
    if let Some(w) = app.windows().first_retained() {
        return w;
    }
    // SAFETY: allocating a fresh window is the last-resort presentation anchor.
    unsafe { NSWindow::new(mtm) }
}

fn apple_token(authorization: &AnyObject) -> Result<String, String> {
    // SAFETY: credential is an AuthenticationServices object from a completed authorization.
    unsafe {
        let cred: Retained<AnyObject> = msg_send_id![authorization, credential];
        let data: Option<Retained<NSData>> = msg_send_id![&*cred, identityToken];
        let data = data.ok_or("Sign in with Apple didn't finish.")?;
        String::from_utf8(data.bytes().to_vec()).map_err(|_| "Sign in with Apple didn't finish.".into())
    }
}

struct AppleDone {
    tx: SyncSender<Result<String, String>>,
}

// SAFETY: the selectors and argument types match `ASAuthorizationControllerDelegate`.
extern_protocol!(
    unsafe trait ASAuthorizationControllerDelegate: NSObjectProtocol {
        #[method(authorizationController:didCompleteWithAuthorization:)]
        fn did_complete(&self, controller: &AnyObject, authorization: &AnyObject);

        #[method(authorizationController:didCompleteWithError:)]
        fn did_fail(&self, controller: &AnyObject, error: &NSError);
    }
    unsafe impl ProtocolType for dyn ASAuthorizationControllerDelegate {}
);

// SAFETY: the selector and return type match `ASAuthorizationControllerPresentationContextProviding`.
extern_protocol!(
    unsafe trait ASAuthorizationControllerPresentationContextProviding: NSObjectProtocol {
        #[method_id(presentationAnchorForAuthorizationController:)]
        fn presentation_anchor(&self, controller: &AnyObject) -> Retained<NSWindow>;
    }
    unsafe impl ProtocolType for dyn ASAuthorizationControllerPresentationContextProviding {}
);

// SAFETY: the selector and return type match `ASWebAuthenticationPresentationContextProviding`.
extern_protocol!(
    unsafe trait ASWebAuthenticationPresentationContextProviding: NSObjectProtocol {
        #[method_id(presentationAnchorForWebAuthenticationSession:)]
        fn web_anchor(&self, session: &AnyObject) -> Retained<NSWindow>;
    }
    unsafe impl ProtocolType for dyn ASWebAuthenticationPresentationContextProviding {}
);

declare_class!(
    struct AppleDelegate;

    // SAFETY: NSObject has no subclassing requirements; AppleDelegate does not implement Drop.
    unsafe impl ClassType for AppleDelegate {
        type Super = NSObject;
        type Mutability = mutability::InteriorMutable;
        const NAME: &'static str = "NimbleMapAppleAuthDelegate";
    }

    impl DeclaredClass for AppleDelegate {
        type Ivars = AppleDone;
    }

    unsafe impl NSObjectProtocol for AppleDelegate {}

    unsafe impl ASAuthorizationControllerDelegate for AppleDelegate {
        #[method(authorizationController:didCompleteWithAuthorization:)]
        fn did_complete(&self, _controller: &AnyObject, authorization: &AnyObject) {
            let result = apple_token(authorization);
            let _ = self.ivars().tx.send(result);
            APPLE_KEEP.lock().unwrap_or_else(|e| e.into_inner()).take();
        }

        #[method(authorizationController:didCompleteWithError:)]
        fn did_fail(&self, _controller: &AnyObject, error: &NSError) {
            let msg = error.localizedDescription().to_string();
            let cancelled = error.code() == APPLE_CANCELED;
            let _ = self.ivars().tx.send(Err(if cancelled { "Sign-in was cancelled.".into() } else { msg }));
            APPLE_KEEP.lock().unwrap_or_else(|e| e.into_inner()).take();
        }
    }
);

impl AppleDelegate {
    fn new(tx: SyncSender<Result<String, String>>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(AppleDone { tx });
        // SAFETY: NSObject init.
        unsafe { msg_send_id![super(this), init] }
    }
}

declare_class!(
    struct Anchor;

    // SAFETY: NSObject has no subclassing requirements; Anchor does not implement Drop.
    unsafe impl ClassType for Anchor {
        type Super = NSObject;
        type Mutability = mutability::InteriorMutable;
        const NAME: &'static str = "NimbleMapAuthAnchor";
    }

    impl DeclaredClass for Anchor {}

    unsafe impl NSObjectProtocol for Anchor {}

    unsafe impl ASAuthorizationControllerPresentationContextProviding for Anchor {
        #[method_id(presentationAnchorForAuthorizationController:)]
        fn apple_anchor(&self, _controller: &AnyObject) -> Retained<NSWindow> {
            presentation_window()
        }
    }

    unsafe impl ASWebAuthenticationPresentationContextProviding for Anchor {
        #[method_id(presentationAnchorForWebAuthenticationSession:)]
        fn web_anchor(&self, _session: &AnyObject) -> Retained<NSWindow> {
            presentation_window()
        }
    }
);

impl Anchor {
    fn new() -> Retained<Self> {
        let this = Self::alloc().set_ivars(());
        // SAFETY: NSObject init.
        unsafe { msg_send_id![super(this), init] }
    }
}
