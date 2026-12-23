//! Opens the sign-in page. Direct builds use the system browser (RFC 8252: never an embedded
//! web view, so the app never sees a password). The Mac App Store build uses native Sign in with
//! Apple and `ASWebAuthenticationSession` for the other providers, so Apple's review rules hold.

use std::sync::OnceLock;

use crate::Provider;

/// How a Mac App Store or direct build starts a provider sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignInHow {
    /// `NSWorkspace.openURL` / the platform's default browser, then the loopback redirect.
    SystemBrowser,
    /// `ASWebAuthenticationSession`, still finishing on the loopback redirect.
    WebAuthSession,
    /// AuthenticationServices' Sign in with Apple sheet; the identity token stays in the app.
    NativeApple,
}

/// Native hooks the Mac app installs at launch. `lm-account` itself stays free of `unsafe`.
#[derive(Clone, Copy)]
pub struct MasAuth {
    /// Hashed nonce in, Apple identity token out.
    pub native_apple: fn(&str) -> Result<String, String>,
    /// Starts `ASWebAuthenticationSession` for `url`.
    pub web_auth: fn(&str) -> Result<(), String>,
    /// Dismisses a running web-auth session (loopback finished, or the person cancelled).
    pub cancel_web_auth: fn(),
}

static MAS_AUTH: OnceLock<MasAuth> = OnceLock::new();

/// Called once from the Mac app, before any sign-in.
pub fn install_mas_auth(hooks: MasAuth) {
    let _ = MAS_AUTH.set(hooks);
}

/// The Mac App Store build: sandboxed, or `LM_MAS_SIGNIN=1` for a local dry run.
pub fn mac_app_store() -> bool {
    #[cfg(test)]
    if let Some(v) = mas_override() {
        return v;
    }
    cfg!(target_os = "macos")
        && (std::env::var_os("APP_SANDBOX_CONTAINER_ID").is_some() || std::env::var("LM_MAS_SIGNIN").ok().as_deref() == Some("1"))
}

/// Which path a provider (or an email link, `None`) takes.
pub fn sign_in_how(mas: bool, provider: Option<Provider>) -> SignInHow {
    if !mas {
        SignInHow::SystemBrowser
    } else if provider == Some(Provider::Apple) {
        SignInHow::NativeApple
    } else {
        SignInHow::WebAuthSession
    }
}

/// Opens a sign-in URL: the system browser on a direct build, `ASWebAuthenticationSession` on
/// the Mac App Store build. Help › Send Feedback… still uses [`open`].
#[cfg(not(target_arch = "wasm32"))]
pub fn open_sign_in(url: &str) -> Result<(), String> {
    match sign_in_how(mac_app_store(), None) {
        SignInHow::WebAuthSession => (mas_hooks()?.web_auth)(url),
        SignInHow::SystemBrowser | SignInHow::NativeApple => open(url),
    }
}

/// Native Sign in with Apple. `hashed_nonce` is SHA-256 of the raw nonce, hex-encoded.
pub fn native_apple(hashed_nonce: &str) -> Result<String, String> {
    (mas_hooks()?.native_apple)(hashed_nonce)
}

/// Ends a Mac App Store web-auth session if one is running.
pub fn cancel_web_auth() {
    if let Some(h) = MAS_AUTH.get() {
        (h.cancel_web_auth)();
    }
}

fn mas_hooks() -> Result<MasAuth, String> {
    MAS_AUTH.get().copied().ok_or_else(|| lm_core::tn!("Mac App Store sign-in isn't available in this build.").into())
}

/// Opens `url` in the default browser. Only https addresses (and this computer's, for tests).
#[cfg(not(target_arch = "wasm32"))]
// Each platform block returns; only one is compiled, so the returns are not needless.
#[allow(clippy::needless_return)]
pub fn open(url: &str) -> Result<(), String> {
    if !crate::config::allowed_url(url) {
        return Err(format!("{url}: not opened (https only)"));
    }
    #[cfg(target_os = "macos")]
    {
        open_macos(url)
    }
    #[cfg(windows)]
    {
        let mut cmd = std::process::Command::new("rundll32.exe");
        // rundll32's URL handler takes the address as one argument, with no shell to split it at `&`.
        cmd.args(["url.dll,FileProtocolHandler", url]);
        match cmd.status() {
            Ok(s) if s.success() => Ok(()),
            Ok(s) => Err(format!("the browser couldn't be opened ({s})")),
            Err(e) => Err(format!("the browser couldn't be opened: {e}")),
        }
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let mut cmd = std::process::Command::new("xdg-open");
        cmd.arg(url);
        match cmd.status() {
            Ok(s) if s.success() => Ok(()),
            Ok(s) => Err(format!("the browser couldn't be opened ({s})")),
            Err(e) => Err(format!("the browser couldn't be opened: {e}")),
        }
    }
}

/// NSWorkspace.openURL — no `/usr/bin/open`, so a sandboxed build can open the sign-in page.
#[cfg(target_os = "macos")]
fn open_macos(url: &str) -> Result<(), String> {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSString, NSURL};
    let Some(nsurl) = NSURL::URLWithString(&NSString::from_str(url)) else {
        return Err(format!("{url}: not a URL"));
    };
    if NSWorkspace::sharedWorkspace().openURL(&nsurl) { Ok(()) } else { Err("the browser couldn't be opened".into()) }
}

#[cfg(test)]
thread_local! {
    static MAS_OVERRIDE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn mas_override() -> Option<bool> {
    MAS_OVERRIDE.with(|c| c.get())
}

/// SHA-256 of the raw Sign in with Apple nonce, hex-encoded, as Apple's request asks.
pub fn apple_nonce_hash(raw: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(raw.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Provider;

    #[test]
    fn mas_sign_in_does_not_use_the_default_browser() {
        assert_eq!(sign_in_how(true, Some(Provider::Apple)), SignInHow::NativeApple);
        assert_eq!(sign_in_how(true, Some(Provider::Google)), SignInHow::WebAuthSession);
        assert_eq!(sign_in_how(true, Some(Provider::X)), SignInHow::WebAuthSession);
        assert_eq!(sign_in_how(true, Some(Provider::GitHub)), SignInHow::WebAuthSession);
        assert_eq!(sign_in_how(true, None), SignInHow::WebAuthSession);
    }

    #[test]
    fn the_direct_build_still_opens_the_system_browser() {
        assert_eq!(sign_in_how(false, Some(Provider::Apple)), SignInHow::SystemBrowser);
        assert_eq!(sign_in_how(false, Some(Provider::Google)), SignInHow::SystemBrowser);
        assert_eq!(sign_in_how(false, None), SignInHow::SystemBrowser);
    }
}
