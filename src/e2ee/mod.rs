//! End-to-end encryption glue (DESIGN.md §5.9, `docs/e2ee-format.md`).
//!
//! * [`init`] registers the composer's [`EncryptionControl`](crate::conversation::EncryptionControl)
//!   and attaches an [`engine::Engine`] to every [`Session`] once its user is known: identity
//!   bootstrap (own secret store item → ask → generate), device publishing,
//!   the [`PostCipher`](crate::session::PostCipher), key transfer requests.
//! * [`open_compare_keys`] shows the safety number dialog.
//! * [`SettingsSection`] is the Settings ▸ Encryption page.
//!
//! All crypto and network work runs on background threads; the main thread only reads caches.

mod compare;
mod control;
pub mod engine;
#[cfg(test)]
mod live_tests;
mod settings_section;
mod sniff;
pub mod storage;
mod transfer_ui;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui::{App, AppContext as _, Entity, EntityId, Global, Subscription, Task, WeakEntity};
use rustymatter_crypto::PROP_ENCRYPTED;
use rustymatter_crypto::transfer::RequestKey;

pub use compare::open_compare_keys;
#[allow(unused_imports)] // API for the conversation views
pub use control::{encrypted_form, reveal_enabled};
pub use settings_section::SettingsSection;

use crate::session::{Session, SessionEvent, Sessions};
use engine::{Engine, Setup};
use storage::{FileStorage, PlatformStorage, Storage};

/// Where encryption stands for one account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Loading keys (the Keychain may be asking the user).
    Starting,
    Ready {
        created: bool,
    },
    /// There are no keys for this account here and it publishes none:
    /// keys are generated only when the user asks.
    NeedsSetup,
    /// The account already publishes devices but this Mac has no keys: the user picks between
    /// getting them from the other Mac and separate keys.
    NeedsChoice { other_devices: usize },
    /// Turned off on this Mac.
    Disabled,
    Failed(String),
}

impl From<Setup> for Status {
    fn from(setup: Setup) -> Self {
        match setup {
            Setup::Ready { created } => Status::Ready { created },
            Setup::NeedsSetup => Status::NeedsSetup,
            Setup::NeedsChoice { other_devices } => Status::NeedsChoice { other_devices },
            Setup::Disabled => Status::Disabled,
        }
    }
}

/// A key request this Mac published ("Get keys from your other Mac") and waits on.
pub struct OutgoingRequest {
    pub code: String,
    key: Arc<RequestKey>,
    started_ms: i64,
    _poll: Task<()>,
}

pub struct Account {
    pub server_id: String,
    pub server_url: String,
    pub user_id: String,
    pub session: WeakEntity<Session>,
    pub engine: Arc<Engine>,
    pub status: Status,
    /// A background operation is running (buttons are disabled meanwhile).
    pub busy: bool,
    pub request: Option<OutgoingRequest>,
    /// Incoming key requests (by public key) the user already answered or dismissed.
    answered_requests: HashSet<String>,
    /// Users whose device lists are being fetched for the lock button.
    fetching: HashSet<String>,
}

/// All accounts; views observe this entity to re-render on encryption state changes.
#[derive(Default)]
pub struct Registry {
    pub accounts: Vec<Account>,
    watchers: HashMap<EntityId, Subscription>,
}

struct RegistryGlobal(Entity<Registry>);
impl Global for RegistryGlobal {}

pub fn registry(cx: &App) -> Option<Entity<Registry>> {
    cx.try_global::<RegistryGlobal>().map(|g| g.0.clone())
}

impl Registry {
    pub fn account(&self, server_id: &str) -> Option<&Account> {
        self.accounts.iter().find(|a| a.server_id == server_id)
    }
    fn account_mut(&mut self, server_id: &str) -> Option<&mut Account> {
        self.accounts.iter_mut().find(|a| a.server_id == server_id)
    }
}

