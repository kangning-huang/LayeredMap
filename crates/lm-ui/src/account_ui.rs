//! Settings › Account (WP7.4) and the sign-in prompt in the Ask box. Signed out, the pane offers
//! the region's ways to sign in; signed in, it says who, with Sign Out and Delete Account. The
//! work (`lm_account`) runs on a background thread; the pane shows it waiting for the browser.
//! Once a sign-in email is sent, the pane asks for its 6-digit code while the link can still be
//! clicked on this computer: whichever comes first signs in.
//! What unlocks Pro is the signed-in account's entitlement (`lm_account::entitlement`): checked
//! after signing in, at launch and every few hours, and kept with the session. The Ask box,
//! while Pro is locked, says how to unlock it ([`ask_prompt`]) and opens Settings › Account.
//! Accounts are on only when the build has an account config (`lm_account::Config::load`); without
//! one nothing here shows and Pro's features stay hidden (docs/lm/accounts-design.md).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};

use egui::{RichText, Ui, vec2};

use lm_account::{Access, Account, AccountError, AskRoute, Method, Provider, Region, User};
use lm_core::{i18n, tl, tn};

use crate::Shell;
use crate::theme::{self, BODY, CAPTION, HEADLINE, TITLE};

const WIDTH: f32 = 420.0;
const BUTTON_W: f32 = 280.0;

/// The sign-in email's sender name and subject, as the project's SMTP settings and templates set
/// them (services/ask-proxy/supabase/config.toml, docs/lm/email-signin.md). The email is in
/// English whatever the interface language, so these aren't translated.
const EMAIL_SENDER: &str = lm_core::brand::NAME;
const EMAIL_SUBJECT: &str = "Your NimbleMap sign-in code";

/// The account and the pane's state.
pub struct AccountUi {
    pub(crate) account: Option<Arc<Account>>,
    /// The region signed-out sign-in uses (from the system region; the pane can change it).
    pub(crate) region: Region,
    /// Settings is open.
    pub(crate) open: bool,
    pub(crate) email: String,
    /// Password for the temporary App Review path (`review-password-signin`).
    #[cfg(feature = "review-password-signin")]
    pub(crate) password: String,
    busy: Option<Busy>,
    /// The last outcome to show: text and whether it is a problem.
    pub(crate) message: Option<(String, bool)>,
    pub(crate) confirm_delete: bool,
    /// A developer's assistant key is present (read once: it spawns `security`).
    key_present: Option<bool>,
    /// The email was sent: the code it carries can be typed (shown until signed in or dropped).
    pub(crate) email_code: Option<EmailCode>,
    /// A typed code being checked.
    verifying: Option<Receiver<Result<User, AccountError>>>,
    /// The entitlement check in flight (`GET …/account`), and when the last one started.
    checking: Option<Receiver<Result<lm_account::Entitlement, AccountError>>>,
    last_check: Option<web_time::Instant>,
}

/// The code-entry state after "Email me a sign-in code".
#[derive(Clone, Debug)]
pub(crate) struct EmailCode {
    pub(crate) address: String,
    pub(crate) region: Region,
    /// What is in the field: digits only, at most six.
    pub(crate) code: String,
    /// The last code's problem ("That code didn't work…").
    pub(crate) error: Option<String>,
    /// The link's wait on this computer ended (10 minutes); the code still works for an hour.
    pub(crate) link_expired: bool,
    /// Put the cursor in the field on the next frame.
    focus: bool,
}

impl EmailCode {
    pub(crate) fn new(address: String, region: Region) -> EmailCode {
        EmailCode { address, region, code: String::new(), error: None, link_expired: false, focus: false }
    }
}

impl Default for AccountUi {
    fn default() -> Self {
        AccountUi {
            account: None,
            region: Region::International,
            open: false,
            email: String::new(),
            #[cfg(feature = "review-password-signin")]
            password: String::new(),
            busy: None,
            message: None,
            confirm_delete: false,
            key_present: None,
            email_code: None,
            verifying: None,
            checking: None,
            last_check: None,
        }
    }
}

/// What the background thread is doing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Doing {
    SignIn(Provider),
    EmailLink(String),
    /// Temporary App Review: email + password (`review-password-signin`).
    #[cfg(feature = "review-password-signin")]
    Password {
        email: String,
        password: String,
    },
    SignOut,
    Delete,
}

struct Busy {
    doing: Doing,
    region: Region,
    rx: Receiver<Event>,
    cancel: Arc<AtomicBool>,
}

/// What the background thread reports.
enum Event {
    /// The sign-in email went out: its code can be typed now.
    Sent,
    Done(Result<Option<User>, AccountError>),
}

impl AccountUi {
    /// An account with a config (the app's, or a test's).
    pub fn new(account: Arc<Account>, region: Region) -> AccountUi {
        AccountUi { account: Some(account), region, ..Default::default() }
    }

    /// Whether this build has accounts at all (Settings… in the menu).
    pub fn available(&self) -> bool {
        self.account.as_ref().is_some_and(|a| a.config().any())
    }

    /// Whether Pro is unlocked, and if not why (`lm_account::entitlement::access`); `developer` is
    /// the override. Without an account config: unlocked only by the override.
    pub fn access(&self, developer: bool) -> Access {
        match &self.account {
            Some(a) => a.access(developer),
            None => lm_account::entitlement::access(developer, false, false, None, 0),
        }
    }

    /// Who is signed in, and where.
    pub fn user(&self) -> Option<(User, Region)> {
        self.account.as_ref().and_then(|a| a.user())
    }

    /// The region in use: the session's when signed in, else the pane's choice.
    fn active_region(&self) -> Region {
        self.user().map_or(self.region, |(_, r)| r)
    }

