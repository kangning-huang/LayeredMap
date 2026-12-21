//! Mac App Store sign-in: native Sign in with Apple, and `ASWebAuthenticationSession` for the
//! other providers. Lives in the app's macOS module so `unsafe` stays in the one allowed place.
//! The loopback redirect is unchanged: the web-auth session opens the authorize URL, the
//! provider still returns to `127.0.0.1`, and the session is cancelled once the app has the code.

use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, NSObject, NSObjectProtocol};
use objc2::{ClassType, DeclaredClass, ProtocolType, declare_class, extern_protocol, msg_send, msg_send_id, mutability};
use objc2_app_kit::{NSApplication, NSWindow};
use objc2_foundation::{MainThreadMarker, NSArray, NSData, NSError, NSOperationQueue, NSString, NSURL};

#[link(name = "AuthenticationServices", kind = "framework")]
unsafe extern "C" {}

/// How long native Sign in with Apple may wait for the sheet.
const APPLE_WAIT: Duration = Duration::from_secs(600);
/// `ASAuthorizationErrorCanceled`.
const APPLE_CANCELED: isize = 1001;

static WEB_SESSION: Mutex<Option<Retained<AnyObject>>> = Mutex::new(None);
static APPLE_KEEP: Mutex<Option<AppleKeep>> = Mutex::new(None);
static ANCHOR: OnceLock<Retained<Anchor>> = OnceLock::new();

struct AppleKeep {
    _controller: Retained<AnyObject>,
    _delegate: Retained<AppleDelegate>,
}

/// Installs the hooks `lm-account` calls on a sandboxed Mac App Store build.
pub fn install() {
    lm_ui::account_ui::install_mas_auth(lm_ui::account_ui::MasAuth { native_apple, web_auth, cancel_web_auth });
}

fn native_apple(hashed_nonce: &str) -> Result<String, String> {
    on_main({
        let nonce = hashed_nonce.to_string();
        move || start_apple(&nonce)
    })?
    .recv_timeout(APPLE_WAIT)
    .map_err(|_| "Sign in with Apple didn't finish.".to_string())?
}

fn web_auth(url: &str) -> Result<(), String> {
    on_main({
        let url = url.to_string();
        move || start_web_auth(&url)
    })?
}

fn cancel_web_auth() {
    let _ = on_main(|| {
        if let Ok(mut slot) = WEB_SESSION.lock()
            && let Some(session) = slot.take()
        {
            // SAFETY: `cancel` dismisses the session's browser view; calling it twice is a no-op.
            unsafe {
                let _: () = msg_send![&*session, cancel];
            }
        }
    });
}

fn start_apple(hashed_nonce: &str) -> Result<Receiver<Result<String, String>>, String> {
    if MainThreadMarker::new().is_none() {
        return Err("Sign in with Apple needs the main thread.".into());
    }
    let (tx, rx) = sync_channel(1);
    let provider_cls = class(c"ASAuthorizationAppleIDProvider")?;
    let controller_cls = class(c"ASAuthorizationController")?;
    // SAFETY: AuthenticationServices constructors; the controller and delegate stay retained in
    // APPLE_KEEP until a callback. The nonce is the SHA-256 hex Apple asks for.
    unsafe {
        let provider: Retained<AnyObject> = msg_send_id![provider_cls, new];
        let request: Retained<AnyObject> = msg_send_id![&*provider, createRequest];
        let nonce = NSString::from_str(hashed_nonce);
        let _: () = msg_send![&*request, setNonce: &*nonce];
        let requests = NSArray::from_retained_slice(&[request]);
        let controller: Retained<AnyObject> = msg_send_id![controller_cls, alloc];
        let controller: Retained<AnyObject> = msg_send_id![controller, initWithAuthorizationRequests: &*requests];
        let delegate = AppleDelegate::new(tx);
        let anchor = anchor();
        let _: () = msg_send![&*controller, setDelegate: &*delegate];
        let _: () = msg_send![&*controller, setPresentationContextProvider: &*anchor];
        let _: () = msg_send![&*controller, performRequests];
        *APPLE_KEEP.lock().unwrap_or_else(|e| e.into_inner()) = Some(AppleKeep { _controller: controller, _delegate: delegate });
    }
    Ok(rx)
}