/// Registers the lock button control and hooks every `Session` (existing and future).
pub fn init(cx: &mut App) {
    if cx.has_global::<RegistryGlobal>() {
        return;
    }
    let registry = cx.new(|_| Registry::default());
    cx.set_global(RegistryGlobal(registry));
    crate::conversation::set_encryption_control(std::rc::Rc::new(control::Control), cx);

    cx.observe_new(|_: &mut Session, _, cx| {
        let session = cx.entity();
        cx.defer(move |cx| watch(session, cx));
    })
    .detach();
    let existing: Vec<Entity<Session>> = cx.try_global::<Sessions>().map(|s| s.list.clone()).unwrap_or_default();
    for session in existing {
        watch(session, cx);
    }
}

fn update_account(server_id: &str, cx: &mut App, f: impl FnOnce(&mut Account)) {
    if let Some(registry) = registry(cx) {
        registry.update(cx, |r, cx| {
            if let Some(account) = r.account_mut(server_id) {
                f(account);
                cx.notify();
            }
        });
    }
    cx.refresh_windows();
}

/// The engine of the account a session belongs to.
pub fn engine_for(session: &Entity<Session>, cx: &App) -> Option<Arc<Engine>> {
    let server_id = &session.read(cx).state.server.id;
    registry(cx)?.read(cx).account(server_id).map(|a| a.engine.clone())
}

/// The conversation notice for encrypted messages this device can't read, by the account's
/// encryption status. `None` while ready or still loading keys.
pub fn setup_notice(session: &Entity<Session>, cx: &App) -> Option<String> {
    let server_id = &session.read(cx).state.server.id;
    let status = registry(cx)?.read(cx).account(server_id)?.status.clone();
    let device = crate::ui::DEVICE;
    match status {
        Status::Ready { .. } | Status::Starting => None,
        Status::Disabled => Some(format!("Encryption is turned off on this {device}. Turn it on to read these messages.")),
        Status::Failed(_) => Some(format!("Encryption couldn't start on this {device}, so these messages can't be read.")),
        Status::NeedsSetup | Status::NeedsChoice { .. } => {
            Some(format!("Encryption isn't set up on this {device}. Set up or paste your key to read these messages."))
        }
    }
}

/// Whether `user_id` is verified (compared keys, still the same devices). For a check shield.
pub fn is_verified(session: &Entity<Session>, user_id: &str, cx: &App) -> bool {
    engine_for(session, cx).is_some_and(|e| e.is_ready() && e.is_verified(user_id))
}

/// Whether `user_id` publishes encryption keys (cache only; `false` while unknown).
pub fn uses_encryption(session: &Entity<Session>, user_id: &str, cx: &App) -> bool {
    engine_for(session, cx).and_then(|e| e.devices_of(user_id)).is_some_and(|d| !d.is_empty())
}

fn watch(session: Entity<Session>, cx: &mut App) {
    let Some(reg) = registry(cx) else { return };
    let id = session.entity_id();
    if reg.read(cx).watchers.contains_key(&id) {
        return;
    }
    let sub = cx.subscribe(&session, |session, event: &SessionEvent, cx| match event {
        SessionEvent::Connection => attach(session, cx),
        SessionEvent::Users(ids) => on_users(&session, ids, cx),
        _ => {}
    });
    reg.update(cx, |r, _| {
        r.watchers.insert(id, sub);
    });
    cx.observe_release(&session, move |_, cx| {
        if let Some(registry) = registry(cx) {
            registry.update(cx, |r, cx| {
                r.watchers.remove(&id);
                r.accounts.retain(|a| a.session.upgrade().is_some_and(|s| s.entity_id() != id));
                cx.notify();
            });
        }
    })
    .detach();
    attach(session, cx);
}

/// `~/Library/Application Support/dev.rustymatter.app` (`…-dev` with the dev server override);
/// the same directory as the session database on every platform (`dirs::data_dir`).
fn data_dir() -> PathBuf {
    let dev = std::env::var_os("RUSTYMATTER_DEV_SERVER").is_some() || std::env::var_os("RUSTYMATTER_DEV_URL").is_some();
    rustymatter_store::db::app_support_dir(dev)
}