    fn proxy_configured(&self) -> bool {
        self.account.as_ref().is_some_and(|a| a.config().region(self.active_region()).is_some())
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn key_present(&mut self) -> bool {
        *self.key_present.get_or_insert_with(|| lm_ask::openrouter::read_key().is_some())
    }

    #[cfg(target_arch = "wasm32")]
    fn key_present(&mut self) -> bool {
        false
    }

    /// The Ask box's route for the next request. Without an account config this is the old
    /// behaviour (the key, or nothing).
    pub fn route(&mut self) -> AskRoute {
        let proxy = self.proxy_configured();
        let env = std::env::var("LM_ASK_ROUTE").ok();
        let wants_direct = env.as_deref().is_some_and(|v| v.trim().eq_ignore_ascii_case("direct"));
        // The key is looked up only where it can change the answer (it runs `security`).
        let key = if proxy && !wants_direct { false } else { self.key_present() };
        AskRoute::choose(env.as_deref(), key, proxy)
    }

    /// Where the proxy is for the signed-in region: the Ask URL and the anon key.
    pub(crate) fn proxy_target(&self) -> Option<(Arc<Account>, String, String)> {
        let account = self.account.clone()?;
        let (_, region) = account.user()?;
        let rc = account.config().region(region)?;
        let target = (rc.ask_url(), rc.anon_key.clone());
        Some((account, target.0, target.1))
    }

    /// The Ask box shows the sign-in prompt instead of its field: the proxy is the route and
    /// nobody is signed in. Never without an account config, so no key lookup per frame.
    pub fn needs_sign_in(&self) -> bool {
        self.proxy_configured()
            && self.user().is_none()
            && !std::env::var("LM_ASK_ROUTE").ok().is_some_and(|v| v.trim().eq_ignore_ascii_case("direct"))
    }

    pub(crate) fn busy(&self) -> Option<&Doing> {
        self.busy.as_ref().map(|b| &b.doing)
    }

    /// Stops the background sign-in now: its thread ends on its own (the loopback closes within
    /// 50 ms) and whatever it would still say is dropped.
    fn drop_sign_in(&mut self) {
        if let Some(b) = self.busy.take_if(|b| matches!(b.doing, Doing::SignIn(_) | Doing::EmailLink(_))) {
            b.cancel.store(true, Ordering::SeqCst);
            lm_account::browser::cancel_web_auth();
        }
    }
}

/// Reads the account config, the stored session with its last known entitlement (no network) and
/// the system region: the app calls this once at launch. Without a config nothing changes.
#[cfg(not(target_arch = "wasm32"))]
pub fn start(shell: &mut Shell) {
    let Some(config) = lm_account::Config::load() else { return };
    let store: Arc<dyn lm_account::store::SecretStore> = match lm_account::store::system() {
        Some(s) => s,
        None => Arc::new(lm_account::store::MemoryStore::default()),
    };
    let account = Arc::new(Account::new(config, Arc::new(lm_account::http::GatedHttp), store));
    account.restore();
    let region = Region::for_system(lm_ask::reference::system_region().as_deref());
    shell.account = AccountUi::new(account, region);
}

/// Mac App Store AuthenticationServices hooks, installed by the Mac app at launch.
pub use lm_account::browser::MasAuth;

/// Mac App Store AuthenticationServices hooks, installed by the Mac app at launch.
pub fn install_mas_auth(hooks: MasAuth) {
    lm_account::browser::install_mas_auth(hooks);
}

/// Opens Settings › Account.
pub(crate) fn open(shell: &mut Shell) {
    if shell.account.available() {
        shell.account.open = true;
        shell.account.confirm_delete = false;
    }
}

/// Starts work on a background thread.
#[cfg(not(target_arch = "wasm32"))]
fn spawn(shell: &mut Shell, ctx: &egui::Context, doing: Doing) {
    let Some(account) = shell.account.account.clone() else { return };
    if shell.account.busy.is_some() {
        return;
    }
    let (tx, rx) = channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let c = cancel.clone();
    let region = shell.account.region;
    let wake = ctx.clone();
    let job = doing.clone();
    std::thread::spawn(move || {
        let sent = || {
            let _ = tx.send(Event::Sent);
            wake.request_repaint();
        };
        let r = match job {
            Doing::SignIn(p) => sign_in(&account, region, &Method::Provider(p), &c, sent).inspect(|_| check_now(&account)),
            Doing::EmailLink(e) => sign_in(&account, region, &Method::Email(e), &c, sent).inspect(|_| check_now(&account)),
            #[cfg(feature = "review-password-signin")]
            Doing::Password { email, password } => {
                account.sign_in_with_password(region, &email, &password).map(Some).inspect(|_| check_now(&account))
            }
            Doing::SignOut => account.sign_out().map(|_| None),
            Doing::Delete => account.delete_account().map(|_| None),
        };
        let _ = tx.send(Event::Done(r));
        wake.request_repaint();
    });
    shell.account.message = None;
    shell.account.busy = Some(Busy { doing, region, rx, cancel });
}

/// Checks the typed code on a background thread.
#[cfg(not(target_arch = "wasm32"))]
fn spawn_verify(shell: &mut Shell, ctx: &egui::Context) {
    let Some(account) = shell.account.account.clone() else { return };
    let Some(ec) = shell.account.email_code.as_mut() else { return };
    if shell.account.verifying.is_some() {
        return;
    }
    if lm_account::code::normalize(&ec.code).is_none() {
        ec.error = Some(AccountError::CodeFormat.to_string());
        return;
    }
    ec.error = None;
    let (tx, rx) = channel();
    let (region, address, code) = (ec.region, ec.address.clone(), ec.code.clone());
    let wake = ctx.clone();
    std::thread::spawn(move || {
        let r = account.verify_code(region, &address, &code).inspect(|_| check_now(&account));
        let _ = tx.send(r);
        wake.request_repaint();
    });
    shell.account.verifying = Some(rx);
}

/// Right after signing in: whether the account has Pro (a failure is tried again from [`poll`]).
#[cfg(not(target_arch = "wasm32"))]
fn check_now(account: &Account) {
    if let Err(e) = account.refresh_entitlement() {
        log::info!("account: Pro not checked after signing in: {e}");
    }
}

/// Asks the server whether the signed-in account has Pro: once at launch, then when the last
/// answer is old ([`lm_account::entitlement::REFRESH_EVERY`]) or, without an answer, a minute
/// after the last try. One check at a time, on a background thread; the answer lands in the
/// account, which every frame reads.
#[cfg(not(target_arch = "wasm32"))]
fn check_entitlement(shell: &mut Shell, ctx: &egui::Context) {
    if let Some(rx) = &shell.account.checking {
        match rx.try_recv() {
            Ok(r) => {
                shell.account.checking = None;
                if let Err(e) = r {
                    log::info!("account: Pro not checked: {e}");
                }
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => shell.account.checking = None,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
        }
    }
    let Some(account) = shell.account.account.clone() else { return };
    if account.user().is_none() || shell.account.busy.is_some() || shell.account.verifying.is_some() {
        return;
    }
    let retry = std::time::Duration::from_secs(lm_account::entitlement::RETRY_AFTER as u64);
    let due = match shell.account.last_check {
        None => true,
        Some(t) => t.elapsed() >= retry && account.entitlement_due(),
    };
    if !due {
        return;
    }
    shell.account.last_check = Some(web_time::Instant::now());
    let (tx, rx) = channel();
    let wake = ctx.clone();
    std::thread::spawn(move || {
        let _ = tx.send(account.refresh_entitlement());
        wake.request_repaint();
    });
    shell.account.checking = Some(rx);
}

#[cfg(target_arch = "wasm32")]
fn check_entitlement(_shell: &mut Shell, _ctx: &egui::Context) {}

#[cfg(target_arch = "wasm32")]
fn spawn_verify(shell: &mut Shell, _ctx: &egui::Context) {
    shell.account.message = Some((AccountError::NotConfigured.to_string(), true));
}

/// "Send a new email": the waiting sign-in stops and a new email goes to the same address.
fn resend(shell: &mut Shell, ctx: &egui::Context) {
    let Some(ec) = shell.account.email_code.take() else { return };
    shell.account.drop_sign_in();
    shell.account.region = ec.region;
    spawn(shell, ctx, Doing::EmailLink(ec.address));
}

/// "Use a different email": back to the ways to sign in, the address ready to edit.
fn different_email(shell: &mut Shell) {
    if let Some(ec) = shell.account.email_code.take() {
        shell.account.email = ec.address;
    }
    shell.account.drop_sign_in();
    shell.account.message = None;
}

#[cfg(target_arch = "wasm32")]
fn spawn(shell: &mut Shell, _ctx: &egui::Context, _doing: Doing) {
    shell.account.message = Some((AccountError::NotConfigured.to_string(), true));
}

#[cfg(not(target_arch = "wasm32"))]
fn sign_in(
    account: &Account,
    region: Region,
    method: &Method,
    cancel: &AtomicBool,
    sent: impl FnOnce(),
) -> Result<Option<User>, AccountError> {
    if let Method::Provider(Provider::Apple) = method
        && lm_account::browser::sign_in_how(lm_account::browser::mac_app_store(), Some(Provider::Apple))
            == lm_account::browser::SignInHow::NativeApple
    {
        let raw = lm_account::pkce::random_state().map_err(AccountError::Listener)?;
        let hashed = lm_account::browser::apple_nonce_hash(&raw);
        let id_token = lm_account::browser::native_apple(&hashed).map_err(AccountError::Listener)?;
        if cancel.load(Ordering::SeqCst) {
            return Err(AccountError::Cancelled);
        }
        return account.sign_in_with_apple(region, &id_token, &raw).map(Some);
    }
    let s = account.begin(region, method)?;
    match s.url() {
        Some(url) => lm_account::browser::open_sign_in(url).map_err(AccountError::Listener)?,
        None => sent(),
    }
    let done = account.complete(s, cancel, lm_account::SIGN_IN_TIMEOUT);
    lm_account::browser::cancel_web_auth();
    done.map(Some)
}

/// The background work's outcome, once it arrives (every frame, so a sign-in that finishes
/// after Settings was closed still lands), and the entitlement check when it is due.
pub(crate) fn poll(shell: &mut Shell, ctx: &egui::Context) {
    poll_code(shell);
    check_entitlement(shell, ctx);
    let r = loop {
        match shell.account.busy.as_ref().map(|b| b.rx.try_recv()) {
            Some(Ok(Event::Sent)) => {
                if let Some(b) = &shell.account.busy
                    && let Doing::EmailLink(address) = &b.doing
                    && !b.cancel.load(Ordering::SeqCst)
                {
                    let (address, region) = (address.clone(), b.region);
                    shell.account.email_code = Some(EmailCode { focus: true, ..EmailCode::new(address, region) });
                }
            }
            Some(Ok(Event::Done(r))) => break r,
            _ => return,
        }
    };
    let Some(b) = shell.account.busy.take() else { return };
    shell.account.confirm_delete = false;
    // The link's wait ended without signing in while the code can still be typed: say so there.
    if let (Doing::EmailLink(_), Err(e), Some(ec)) = (&b.doing, &r, shell.account.email_code.as_mut()) {
        match e {
            AccountError::Cancelled => {}
            AccountError::TimedOut => ec.link_expired = true,
            e => ec.error = Some(e.to_string()),
        }
        return;
    }
    shell.account.message = match (b.doing, r) {
        (_, Err(AccountError::Cancelled)) => None,
        (doing, Ok(_)) if is_sign_in_doing(&doing) => {
            // The Ask box's sign-in message has done its job; the entitlement was just checked.
            shell.ask.clear_message();
            shell.account.email_code = None;
            #[cfg(feature = "review-password-signin")]
            {
                shell.account.password.clear();
            }
            shell.account.last_check = Some(web_time::Instant::now());
            None
        }
        (Doing::SignOut, Ok(_)) => Some((tn!("You're signed out.").into(), false)),
        (Doing::Delete, Ok(_)) => Some((tn!("Your account was deleted.").into(), false)),
        (_, Err(e)) => Some((e.to_string(), true)),
        // Sign-out / delete success already handled; other Ok arms don't apply.
        (_, Ok(_)) => None,
    };
}

/// A typed code's answer, once it arrives.
fn poll_code(shell: &mut Shell) {
    let r = match shell.account.verifying.as_ref().map(|rx| rx.try_recv()) {
        Some(Ok(r)) => r,
        // The check ended without an answer: let the person try again.
        Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => Err(AccountError::Cancelled),
        _ => return,
    };
    shell.account.verifying = None;
    match r {
        Ok(_) => {
            // Signed in; the link's wait stops by itself (lm_account ends it). The entitlement
            // was checked on the same thread.
            shell.account.email_code = None;
            shell.account.message = None;
            shell.account.last_check = Some(web_time::Instant::now());
            shell.ask.clear_message();
        }
        Err(AccountError::Cancelled) => {}
        Err(e) => {
            if let Some(ec) = shell.account.email_code.as_mut() {
                ec.error = Some(e.to_string());
            }
        }
    }
}

/// Stops a sign-in waiting for the browser (or still sending its email).
fn cancel(shell: &mut Shell) {
    shell.account.drop_sign_in();
}

/// The Settings window, while open.
pub(crate) fn window(shell: &mut Shell, ctx: &egui::Context) {
    if !shell.account.open {
        return;
    }
    let t = *shell.theme();
    let mut close = false;
    let mut doing = None;
    let modal = egui::Modal::new(egui::Id::new("lm-settings")).show(ctx, |ui| {
        ui.set_width(WIDTH);
        ui.label(RichText::new(tl!("Settings")).font(theme::semibold(TITLE)));
        ui.add_space(4.0);
        ui.label(RichText::new(tl!("Account")).size(CAPTION).color(t.text_secondary));
        crate::form::divider(ui, &t);
        doing = crate::form::with_visible_controls(ui, &t, |ui| account_pane(shell, ui, &t));
        crate::form::divider(ui, &t);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let done = egui::Button::new(RichText::new(tl!("Done")).color(t.on_accent)).fill(t.accent).min_size(vec2(80.0, 30.0));
            if ui.add(done).clicked() {
                close = true;
            }
        });
    });
    if modal.should_close() {
        close = true;
    }
    match doing {
        Some(Pane::Start(d)) => spawn(shell, ctx, d),
        Some(Pane::Cancel) => cancel(shell),
        Some(Pane::Verify) => spawn_verify(shell, ctx),
        Some(Pane::Resend) => resend(shell, ctx),
        Some(Pane::DifferentEmail) => different_email(shell),
        None => {}
    }
    if close {
        shell.account.open = false;
        shell.account.confirm_delete = false;
    }
}