fn start_web_auth(url: &str) -> Result<(), String> {
    if MainThreadMarker::new().is_none() {
        return Err("Sign-in needs the main thread.".into());
    }
    let nsurl = NSURL::URLWithString(&NSString::from_str(url)).ok_or_else(|| format!("{url}: not a URL"))?;
    // The loopback redirect is http://127.0.0.1, which is not a custom scheme. The session still
    // presents the authorize URL; the app's loopback listener takes the code, then we cancel.
    let scheme = NSString::from_str("layeredmap-auth");
    let handler = RcBlock::new(|_url: *mut NSURL, _err: *mut NSError| {});
    let cls = class(c"ASWebAuthenticationSession")?;
    // SAFETY: AuthenticationServices initialiser; the session is retained in WEB_SESSION until
    // cancel. The completion handler ignores the unused custom-scheme callback.
    unsafe {
        let session: Retained<AnyObject> = msg_send_id![cls, alloc];
        let session: Retained<AnyObject> =
            msg_send_id![session, initWithURL: &*nsurl, callbackURLScheme: &*scheme, completionHandler: &*handler];
        let anchor = anchor();
        let _: () = msg_send![&*session, setPresentationContextProvider: &*anchor];
        let started: bool = msg_send![&*session, start];
        if !started {
            return Err("the sign-in session couldn't be started".into());
        }
        if let Ok(mut slot) = WEB_SESSION.lock() {
            if let Some(old) = slot.take() {
                let _: () = msg_send![&*old, cancel];
            }
            *slot = Some(session);
        }
    }
    Ok(())
}

fn on_main<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> Result<R, String> {
    if MainThreadMarker::new().is_some() {
        return Ok(f());
    }
    let (tx, rx) = sync_channel(1);
    let block = RcBlock::new(move || {
        let _ = tx.send(f());
    });
    // SAFETY: the main queue runs the block on the main thread; we wait for that one result.
    unsafe {
        let queue: Retained<NSOperationQueue> = msg_send_id![NSOperationQueue::class(), mainQueue];
        let _: () = msg_send![&*queue, addOperationWithBlock: &*block];
    }
    rx.recv().map_err(|_| "the main thread didn't answer".into())
}

fn class(name: &std::ffi::CStr) -> Result<&'static AnyClass, String> {
    AnyClass::get(name).ok_or_else(|| format!("{} isn't available", name.to_string_lossy()))
}

fn anchor() -> Retained<Anchor> {
    ANCHOR.get_or_init(Anchor::new).clone()
}

fn presentation_window() -> Retained<NSWindow> {
    // SAFETY: AppKit window getters; AuthenticationServices calls this on the main thread.
    unsafe {
        let app: Retained<NSApplication> = msg_send_id![NSApplication::class(), sharedApplication];
        if let Some(w) = msg_send_id![&*app, keyWindow] {
            return w;
        }
        if let Some(w) = msg_send_id![&*app, mainWindow] {
            return w;
        }
        let windows: Retained<NSArray<NSWindow>> = msg_send_id![&*app, windows];
        if let Some(w) = windows.firstObject() {
            return w;
        }
        msg_send_id![NSWindow::class(), new]
    }
}

fn apple_token(authorization: &AnyObject) -> Result<String, String> {
    // SAFETY: credential is an AuthenticationServices object from a completed authorization.
    unsafe {
        let cred: Retained<AnyObject> = msg_send_id![authorization, credential];
        let data: Option<Retained<NSData>> = msg_send_id![&*cred, identityToken];
        let data = data.ok_or("Sign in with Apple didn't finish.")?;
        String::from_utf8(data.as_ref().to_vec()).map_err(|_| "Sign in with Apple didn't finish.".into())
    }
}

struct AppleDone {
    tx: SyncSender<Result<String, String>>,
}

extern_protocol!(
    unsafe trait ASAuthorizationControllerDelegate: NSObjectProtocol {
        #[method(authorizationController:didCompleteWithAuthorization:)]
        fn did_complete(&self, controller: &AnyObject, authorization: &AnyObject);

        #[method(authorizationController:didCompleteWithError:)]
        fn did_fail(&self, controller: &AnyObject, error: &NSError);
    }
    unsafe impl ProtocolType for dyn ASAuthorizationControllerDelegate {}
);

extern_protocol!(
    unsafe trait ASAuthorizationControllerPresentationContextProviding: NSObjectProtocol {
        #[method_id(presentationAnchorForAuthorizationController:)]
        fn presentation_anchor(&self, controller: &AnyObject) -> Retained<NSWindow>;
    }
    unsafe impl ProtocolType for dyn ASAuthorizationControllerPresentationContextProviding {}
);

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
            let msg = error.description().to_string();
            let code: isize = unsafe { msg_send![error, code] };
            let cancelled = code == APPLE_CANCELED;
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