/// The dev server and local test servers never touch the secret store: their test identities
/// live in `0600` files.
fn uses_file_storage(server_url: &str) -> bool {
    if ["RUSTYMATTER_DEV_SERVER", "RUSTYMATTER_DEV_URL", "RUSTYMATTER_E2EE_FILE_STORAGE"].iter().any(|v| std::env::var_os(v).is_some()) {
        return true;
    }
    let rest = server_url.split("://").nth(1).unwrap_or(server_url);
    let host = if rest.starts_with('[') {
        rest.split(']').next().map(|h| h.trim_start_matches('[')).unwrap_or(rest)
    } else {
        rest.split(['/', ':']).next().unwrap_or(rest)
    };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

fn attach(session: Entity<Session>, cx: &mut App) {
    let Some(registry) = registry(cx) else { return };
    let (server_id, server_url, me, client) = {
        let s = session.read(cx);
        (s.state.server.id.clone(), s.state.server.url.clone(), s.state.me.clone(), s.client())
    };
    if me.is_empty() || server_url.is_empty() {
        return;
    }
    if let Some(existing) = registry.read(cx).account(&server_id)
        && existing.user_id == me
        && existing.session.upgrade().is_some_and(|s| s == session)
    {
        return;
    }
    registry.update(cx, |r, _| r.accounts.retain(|a| a.server_id != server_id));

    let storage: Box<dyn Storage> = if uses_file_storage(&server_url) {
        Box::new(FileStorage::new(&server_url, &me, &data_dir()))
    } else {
        Box::new(PlatformStorage::new(&server_url, &me, &data_dir()))
    };
    let engine = Arc::new(Engine::new(client, &server_url, &me, storage));
    refresh_names(&session, &engine, cx);
    registry.update(cx, |r, cx| {
        r.accounts.push(Account {
            server_id: server_id.clone(),
            server_url,
            user_id: me,
            session: session.downgrade(),
            engine: engine.clone(),
            status: Status::Starting,
            busy: true,
            request: None,
            answered_requests: HashSet::new(),
            fetching: HashSet::new(),
        });
        cx.notify();
    });
    // Install the cipher right away: until keys are loaded, encrypted posts say so.
    session.update(cx, |s, cx| s.set_cipher(engine.clone(), cx));
    run(&server_id, cx, |engine| engine.bootstrap().map(Status::from));
}

/// Runs a blocking engine operation in the background, then stores the resulting status,
/// re-reveals encrypted posts and looks for key requests.
fn run(server_id: &str, cx: &mut App, op: impl FnOnce(&Engine) -> anyhow::Result<Status> + Send + 'static) {
    let Some((engine, session)) =
        registry(cx).and_then(|r| r.read(cx).account(server_id).map(|a| (a.engine.clone(), a.session.clone())))
    else {
        return;
    };
    update_account(server_id, cx, |a| a.busy = true);
    let server_id = server_id.to_owned();
    cx.spawn(async move |cx| {
        let result = cx.background_spawn(async move { op(&engine) }).await;
        cx.update(|cx| {
            let status = match result {
                Ok(status) => status,
                Err(e) => {
                    log::warn!("e2ee: {e:#}");
                    Status::Failed(format!("{e:#}"))
                }
            };
            update_account(&server_id, cx, |a| {
                a.status = status;
                a.busy = false;
            });
            if let Some(session) = session.upgrade() {
                reveal_all(&session, cx);
                check_incoming_request(&session, cx);
            }
        });
    })
    .detach();
}

/// Runs a blocking engine action that does not change the setup status.
fn run_action(server_id: &str, cx: &mut App, op: impl FnOnce(&Engine) -> anyhow::Result<()> + Send + 'static) {
    let status = registry(cx).and_then(|r| r.read(cx).account(server_id).map(|a| a.status.clone()));
    let Some(status) = status else { return };
    run(server_id, cx, move |engine| op(engine).map(|_| status));
}

/// Asks the session to run the cipher again over every loaded encrypted post.
fn reveal_all(session: &Entity<Session>, cx: &mut App) {
    let ids: Vec<String> = session
        .read(cx)
        .state
        .posts
        .iter()
        .filter(|(_, entry)| entry.post.props.contains_key(PROP_ENCRYPTED))
        .map(|(id, _)| id.clone())
        .collect();
    if ids.is_empty() {
        return;
    }
    session.update(cx, |s, cx| {
        for id in &ids {
            s.reveal_again(id, cx);
        }
    });
}

/// Display names for failure texts ("Bruno's encryption keys changed").
fn refresh_names(session: &Entity<Session>, engine: &Engine, cx: &App) {
    let state = &session.read(cx).state;
    for id in state.users.keys() {
        engine.set_display_name(id, &state.display_name(id));
    }
}

fn on_users(session: &Entity<Session>, ids: &[String], cx: &mut App) {
    let Some(engine) = engine_for(session, cx) else {
        attach(session.clone(), cx);
        return;
    };
    let state = &session.read(cx).state;
    let users: Vec<_> = ids.iter().filter_map(|id| state.user(id)).cloned().collect();
    let me = state.me.clone();
    let server_id = state.server.id.clone();
    let mut changed = false;
    for user in &users {
        changed |= engine.set_display_name(&user.id, &state.display_name(&user.id));
    }
    // Profiles carry the published devices: keep the lock button and pins current.
    changed |= engine.note_users(users.iter());
    if ids.contains(&me) {
        let waiting = registry(cx)
            .and_then(|r| r.read(cx).account(&server_id).and_then(|a| a.request.as_ref().map(|r| r.key.clone())));
        if let Some(key) = waiting {
            poll_transfer(&server_id, key, cx);
        } else {
            check_incoming_request(session, cx);
        }
    }
    // Presence flips arrive here too (most `Users` events): only a changed device list or name
    // can change what encryption shows, so only then is everything redrawn.
    if changed {
        cx.refresh_windows();
    }
}

// ---- actions used by the settings section and dialogs ------------------------------------------

/// Retry after a failure (e.g. the Keychain prompt was denied).
pub fn retry(server_id: &str, cx: &mut App) {
    run(server_id, cx, |engine| engine.bootstrap().map(Status::from));
}

pub fn set_enabled(server_id: &str, enabled: bool, cx: &mut App) {
    run(server_id, cx, move |engine| engine.set_enabled(enabled).map(Status::from));
}

/// Settings ▸ Paste key… (after the user confirmed the device id and fingerprint).
pub fn import_key(server_id: &str, identity: rustymatter_crypto::Identity, cx: &mut App) {
    run(server_id, cx, move |engine| {
        engine.import_identity(identity)?;
        Ok(Status::Ready { created: false })
    });
}

/// "Use separate keys on this Mac".
pub fn create_separate_keys(server_id: &str, cx: &mut App) {
    run(server_id, cx, |engine| {
        engine.create_identity()?;
        Ok(Status::Ready { created: true })
    });
}

/// Settings ▸ Reset keys (after confirmation).
pub fn reset_keys(server_id: &str, cx: &mut App) {
    run(server_id, cx, |engine| {
        engine.reset_identity()?;
        Ok(Status::Ready { created: true })
    });
}

/// Compare-keys dialog: mark verified / not verified.
pub fn set_verified(server_id: &str, user_id: &str, verified: bool, cx: &mut App) {
    let user_id = user_id.to_owned();
    run_action(server_id, cx, move |engine| engine.set_verified(&user_id, verified));
}

fn device_name() -> String {
    #[cfg(target_os = "macos")]
    let name = std::process::Command::new("/usr/sbin/scutil")
        .args(["--get", "ComputerName"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned());
    #[cfg(target_os = "windows")]
    let name = std::env::var("COMPUTERNAME").ok();
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let name = std::fs::read_to_string("/etc/hostname").ok().map(|n| n.trim().to_owned());
    name.filter(|n| !n.is_empty())
        .unwrap_or_else(|| if cfg!(target_os = "macos") { "Another Mac" } else { "Another computer" }.into())
}

/// New Mac: "Get keys from your other Mac". Publishes a request and waits for the answer
/// (profile update over the socket, plus a slow poll while the request is pending).
pub fn request_keys(server_id: &str, cx: &mut App) {
    let Some(engine) = registry(cx).and_then(|r| r.read(cx).account(server_id).map(|a| a.engine.clone())) else {
        return;
    };
    update_account(server_id, cx, |a| a.busy = true);
    let server_id = server_id.to_owned();
    cx.spawn(async move |cx| {
        let result = cx.background_spawn(async move { engine.request_keys(&device_name()) }).await;
        cx.update(|cx| match result {
            Ok((key, code)) => {
                let key = Arc::new(key);
                let poll = poll_while_pending(server_id.clone(), key.clone(), cx);
                update_account(&server_id, cx, |a| {
                    a.busy = false;
                    a.request = Some(OutgoingRequest { code, key, started_ms: crate::session::now_ms(), _poll: poll });
                });
            }
            Err(e) => update_account(&server_id, cx, |a| {
                a.busy = false;
                a.status = Status::Failed(format!("{e:#}"));
            }),
        });
    })
    .detach();
}

/// Fallback for when the profile update does not arrive over the socket: checks every 5 s,
/// only while the request is pending, and gives up after the format's 10 minutes.
fn poll_while_pending(server_id: String, key: Arc<RequestKey>, cx: &mut App) -> Task<()> {
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            let keep_going = cx
                .update(|cx| {
                    let pending = registry(cx).and_then(|r| {
                        r.read(cx)
                            .account(&server_id)
                            .and_then(|a| a.request.as_ref().map(|r| (r.started_ms, Arc::ptr_eq(&r.key, &key))))
                    });
                    match pending {
                        Some((started, true)) if crate::session::now_ms() - started < 600_000 => {
                            poll_transfer(&server_id, key.clone(), cx);
                            true
                        }
                        Some((_, true)) => {
                            cancel_request(&server_id, cx);
                            false
                        }
                        _ => false,
                    }
                })
                ;
            if !keep_going {
                break;
            }
        }
    })
}