fn is_sign_in_doing(d: &Doing) -> bool {
    match d {
        Doing::SignIn(_) | Doing::EmailLink(_) => true,
        #[cfg(feature = "review-password-signin")]
        Doing::Password { .. } => true,
        _ => false,
    }
}

enum Pane {
    Start(Doing),
    Cancel,
    /// Check the typed code.
    Verify,
    Resend,
    DifferentEmail,
}

fn account_pane(shell: &mut Shell, ui: &mut Ui, t: &theme::Theme) -> Option<Pane> {
    let mut out = None;
    let offline = lm_net::offline();
    let brand = [("app", lm_core::brand::shown(false)), ("pro", lm_core::brand::shown(true))];
    match shell.account.user() {
        Some((user, region)) => {
            let how = tl!(lm_account::session::provider_label(&user.provider));
            let who = match &user.email {
                Some(e) if !e.is_empty() => e.clone(),
                _ => i18n::fmt(lm_account::session::SIGNED_IN_WITH, &[("provider", how)]),
            };
            ui.label(RichText::new(who).font(theme::semibold(HEADLINE)));
            let how = if user.email.is_some() {
                i18n::fmt("Signed in with {provider} · {region}", &[("provider", how), ("region", tl!(region.label()))])
            } else {
                tl!(region.label()).to_string()
            };
            ui.label(RichText::new(how).size(CAPTION).color(t.text_secondary));
            ui.add_space(8.0);
            match shell.account.access(false) {
                Access::NotPro => {
                    ui.label(RichText::new(i18n::fmt("{pro} isn't on for this account.", &brand)).size(BODY));
                }
                Access::Checking => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new(tl!("Checking your account…")).size(BODY));
                    });
                }
                _ => {
                    ui.label(RichText::new(i18n::fmt("{pro} is on for this account.", &brand)).size(BODY));
                }
            }
            ui.add_space(12.0);
            if shell.account.confirm_delete {
                ui.label(
                    RichText::new(i18n::fmt(
                        "Delete your {app} account? {pro} stops working on every computer you use. Your maps and files are not affected.",
                        &brand,
                    ))
                    .size(BODY),
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let del = egui::Button::new(RichText::new(tl!("Delete Account")).color(egui::Color32::WHITE)).fill(t.critical);
                    if ui.add_enabled(!offline && shell.account.busy.is_none(), del).clicked() {
                        out = Some(Pane::Start(Doing::Delete));
                    }
                    if ui.button(tl!("Cancel")).clicked() {
                        shell.account.confirm_delete = false;
                    }
                });
            } else {
                ui.horizontal(|ui| {
                    if ui.add_enabled(shell.account.busy.is_none(), egui::Button::new(tl!("Sign Out"))).clicked() {
                        out = Some(Pane::Start(Doing::SignOut));
                    }
                    let del = egui::Button::new(RichText::new(tl!("Delete Account…")).color(t.critical));
                    if ui.add_enabled(!offline && shell.account.busy.is_none(), del).clicked() {
                        shell.account.confirm_delete = true;
                    }
                });
            }
            if offline {
                ui.add_space(6.0);
                ui.label(
                    RichText::new(tl!("Working offline: Delete Account needs the network. Sign Out works offline."))
                        .size(CAPTION)
                        .color(t.text_secondary),
                );
            }
        }
        None if shell.account.email_code.is_some() => {
            ui.label(RichText::new(i18n::fmt("Sign in to use {pro}", &brand)).font(theme::semibold(HEADLINE)));
            ui.add_space(6.0);
            out = code_entry(shell, ui, t, offline);
        }
        None => {
            ui.label(RichText::new(i18n::fmt("Sign in to use {pro}", &brand)).font(theme::semibold(HEADLINE)));
            ui.add_space(2.0);
            ui.label(
                RichText::new(i18n::fmt(
                    "{pro} is free while it's new. Your account only says who you are: your maps and files never leave this computer.",
                    &brand,
                ))
                .size(CAPTION)
                .color(t.text_secondary),
            );
            ui.add_space(2.0);
            ui.label(
                RichText::new(tl!("Signing in unlocks the Ask box, voice input and the built-in world layers. The analysis tools are free without an account."))
                    .size(CAPTION)
                    .color(t.text_secondary),
            );
            ui.add_space(10.0);
            let regions = [Region::International, Region::China];
            let labels: Vec<&str> = regions.iter().map(|r| tl!(r.label())).collect();
            let sel = regions.iter().position(|r| *r == shell.account.region).unwrap_or(0);
            let idle = shell.account.busy.is_none();
            crate::form::row(ui, t, tl!("Region"), |ui| {
                if let Some(k) = crate::form::segmented(ui, t, sel, &labels, BUTTON_W)
                    && idle
                    && let Some(r) = regions.get(k)
                {
                    shell.account.region = *r;
                    shell.account.message = None;
                }
            });
            ui.add_space(10.0);
            out = sign_in_buttons(shell, ui, t, offline);
        }
    }
    if let Some((text, warning)) = &shell.account.message {
        ui.add_space(8.0);
        ui.label(RichText::new(shown(text)).size(CAPTION).color(if *warning { t.critical } else { t.text_secondary }));
    }
    out
}

fn sign_in_buttons(shell: &mut Shell, ui: &mut Ui, t: &theme::Theme, offline: bool) -> Option<Pane> {
    let region = shell.account.region;
    let providers: Vec<Provider> = shell
        .account
        .account
        .as_ref()
        .and_then(|a| a.config().region(region).map(|rc| rc.providers.iter().map(|(p, _)| *p).collect()))
        .unwrap_or_default();
    if providers.is_empty() {
        let line = match region {
            Region::China => tl!("Sign-in for mainland China (WeChat, Alipay, phone number) is coming in a later version.").to_string(),
            Region::International => error_text(&AccountError::NotConfigured),
        };
        ui.label(RichText::new(line).size(BODY).color(t.text_secondary));
        return None;
    }
    if let Some(doing) = shell.account.busy().cloned() {
        let waiting = match &doing {
            Doing::SignIn(Provider::Apple)
                if lm_account::browser::sign_in_how(lm_account::browser::mac_app_store(), Some(Provider::Apple))
                    == lm_account::browser::SignInHow::NativeApple =>
            {
                tl!("Finish signing in with Apple…").to_string()
            }
            Doing::SignIn(_) => tl!("Finish signing in in your browser…").to_string(),
            Doing::EmailLink(e) => i18n::fmt("Sending an email to {address}…", &[("address", e)]),
            #[cfg(feature = "review-password-signin")]
            Doing::Password { .. } => tl!("Signing in…").to_string(),
            Doing::SignOut => tl!("Signing out…").into(),
            Doing::Delete => tl!("Deleting your account…").into(),
        };
        let mut out = None;
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new(waiting).size(BODY));
        });
        if matches!(doing, Doing::SignIn(_) | Doing::EmailLink(_)) {
            ui.add_space(6.0);
            if ui.button(tl!("Cancel")).clicked() {
                out = Some(Pane::Cancel);
            }
        }
        return out;
    }
    let mut out = None;
    for p in providers.iter().filter(|p| **p != Provider::Email) {
        let clicked = if *p == Provider::Apple && apple_button_shows_logo(lm_account::browser::mac_app_store()) {
            apple_sign_in_button(ui, t, !offline)
        } else {
            let b = egui::Button::new(RichText::new(tl!(p.button())).size(BODY)).min_size(vec2(BUTTON_W, 30.0));
            ui.add_enabled(!offline, b).clicked()
        };
        if clicked {
            out = Some(Pane::Start(Doing::SignIn(*p)));
        }
        ui.add_space(2.0);
    }
    if providers.contains(&Provider::Email) {
        ui.add_space(6.0);
        let field = egui::TextEdit::singleline(&mut shell.account.email)
            .hint_text(tl!("Email address"))
            .desired_width(BUTTON_W)
            .id(egui::Id::new("lm-account-email"));
        let r = ui.add_enabled(!offline, field);
        crate::a11y::label(&r, tl!("Email address"));
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.add_space(2.0);
        let b = egui::Button::new(RichText::new(tl!(Provider::Email.button())).size(BODY)).min_size(vec2(BUTTON_W, 30.0));
        let ready = !shell.account.email.trim().is_empty();
        if (ui.add_enabled(!offline && ready, b).clicked() || (enter && ready)) && !offline {
            out = Some(Pane::Start(Doing::EmailLink(shell.account.email.trim().to_string())));
        }
        // Say what arrives, so the email is expected (docs/lm/email-signin.md).
        ui.add_space(4.0);
        let n = lm_account::code::LEN.to_string();
        let line = i18n::fmt("We'll email you a {n}-digit code from {sender}.", &[("n", n.as_str()), ("sender", EMAIL_SENDER)]);
        ui.add(egui::Label::new(RichText::new(line).size(CAPTION).color(t.text_secondary)).wrap());
    }

    #[cfg(feature = "review-password-signin")]
    {
        // Temporary App Review path: Connect only accepts username + password.
        ui.add_space(14.0);
        ui.label(RichText::new(tl!("App Review sign-in")).size(CAPTION).color(t.text_secondary));
        ui.add_space(4.0);
        let field = egui::TextEdit::singleline(&mut shell.account.email)
            .hint_text(tl!("Email address"))
            .desired_width(BUTTON_W)
            .id(egui::Id::new("lm-account-review-email"));
        let _ = ui.add_enabled(!offline, field);
        ui.add_space(2.0);
        let pass = egui::TextEdit::singleline(&mut shell.account.password)
            .password(true)
            .hint_text(tl!("Password"))
            .desired_width(BUTTON_W)
            .id(egui::Id::new("lm-account-review-password"));
        let pr = ui.add_enabled(!offline, pass);
        crate::a11y::label(&pr, tl!("Password"));
        let enter = pr.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.add_space(2.0);
        let b = egui::Button::new(RichText::new(tl!("Sign in with email and password")).size(BODY)).min_size(vec2(BUTTON_W, 30.0));
        let ready = !shell.account.email.trim().is_empty() && !shell.account.password.is_empty();
        if (ui.add_enabled(!offline && ready, b).clicked() || (enter && ready)) && !offline {
            out = Some(Pane::Start(Doing::Password {
                email: shell.account.email.trim().to_string(),
                password: shell.account.password.clone(),
            }));
        }
    }

    if offline {
        ui.add_space(6.0);
        ui.label(RichText::new(error_text(&AccountError::Offline)).size(CAPTION).color(t.text_secondary));
    }
    out
}