fn poll_transfer(server_id: &str, key: Arc<RequestKey>, cx: &mut App) {
    let Some(engine) = registry(cx).and_then(|r| r.read(cx).account(server_id).map(|a| a.engine.clone())) else {
        return;
    };
    let server_id = server_id.to_owned();
    cx.spawn(async move |cx| {
        let result = cx.background_spawn(async move { engine.poll_transfer(&key) }).await;
        cx.update(|cx| match result {
            Ok(true) => {
                update_account(&server_id, cx, |a| {
                    a.request = None;
                    a.status = Status::Ready { created: false };
                });
                crate::ui::toast_success(format!("Encryption keys received from your other {}", crate::ui::DEVICE), cx);
                if let Some(session) = Sessions::by_server_id(&server_id, cx) {
                    reveal_all(&session, cx);
                }
            }
            Ok(false) => {}
            Err(e) => log::warn!("e2ee: key transfer: {e:#}"),
        });
    })
    .detach();
}

pub fn cancel_request(server_id: &str, cx: &mut App) {
    update_account(server_id, cx, |a| a.request = None);
    run_action(server_id, cx, |engine| engine.clear_transfer_props());
}

/// Existing Mac: looks for a fresh key request in my own profile and asks the user.
fn check_incoming_request(session: &Entity<Session>, cx: &mut App) {
    let state = &session.read(cx).state;
    let server_id = state.server.id.clone();
    let Some(me) = state.me().cloned() else { return };
    let Some(registry) = registry(cx) else { return };
    let Some(account) = registry.read(cx).account(&server_id) else { return };
    if !matches!(account.status, Status::Ready { .. }) {
        return;
    }
    let own = account.request.as_ref().map(|r| r.key.public_base64());
    let Some((request, code)) = account.engine.pending_request(&me, own.as_deref()) else { return };
    if account.answered_requests.contains(&request.public) {
        return;
    }
    update_account(&server_id, cx, |a| {
        a.answered_requests.insert(request.public.clone());
    });
    transfer_ui::ask_to_send_keys(server_id, request, code, cx);
}

#[cfg(test)]
mod wire_tests {
    #[test]
    fn api_prop_is_the_wire_prop() {
        assert_eq!(mm_api::models::E2EE_PROP, rustymatter_crypto::PROP_ENCRYPTED);
    }
}