/// "We sent a code…": the 6-digit code field with Verify, Send a New Email and Use a Different
/// Email, and who sends the email and its subject. The link in the same email still works on this
/// computer meanwhile.
fn code_entry(shell: &mut Shell, ui: &mut Ui, t: &theme::Theme, offline: bool) -> Option<Pane> {
    let checking = shell.account.verifying.is_some();
    let ec = shell.account.email_code.as_mut()?;
    let mut out = None;
    let mac = cfg!(target_os = "macos");
    let n = lm_account::code::LEN.to_string();
    let args = [("address", ec.address.as_str()), ("n", n.as_str())];
    let said = if ec.link_expired {
        i18n::fmt("We sent a code to {address}. Type it below.", &args)
    } else if mac {
        i18n::fmt("We sent a code to {address}. Type it below, or click the link in the same email on this Mac.", &args)
    } else {
        i18n::fmt("We sent a code to {address}. Type it below, or click the link in the same email on this computer.", &args)
    };
    ui.label(RichText::new(said).size(BODY));
    ui.add_space(4.0);
    let from = i18n::fmt(
        "The email comes from {sender}, subject “{subject}”. If it isn't in your inbox, check your spam or junk folder.",
        &[("sender", EMAIL_SENDER), ("subject", EMAIL_SUBJECT)],
    );
    ui.label(RichText::new(from).size(CAPTION).color(t.text_secondary));
    ui.add_space(10.0);
    let label = i18n::fmt("{n}-digit code", &args);
    ui.horizontal(|ui| {
        let hint = ui.visuals().weak_text_color();
        let field = egui::TextEdit::singleline(&mut ec.code)
            .font(egui::FontId::monospace(22.0))
            .hint_text(RichText::new("000000").font(egui::FontId::monospace(22.0)).color(hint))
            .horizontal_align(egui::Align::Center)
            .desired_width(132.0)
            .margin(vec2(8.0, 5.0))
            .id(egui::Id::new("lm-account-code"));
        let r = ui.add_enabled(!offline && !checking, field);
        crate::a11y::label(&r, &label);
        if r.changed() {
            // Digits only, at most six: a pasted "123 456" or "123-456" becomes 123456.
            ec.code = lm_account::code::field_text(&ec.code);
            ec.error = None;
        }
        if std::mem::take(&mut ec.focus) {
            r.request_focus();
        }
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let ready = ec.code.len() == lm_account::code::LEN && !offline && !checking;
        let verify =
            egui::Button::new(RichText::new(tl!("Verify")).size(BODY).color(t.on_accent)).fill(t.accent).min_size(vec2(80.0, 34.0));
        if (ui.add_enabled(ready, verify).clicked() || (enter && ready)) && out.is_none() {
            out = Some(Pane::Verify);
        }
        if checking {
            ui.spinner();
        }
    });
    if let Some(err) = &ec.error {
        ui.add_space(4.0);
        let err = shown(err);
        let r = ui.label(RichText::new(&err).size(CAPTION).color(t.critical));
        crate::a11y::live(ui.ctx(), r.id, &err);
    } else if ec.link_expired {
        ui.add_space(4.0);
        let line = if mac {
            tl!("The link has stopped working on this Mac. Type the code from the email, or send a new one.")
        } else {
            tl!("The link has stopped working on this computer. Type the code from the email, or send a new one.")
        };
        ui.label(RichText::new(line).size(CAPTION).color(t.text_secondary));
    }
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        if ui.add_enabled(!offline && !checking, egui::Button::new(tl!("Send a New Email"))).clicked() {
            out = Some(Pane::Resend);
        }
        if ui.add_enabled(!checking, egui::Button::new(tl!("Use a Different Email"))).clicked() {
            out = Some(Pane::DifferentEmail);
        }
    });
    if offline {
        ui.add_space(6.0);
        ui.label(RichText::new(error_text(&AccountError::Offline)).size(CAPTION).color(t.text_secondary));
    }
    out
}

/// The Ask box's prompt in place of its field while Pro is locked (or, with the developer
/// override and the Ask proxy, while nobody is signed in): what to do, and a button that opens
/// Settings › Account.
pub(crate) fn ask_prompt(shell: &mut Shell, ui: &mut Ui, t: &theme::Theme, width: f32) {
    let pro = [("pro", lm_core::brand::shown(true))];
    let (title, line, button) = match shell.pro_access() {
        Access::NotPro => (
            i18n::fmt("{pro} isn't on for this account.", &pro),
            tl!("Settings › Account shows who is signed in and what the account includes.").to_string(),
            Some(tl!("Settings…")),
        ),
        Access::Checking => (tl!("Checking your account…").to_string(), String::new(), None),
        _ => (
            i18n::fmt("Sign in to use {pro}", &pro),
            tl!("Asking about your layers needs a free account. Your maps and files stay on this computer.").to_string(),
            Some(tl!("Sign In…")),
        ),
    };
    crate::chrome::panel_frame(t).show(ui, |ui| {
        ui.set_width(width - 2.0 * theme::PANEL_PADDING);
        let inner = width - 2.0 * theme::PANEL_PADDING;
        ui.horizontal(|ui| {
            ui.label(RichText::new(egui_phosphor::regular::SPARKLE).font(theme::icon_font(18.0)).color(t.accent));
            // The words wrap beside the button rather than running under it.
            let words = (inner - 24.0 - 96.0 - 2.0 * ui.spacing().item_spacing.x).max(120.0);
            ui.vertical(|ui| {
                ui.set_width(words);
                if button.is_none() {
                    // Checking: a spinner before the words.
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new(&title).font(theme::semibold(BODY)));
                    });
                } else {
                    ui.label(RichText::new(&title).font(theme::semibold(BODY)));
                }
                if !line.is_empty() {
                    ui.label(RichText::new(&line).size(CAPTION).color(t.text_secondary));
                }
            });
            if let Some(button) = button {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let b = egui::Button::new(RichText::new(button).color(t.on_accent)).fill(t.accent).min_size(vec2(80.0, 28.0));
                    if ui.add(b).clicked() {
                        open(shell);
                    }
                });
            }
        });
    });
}

/// What the locked Ask box says, in one line: "Sign in to use NimbleMap Pro", "NimbleMap Pro
/// isn't on for this account.", or "Checking your account…".
pub(crate) fn locked_words(access: Access) -> String {
    let pro = [("pro", lm_core::brand::shown(true))];
    match access {
        Access::NotPro => i18n::fmt("{pro} isn't on for this account.", &pro),
        Access::Checking => tl!("Checking your account…").to_string(),
        _ => i18n::fmt("Sign in to use {pro}", &pro),
    }
}

/// An account error in the interface's language.
fn error_text(e: &AccountError) -> String {
    let (template, values) = e.words();
    let mut args: Vec<(&str, &str)> = values.iter().map(|(k, v)| (*k, v.as_str())).collect();
    args.extend([("app", lm_core::brand::shown(false)), ("pro", lm_core::brand::shown(true))]);
    i18n::fmt(template, &args)
}

/// An account or Ask-service message, built in English on a background thread
/// (`lm_account::AccountError`, `lm_ask::proxy`), in the interface's language: it is matched
/// against the templates it was filled from and filled again translated, the brand as this
/// language shows it. Values written by the app itself ("no reason given") are translated too;
/// anything else (a server's words, an address) stays as it is. Text that matches nothing comes
/// back translated as a whole, or unchanged.
pub(crate) fn shown(text: &str) -> String {
    let whole = tl!(text);
    if whole != text {
        return whole.to_string();
    }
    let mut templates: Vec<&str> = lm_account::AccountError::TEMPLATES.to_vec();
    #[cfg(not(target_arch = "wasm32"))]
    templates.extend(lm_ask::proxy::TEMPLATES);
    for template in templates {
        let Some(values) = unfill(template, text) else { continue };
        let args: Vec<(&str, &str)> = values
            .into_iter()
            .map(|(k, v)| match k {
                "app" => (k, lm_core::brand::shown(false)),
                "pro" => (k, lm_core::brand::shown(true)),
                _ => (k, tl!(v)),
            })
            .collect();
        return i18n::fmt(template, &args);
    }
    text.to_string()
}

/// Official Sign in with Apple logo files from Apple Design Resources (left-aligned, medium).
/// Black artwork sits on a white button; white artwork sits on a black button. The files include
/// the padding Apple asks for; the button draws them at its full height and does not crop them.
#[cfg(test)]
const SIWA_LOGOS: &[(&str, &[u8], &str)] = &[
    (
        "logo-left-black-medium@2x.png",
        include_bytes!("../../../assets/siwa/logo-left-black-medium@2x.png"),
        "9164dbb62a9f7e3b8f5cd5ac6e5cfc71ed6390e5b8451d1dcedf156cff4b4b52",
    ),
    (
        "logo-left-white-medium@2x.png",
        include_bytes!("../../../assets/siwa/logo-left-white-medium@2x.png"),
        "8c584f57425f657c9faca9d3f0f365d27e00d786ef3a694b4f94fbc30c546ded",
    ),
    (
        "logo-left-black-medium@3x.png",
        include_bytes!("../../../assets/siwa/logo-left-black-medium@3x.png"),
        "2e188ce3061c80cdb829918b17f523bd0ac1082de67901159b4ff6f574b5f77a",
    ),
    (
        "logo-left-white-medium@3x.png",
        include_bytes!("../../../assets/siwa/logo-left-white-medium@3x.png"),
        "b547faae457d5513d740cf31f677029e9dc01d4e98fa71b8131954b10b9cdd95",
    ),
];

/// The Mac App Store button shows Apple's logo; the direct download stays text only.
pub(crate) fn apple_button_shows_logo(mas: bool) -> bool {
    mas
}

pub(crate) fn apple_button_title() -> &'static str {
    "Continue with Apple"
}

#[cfg(test)]
fn sha256_hex(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// A custom Sign in with Apple button that uses Apple Design Resources artwork, sized like the
/// other provider buttons (280×30, at least Apple's 140×30 minimum).
fn apple_sign_in_button(ui: &mut Ui, t: &theme::Theme, enabled: bool) -> bool {
    let height = 30.0;
    let (rect, response) = ui.allocate_exact_size(vec2(BUTTON_W, height), egui::Sense::click());
    let dark = t.dark;
    // Light background: black button. Dark background: white button.
    let fill = if dark { egui::Color32::WHITE } else { egui::Color32::BLACK };
    let text = if dark { egui::Color32::BLACK } else { egui::Color32::WHITE };
    let logo_bytes: &[u8] = if dark {
        include_bytes!("../../../assets/siwa/logo-left-black-medium@2x.png")
    } else {
        include_bytes!("../../../assets/siwa/logo-left-white-medium@2x.png")
    };
    ui.painter().rect(rect, theme::RADIUS_CONTROL, fill, egui::Stroke::NONE, egui::StrokeKind::Inside);
    if let Some(tex) = siwa_logo_texture(ui.ctx(), dark, logo_bytes) {
        let logo_h = height;
        let logo_w = logo_h * (tex.size()[0] as f32 / tex.size()[1] as f32);
        let logo = egui::Rect::from_min_size(rect.left_top(), vec2(logo_w, logo_h));
        ui.painter().image(tex.id(), logo, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
    }
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, tl!(apple_button_title()), theme::regular(BODY), text);
    crate::a11y::label(&response, tl!(apple_button_title()));
    enabled && response.clicked()
}

fn siwa_logo_texture(ctx: &egui::Context, dark: bool, bytes: &[u8]) -> Option<egui::TextureHandle> {
    let id = egui::Id::new(("lm-siwa-logo", dark));
    if let Some(tex) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return Some(tex);
    }
    let img = image::load_from_memory_with_format(bytes, image::ImageFormat::Png).ok()?.to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    let tex = ctx.load_texture(
        format!("siwa-logo-{dark}"),
        egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw()),
        egui::TextureOptions::LINEAR,
    );
    ctx.data_mut(|d| d.insert_temp(id, tex.clone()));
    Some(tex)
}

/// The values of `template`'s `{name}` placeholders in `text`, if `text` is `template` filled.
/// Each placeholder takes the text up to the next literal part (the last one runs to the end).
fn unfill<'a, 't>(template: &'t str, text: &'a str) -> Option<Vec<(&'t str, &'a str)>> {
    // Literal parts and the placeholder that follows each.
    let mut parts: Vec<(&str, Option<&str>)> = Vec::new();
    let mut rest = template;
    while let Some((before, after)) = rest.split_once('{') {
        let (name, tail) = after.split_once('}')?;
        parts.push((before, Some(name)));
        rest = tail;
    }
    parts.push((rest, None));
    let mut at = text.strip_prefix(parts[0].0)?;
    let mut values = Vec::new();
    for i in 0..parts.len() - 1 {
        let name = parts[i].1?;
        let next = parts[i + 1].0;
        let end = if i + 2 == parts.len() {
            // The last literal ends the text.
            if !at.ends_with(next) {
                return None;
            }
            at.len() - next.len()
        } else if next.is_empty() {
            return None;
        } else {
            at.find(next)?
        };
        values.push((name, &at[..end]));
        at = &at[end + next.len()..];
    }
    at.is_empty().then_some(values)
}

#[cfg(test)]
pub(crate) fn test_ui(signed_in: bool, region: Region) -> AccountUi {
    let acc = tests::account(tests::INTL);
    if signed_in {
        acc.adopt(lm_account::Session {
            user: User {
                id: "6f1d2c3b-4a59-4e8f-9a0b-1c2d3e4f5a6b".into(),
                provider: "google".into(),
                email: Some("kim@example.com".into()),
            },
            region: Region::International,
            access: None,
            refresh: "r".into(),
            entitlement: Some(lm_account::Entitlement { pro: true, plan: None, expires_at: None, checked_at: lm_account::now() }),
        });
    }
    let mut ui = AccountUi::new(acc, region);
    ui.key_present = Some(false);
    ui
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn account(config: &str) -> Arc<Account> {
        struct NoNet;
        impl lm_account::http::Http for NoNet {
            fn send(&self, _: &str, _: &str, _: &[(&str, String)], _: Option<&str>) -> Result<lm_account::http::Response, AccountError> {
                Err(AccountError::Network("none".into()))
            }
        }
        let c = lm_account::Config::parse(config).unwrap_or_default();
        Arc::new(Account::new(c, Arc::new(NoNet), Arc::new(lm_account::store::MemoryStore::default())))
    }

    pub(crate) const INTL: &str = r#"{"international": {"auth_url": "https://a.example", "anon_key": "k", "proxy_url": "https://a.example/f",
        "providers": ["apple", "google", "x", "email"]}}"#;

    /// Messages built in English elsewhere are recognised, and come back unchanged in English.
    #[test]
    fn messages_from_other_threads_are_recognised() {
        assert_eq!(unfill("Sign-in didn't finish: {reason}", "Sign-in didn't finish: no"), Some(vec![("reason", "no")]));
        assert_eq!(
            unfill("The sign-in service answered {status}: {reason}", "The sign-in service answered 503: a: b").map(|v| v.len()),
            Some(2)
        );
        assert_eq!(unfill("{pro} isn't on for this account.", "NimbleMap Pro isn't on."), None);
        assert_eq!(unfill("Sign-in was cancelled.", "Sign-in was cancelled."), Some(vec![]));
        for e in [
            AccountError::Offline,
            AccountError::SignedOut,
            AccountError::WrongCode,
            AccountError::CodeFormat,
            AccountError::Denied("that doesn't look like an email address".into()),
            AccountError::Server(500, "no reason given".into()),
        ] {
            assert_eq!(shown(&e.to_string()), e.to_string());
            assert_eq!(error_text(&e), e.to_string());
        }
        let monthly =
            lm_ask::proxy::error_words(429, &serde_json::json!({"error": {"code": "monthly_limit", "resets_in_seconds": 864_000}}));
        assert_eq!(shown(&monthly), monthly);
        assert_eq!(shown(lm_ask::openrouter::OFFLINE), lm_ask::openrouter::OFFLINE);
        assert_eq!(shown("a server's own words"), "a server's own words");
    }

    #[test]
    fn without_a_config_the_ask_box_is_as_before() {
        let mut a = AccountUi::default();
        assert!(!a.available() && !a.needs_sign_in());
        a.key_present = Some(true);
        assert_eq!(a.route(), AskRoute::Direct);
        a.key_present = Some(false);
        assert_eq!(a.route(), AskRoute::Unavailable);
    }

    #[test]
    fn with_a_config_signing_in_is_needed_and_the_proxy_is_used() {
        let acc = account(INTL);
        let mut a = AccountUi::new(acc.clone(), Region::International);
        a.key_present = Some(true);
        assert!(a.available());
        if std::env::var_os("LM_ASK_ROUTE").is_none() {
            assert!(a.needs_sign_in());
            assert_eq!(a.route(), AskRoute::Proxy);
        }
        acc.adopt(lm_account::Session {
            user: User { id: "u".into(), provider: "google".into(), email: Some("kim@example.com".into()) },
            region: Region::International,
            access: None,
            refresh: "r".into(),
            entitlement: None,
        });
        assert!(!a.needs_sign_in());
        // China has no service in this config: no prompt, the old route.
        let mut c = AccountUi::new(account(INTL), Region::China);
        c.key_present = Some(false);
        assert!(!c.needs_sign_in());
        assert_eq!(c.route(), AskRoute::Unavailable);
    }

    #[test]
    fn mas_apple_button_uses_official_design_resources_artwork() {
        assert!(apple_button_shows_logo(true));
        assert!(!apple_button_shows_logo(false));
        assert_eq!(apple_button_title(), "Continue with Apple");
        for (name, bytes, sha) in SIWA_LOGOS {
            assert_eq!(sha256_hex(bytes), *sha, "{name}");
            assert!(bytes.starts_with(b"\x89PNG") || bytes.starts_with(b"<?xml") || bytes.starts_with(b"<svg"), "{name}");
        }
    }
}
