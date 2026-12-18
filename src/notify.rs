//! Desktop notifications, sounds and the dock badge (DESIGN.md §5.10).
//!
//! Rules: never for my own posts, system posts, the conversation visible in the key window, or
//! while my status is Do not disturb; otherwise the channel's `desktop` notify prop (falling back
//! to my account's), muted channels only for mentions, DMs/GMs always count as mentions, and
//! replies in followed threads when the account says `desktop_threads: all`.
//!
//! App settings come from `crate::settings::settings(cx)`: `notify` (All / Mentions /
//! Off: the default level; a channel's own level overrides it unless Off), `sound`,
//! `hide_content`, `badge_dot` (dock "•" when there are only unreads), `bounce_on_mention`.
//!
//! Platforms: macOS UNUserNotificationCenter in the bundled app (asks permission once, banners
//! grouped per channel and cleared when it is read), NSUserNotificationCenter for unbundled dev
//! builds (+ dock badge / bounce); Linux freedesktop notifications with click-to-open; Windows
//! toasts with click-to-open (taskbar badge and flash live in `crate::taskbar`).

use crate::session::{ChannelType, Presence, ServerState, Sessions};
use gpui::{App, Global};

#[derive(Debug, Clone, PartialEq)]
pub struct Decision {
    pub title: String,
    pub subtitle: Option<String>,
    pub body: String,
    pub channel_id: String,
    pub post_id: String,
}

/// A click on a notification: open this post.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenRequest {
    pub server_id: String,
    pub channel_id: String,
    pub post_id: String,
}

type OpenHandler = std::rc::Rc<dyn Fn(&OpenRequest, &mut App)>;

#[derive(Default)]
struct NotifyGlobal {
    on_open: Option<OpenHandler>,
    badge: Option<String>,
}

impl Global for NotifyGlobal {}

/// Whether macOS lets the bundled app show notifications. `Unknown` for dev builds and other
/// platforms, where there is nothing to ask.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Permission {
    #[default]
    Unknown,
    NotDetermined,
    Denied,
    Allowed,
}

/// The last known [`Permission`] (a GPUI global, so views can `observe_global` it).
#[derive(Default)]
pub struct NotifyPermission(pub Permission);

impl Global for NotifyPermission {}

/// Registers globals. Idempotent; `session::init` calls it.
pub fn init(cx: &mut App) {
    if cx.has_global::<NotifyGlobal>() {
        return;
    }
    cx.set_global(NotifyGlobal::default());
    cx.set_global(NotifyPermission::default());
    #[cfg(target_os = "macos")]
    {
        // Permission answers come from UserNotifications' queue (bundled builds only).
        let rx = platform::permission_updates();
        cx.spawn(async move |cx| {
            while let Ok(p) = rx.recv().await {
                cx.update(|cx| cx.set_global(NotifyPermission(p)));
            }
        })
        .detach();
    }
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    {
        // Banner clicks arrive on the main thread through the notification center delegate and
        // are forwarded here; awaiting the channel costs nothing while idle (no timer).
        let rx = platform::init();
        cx.spawn(async move |cx| {
            while let Ok(req) = rx.recv().await {
                cx.update(|cx| open(req, cx));
            }
        })
        .detach();
    }
}

pub fn permission(cx: &App) -> Permission {
    cx.try_global::<NotifyPermission>().map(|p| p.0).unwrap_or_default()
}

/// Re-reads the permission (the user may have changed it in System Settings); the answer
/// updates [`NotifyPermission`].
pub fn refresh_permission() {
    #[cfg(target_os = "macos")]
    platform::query_permission();
}

/// Opens System Settings → Notifications.
pub fn open_system_settings(cx: &mut App) {
    cx.open_url("x-apple.systempreferences:com.apple.Notifications-Settings.extension");
}

/// A conversation was read here: clear its banners from Notification Center (bundled macOS app).
pub fn channel_read(server_id: &str, channel_id: &str) {
    #[cfg(target_os = "macos")]
    platform::remove_delivered(server_id, channel_id);
    #[cfg(not(target_os = "macos"))]
    let _ = (server_id, channel_id);
}

/// The shell registers how a clicked notification opens a post.
pub fn set_open_handler(f: impl Fn(&OpenRequest, &mut App) + 'static, cx: &mut App) {
    init(cx);
    cx.global_mut::<NotifyGlobal>().on_open = Some(std::rc::Rc::new(f));
}

/// Pure decision: should this post notify, and with what text?
pub fn decide(state: &ServerState, post_id: &str, mentioned: bool, app_level: &str) -> Option<Decision> {
    let entry = state.post(post_id)?;
    let post = &entry.post;
    if post.user_id == state.me || post.is_system() || post.delete_at > 0 {
        return None;
    }
    if matches!(state.presence(&state.me), Presence::Dnd) {
        return None;
    }
    let channel = state.channels.get(&post.channel_id)?;
    // On screen in the key window.
    if state.window_active {
        let thread_open = !post.root_id.is_empty() && state.viewing_thread.as_deref() == Some(post.root_id.as_str());
        let channel_open = state.viewing_channel.as_deref() == Some(post.channel_id.as_str());
        if thread_open || (channel_open && (post.root_id.is_empty() || !state.crt_enabled())) {
            return None;
        }
    }
    let dm = channel.kind.is_dm_or_gm();
    let mentioned = mentioned || dm;
    let me = state.me();
    let account_level = me.and_then(|u| u.notify_props.get("desktop")).map(String::as_str).unwrap_or("mention");
    let member = state.members.get(&post.channel_id);
    let channel_level = member.and_then(|m| m.notify_props.get("desktop")).map(String::as_str).unwrap_or("default");
    let level = match app_level {
        "none" => "none",
        _ if channel_level != "default" && !channel_level.is_empty() => channel_level,
        "all" | "mention" => app_level,
        _ => account_level,
    };
    let muted = state.is_muted(&post.channel_id);
    let in_followed_thread = !post.root_id.is_empty()
        && state.crt_enabled()
        && (state.thread(&post.root_id).is_some_and(|t| t.following)
            || state.post(&post.root_id).is_some_and(|r| r.post.user_id == state.me || r.post.is_following == Some(true)))
        && me.and_then(|u| u.notify_props.get("desktop_threads")).map(String::as_str).unwrap_or("all") == "all";
    let notify = match level {
        "none" => false,
        "all" => !muted || mentioned,
        _ => mentioned || in_followed_thread,
    };
    if !notify {
        return None;
    }
    let sender = state.display_name(&post.user_id);
    let sender = if post.from_webhook() {
        post.prop_str("override_username").map(String::from).unwrap_or(sender)
    } else {
        sender
    };
    let (title, subtitle) = match channel.kind {
        ChannelType::Direct => (sender, None),
        ChannelType::Group => (sender, Some(state.channel_name(&post.channel_id))),
        _ => (sender, Some(format!("in #{}", state.channel_name(&post.channel_id)))),
    };
    let mut body = rustymatter_markdown::plain_text(entry.text()).trim().to_string();
    if body.chars().count() > 300 {
        body = body.chars().take(299).collect::<String>() + "…";
    }
    let files = entry.files();
    if body.is_empty() {
        body = match files.first() {
            Some(f) if files.len() == 1 => format!("📎 {}", f.name),
            Some(_) => format!("📎 {} files", files.len()),
            None if post.is_encrypted() => "Encrypted message".into(),
            None => "Sent a message".into(),
        };
    }
    Some(Decision { title, subtitle, body, channel_id: post.channel_id.clone(), post_id: post.id.clone() })
}

/// Called by `Session` for every live post from someone else.
pub fn post_arrived(state: &ServerState, post_id: &str, mentioned: bool, cx: &mut App) {
    use crate::settings::NotifyMode;
    init(cx);
    let prefs = crate::settings::settings(cx);
    let app_level = match prefs.notify {
        NotifyMode::All => "all",
        NotifyMode::Mentions => "mention",
        NotifyMode::Off => "none",
    };
    let Some(mut d) = decide(state, post_id, mentioned, app_level) else { return };
    if prefs.hide_content {
        let encrypted = state.post(post_id).is_some_and(|e| e.post.is_encrypted());
        d.body = if encrypted { "Encrypted message".into() } else { "New message".into() };
    }
    let sound = prefs.sound.as_str();
    let is_mention = mentioned || state.channels.get(&d.channel_id).is_some_and(|c| c.kind.is_dm_or_gm());
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    {
        platform::deliver(&state.server.id, &d, sound);
        if is_mention && prefs.bounce_on_mention {
            platform::bounce();
            #[cfg(target_os = "windows")]
            crate::taskbar::flash(cx);
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    let _ = (d, sound, is_mention);
}

/// Opens a post as if its notification was clicked.
pub fn open(req: OpenRequest, cx: &mut App) {
    init(cx);
    cx.activate(true);
    if let Some(f) = cx.global::<NotifyGlobal>().on_open.clone() {
        f(&req, cx);
    }
}

/// Debug builds: delivers a banner for `req` and runs its click path as AppKit would (selftest).
/// Returns false when the process has no notification center.
#[cfg(all(debug_assertions, target_os = "macos"))]
pub fn simulate_click(req: &OpenRequest) -> bool {
    let d = Decision {
        title: "Rustymatter selftest".into(),
        subtitle: None,
        body: "click path".into(),
        channel_id: req.channel_id.clone(),
        post_id: req.post_id.clone(),
    };
    platform::simulate_click(&req.server_id, &d)
}

/// Dock badge text: total mentions across servers; "•" when only unreads (setting).
pub fn badge_text(mentions: u32, unreads: bool, dots: bool) -> Option<String> {
    if mentions > 0 {
        Some(if mentions > 99 { "99+".into() } else { mentions.to_string() })
    } else if unreads && dots {
        Some("•".into())
    } else {
        None
    }
}

/// Recomputes the dock badge from all sessions. Must not run inside a `Session` update.
pub fn refresh_badge(cx: &mut App) {
    init(cx);
    let sessions = cx.try_global::<Sessions>().map(|s| s.list.clone()).unwrap_or_default();
    let mut mentions = 0;
    let mut unreads = false;
    for s in &sessions {
        let st = &s.read(cx).state;
        mentions += st.total_mentions();
        unreads |= st.has_unreads();
    }
    let dots = crate::settings::settings(cx).badge_dot;
    let text = badge_text(mentions, unreads, dots);
    // Every time, not only on change: a taskbar button that didn't exist yet gets it now
    // (the taskbar module skips windows that already show this badge).
    #[cfg(target_os = "windows")]
    crate::taskbar::set_badge(text.as_deref(), cx);
    let g = cx.global_mut::<NotifyGlobal>();
    if g.badge == text {
        return;
    }
    g.badge = text.clone();
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    platform::set_badge(text.as_deref());
}

/// Notification sounds this platform offers, as (setting value, label); "default" comes first.
/// macOS: the system alert sounds (NSSound names). Windows: the toast sounds. Linux: freedesktop
/// sound-theme names.
#[cfg(target_os = "macos")]
pub const SOUNDS: &[(&str, &str)] = &[
    ("default", "Glass (default)"),
    ("Ping", "Ping"),
    ("Pop", "Pop"),
    ("Tink", "Tink"),
    ("Purr", "Purr"),
    ("Blow", "Blow"),
    ("Bottle", "Bottle"),
    ("Frog", "Frog"),
    ("Funk", "Funk"),
    ("Hero", "Hero"),
    ("Morse", "Morse"),
    ("Submarine", "Submarine"),
    ("Sosumi", "Sosumi"),
    ("Basso", "Basso"),
];
#[cfg(target_os = "windows")]
pub const SOUNDS: &[(&str, &str)] =
    &[("default", "Default"), ("IM", "Instant message"), ("Mail", "Mail"), ("SMS", "Text message"), ("Reminder", "Reminder")];
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub const SOUNDS: &[(&str, &str)] =
    &[("default", "Message (default)"), ("bell", "Bell"), ("complete", "Complete"), ("dialog-information", "Information")];

/// Plays a notification sound once, so Settings can let you hear it (macOS only: Windows and
/// Linux play their sounds as part of a notification, so there is nothing to play on its own).
pub fn preview_sound(sound: &str) {
    #[cfg(target_os = "macos")]
    platform::play(sound);
    #[cfg(not(target_os = "macos"))]
    let _ = sound;
}

/// `refresh_badge` on the next effect cycle (safe to call while a `Session` is being updated).
pub fn refresh_badge_deferred(cx: &mut App) {
    cx.defer(refresh_badge);
}

#[cfg(target_os = "macos")]
mod platform {
    //! Bundled builds (`…/Rustymatter.app/Contents/MacOS/`) post through `UNUserNotificationCenter`:
    //! it asks for permission once, lists the app in System Settings → Notifications and groups
    //! banners per channel (`threadIdentifier`). UserNotifications needs a bundle, so unbundled dev
    //! builds keep `NSUserNotificationCenter` under Terminal's identity. Either way our delegate
    //! turns a click into an `OpenRequest` on `CLICKS`, which `notify::init`'s task receives on the
    //! main thread. Nothing waits or polls between notifications.
    #![allow(deprecated)] // NSUserNotification: unbundled dev builds only.

    use super::{Decision, OpenRequest, Permission};
    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{AnyThread, ClassType, MainThreadMarker, define_class, msg_send};
    use objc2_app_kit::{NSApplication, NSRequestUserAttentionType, NSSound};
    use objc2_foundation::{NSArray, NSBundle, NSDictionary, NSError, NSString, NSUserNotification, NSUserNotificationCenter, NSUserNotificationCenterDelegate};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent, UNNotification, UNNotificationDefaultActionIdentifier,
        UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse, UNNotificationSettings, UNUserNotificationCenter,
        UNUserNotificationCenterDelegate,
    };
    use std::ptr::NonNull;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, Ordering};

    static CLICKS: OnceLock<async_channel::Sender<OpenRequest>> = OnceLock::new();
    static PERMISSION: OnceLock<async_channel::Sender<Permission>> = OnceLock::new();
    /// The user turned Rustymatter's notifications off: no banner, so no sound either.
    static DENIED: AtomicBool = AtomicBool::new(false);
    const KEYS: [&str; 3] = ["rm_server", "rm_channel", "rm_post"];

    /// Running from an .app with a bundle id (UserNotifications raises without one).
    fn bundled() -> bool {
        static BUNDLED: OnceLock<bool> = OnceLock::new();
        *BUNDLED.get_or_init(|| {
            let in_app = std::env::current_exe()
                .ok()
                .and_then(|p| p.to_str().map(|s| s.contains(".app/Contents/MacOS/")))
                .unwrap_or(false);
            in_app && NSBundle::mainBundle().bundleIdentifier().is_some()
        })
    }

    define_class!(
        // SAFETY: NSObject subclass without ivars; the delegate methods match the protocol.
        #[unsafe(super(NSObject))]
        #[name = "RustymatterNotificationDelegate"]
        struct LegacyDelegate;

        unsafe impl NSObjectProtocol for LegacyDelegate {}

        unsafe impl NSUserNotificationCenterDelegate for LegacyDelegate {
            #[unsafe(method(userNotificationCenter:didActivateNotification:))]
            fn did_activate(&self, center: &NSUserNotificationCenter, notification: &NSUserNotification) {
                if let Some(info) = notification.userInfo() {
                    send_click(request_of(|k| info.objectForKey(k)));
                }
                center.removeDeliveredNotification(notification);
            }

            /// Show banners while the app is frontmost too (the rules already skip what is on screen).
            #[unsafe(method(userNotificationCenter:shouldPresentNotification:))]
            fn should_present(&self, _center: &NSUserNotificationCenter, _notification: &NSUserNotification) -> bool {
                true
            }
        }
    );

    impl LegacyDelegate {
        fn new() -> Retained<Self> {
            let this = Self::alloc().set_ivars(());
            // SAFETY: plain NSObject init.
            unsafe { msg_send![super(this), init] }
        }
    }

    define_class!(
        // SAFETY: NSObject subclass without ivars; the methods match UNUserNotificationCenterDelegate.
        // UserNotifications may call it on any thread: it only sends on a channel.
        #[unsafe(super(NSObject))]
        #[name = "RustymatterUNDelegate"]
        struct UnDelegate;

        unsafe impl NSObjectProtocol for UnDelegate {}

        unsafe impl UNUserNotificationCenterDelegate for UnDelegate {
            /// A click on the banner (or its Notification Center entry) opens the post.
            #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
            fn did_receive(&self, _center: &UNUserNotificationCenter, response: &UNNotificationResponse, done: &block2::DynBlock<dyn Fn()>) {
                // SAFETY: a constant NSString exported by UserNotifications.
                let default_action = unsafe { UNNotificationDefaultActionIdentifier };
                if response.actionIdentifier().isEqualToString(default_action) {
                    let info = response.notification().request().content().userInfo();
                    send_click(request_of(|k| info.objectForKey(k)));
                }
                done.call(());
            }

            /// Banners show while the app is frontmost too (`decide` already skips what is on screen).
            #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
            fn will_present(
                &self,
                _center: &UNUserNotificationCenter,
                _notification: &UNNotification,
                done: &block2::DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
            ) {
                done.call((UNNotificationPresentationOptions::Banner | UNNotificationPresentationOptions::List,));
            }
        }
    );

    impl UnDelegate {
        fn new() -> Retained<Self> {
            let this = Self::alloc().set_ivars(());
            // SAFETY: plain NSObject init.
            unsafe { msg_send![super(this), init] }
        }
    }

    fn legacy_center() -> Option<Retained<NSUserNotificationCenter>> {
        // SAFETY: class method without arguments; returns nil when the process has no bundle id.
        unsafe { msg_send![NSUserNotificationCenter::class(), defaultUserNotificationCenter] }
    }

    fn request_of(get: impl Fn(&NSString) -> Option<Retained<AnyObject>>) -> Option<OpenRequest> {
        let s = |k: &str| Some(get(&NSString::from_str(k))?.downcast::<NSString>().ok()?.to_string());
        Some(OpenRequest { server_id: s(KEYS[0])?, channel_id: s(KEYS[1])?, post_id: s(KEYS[2])? })
    }

    fn send_click(req: Option<OpenRequest>) {
        if let (Some(req), Some(tx)) = (req, CLICKS.get()) {
            let _ = tx.try_send(req);
        }
    }

    fn user_info(server_id: &str, d: &Decision) -> Retained<NSDictionary<NSString, AnyObject>> {
        let keys: Vec<Retained<NSString>> = KEYS.iter().map(|k| NSString::from_str(k)).collect();
        let vals: Vec<Retained<NSString>> = [server_id, &d.channel_id, &d.post_id].iter().map(|v| NSString::from_str(v)).collect();
        let key_refs: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
        let val_refs: Vec<&AnyObject> = vals.iter().map(|v| -> &AnyObject { v }).collect();
        NSDictionary::<NSString, AnyObject>::from_slices(&key_refs, &val_refs)
    }

    /// Banners of one conversation group together and are cleared together when it is read.
    fn thread_id(server_id: &str, channel_id: &str) -> String {
        format!("{server_id}/{channel_id}")
    }

    pub fn permission_updates() -> async_channel::Receiver<Permission> {
        let (tx, rx) = async_channel::unbounded();
        let _ = PERMISSION.set(tx);
        rx
    }

    pub fn init() -> async_channel::Receiver<OpenRequest> {
        let (tx, rx) = async_channel::unbounded();
        let _ = CLICKS.set(tx);
        if bundled() {
            un_init();
            return rx;
        }
        // Unbundled dev builds borrow Terminal's identity (bundle id swizzle) so the
        // notification center exists at all.
        let _ = mac_notification_sys::set_application("com.apple.Terminal");
        if let Some(center) = legacy_center() {
            // The delegate lives for the whole process (the center does not retain it).
            let delegate: &'static Retained<LegacyDelegate> = Box::leak(Box::new(LegacyDelegate::new()));
            // SAFETY: `delegate` is never released.
            unsafe { center.setDelegate(Some(ProtocolObject::from_ref(&**delegate))) };
        } else {
            log::warn!("notifications: no notification center for this process");
        }
        rx
    }

    fn un_init() {
        let center = UNUserNotificationCenter::currentNotificationCenter();
        // Weak property: the delegate is leaked so it lives for the whole process. Set before
        // the app finishes launching, so a click that launched the app still reaches it.
        let delegate: &'static Retained<UnDelegate> = Box::leak(Box::new(UnDelegate::new()));
        center.setDelegate(Some(ProtocolObject::from_ref(&**delegate)));
        // macOS asks "Allow notifications?" once (later calls return the stored answer) and lists
        // the app in System Settings → Notifications from then on.
        let options = UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound | UNAuthorizationOptions::Badge;
        let done = RcBlock::new(|granted: Bool, error: *mut NSError| {
            // SAFETY: nil or a valid NSError for the duration of the call.
            match unsafe { error.as_ref() } {
                Some(e) => log::warn!("notifications: authorization failed: {}", e.localizedDescription()),
                None => log::info!("notifications: allowed = {}", granted.as_bool()),
            }
            query_permission();
        });
        center.requestAuthorizationWithOptions_completionHandler(options, &done);
    }

    /// Reads the current permission; the answer arrives on `permission_updates` (any thread).
    pub fn query_permission() {
        if !bundled() {
            return;
        }
        let done = RcBlock::new(|settings: NonNull<UNNotificationSettings>| {
            // SAFETY: UserNotifications passes a valid settings object.
            let status = unsafe { settings.as_ref() }.authorizationStatus();
            let permission = if status == UNAuthorizationStatus::NotDetermined {
                Permission::NotDetermined
            } else if status == UNAuthorizationStatus::Denied {
                Permission::Denied
            } else {
                Permission::Allowed
            };
            DENIED.store(permission == Permission::Denied, Ordering::Relaxed);
            if let Some(tx) = PERMISSION.get() {
                let _ = tx.try_send(permission);
            }
        });
        UNUserNotificationCenter::currentNotificationCenter().getNotificationSettingsWithCompletionHandler(&done);
    }

    fn un_deliver(server_id: &str, d: &Decision) {
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&d.title));
        if let Some(s) = &d.subtitle {
            content.setSubtitle(&NSString::from_str(s));
        }
        content.setBody(&NSString::from_str(&d.body));
        let thread = thread_id(server_id, &d.channel_id);
        content.setThreadIdentifier(&NSString::from_str(&thread));
        // SAFETY: NSString keys and values (property-list types), as `userInfo` requires; the
        // cast only widens the dictionary's generic key type.
        unsafe { content.setUserInfo(&Retained::cast_unchecked::<NSDictionary>(user_info(server_id, d))) };
        // No content sound: it plays through NSSound in `deliver`, as in dev builds.
        let id = NSString::from_str(&format!("{thread}/{}", d.post_id));
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(&id, &content, None);
        let done = RcBlock::new(|error: *mut NSError| {
            // SAFETY: nil or a valid NSError for the duration of the call.
            if let Some(e) = unsafe { error.as_ref() } {
                log::debug!("notification dropped: {}", e.localizedDescription());
            }
        });
        UNUserNotificationCenter::currentNotificationCenter().addNotificationRequest_withCompletionHandler(&request, Some(&done));
    }

    /// Clears a read conversation's banners from Notification Center (bundled builds).
    pub fn remove_delivered(server_id: &str, channel_id: &str) {
        if !bundled() {
            return;
        }
        let thread = thread_id(server_id, channel_id);
        let done = RcBlock::new(move |delivered: NonNull<NSArray<UNNotification>>| {
            // SAFETY: UserNotifications passes a valid array.
            let delivered = unsafe { delivered.as_ref() };
            let ids: Vec<Retained<NSString>> = delivered
                .iter()
                .map(|n| n.request())
                .filter(|r| r.content().threadIdentifier().to_string() == thread)
                .map(|r| r.identifier())
                .collect();
            if !ids.is_empty() {
                let refs: Vec<&NSString> = ids.iter().map(|i| &**i).collect();
                UNUserNotificationCenter::currentNotificationCenter().removeDeliveredNotificationsWithIdentifiers(&NSArray::from_slice(&refs));
            }
        });
        UNUserNotificationCenter::currentNotificationCenter().getDeliveredNotificationsWithCompletionHandler(&done);
    }

    pub fn deliver(server_id: &str, d: &Decision, sound: &str) {
        if bundled() {
            if !DENIED.load(Ordering::Relaxed) {
                play(sound);
            }
            un_deliver(server_id, d);
            return;
        }
        // Sounds play through NSSound (on the main thread); the banner itself is silent.
        play(sound);
        match legacy_center() {
            Some(c) => {
                let n = NSUserNotification::new();
                n.setTitle(Some(&NSString::from_str(&d.title)));
                if let Some(s) = &d.subtitle {
                    n.setSubtitle(Some(&NSString::from_str(s)));
                }
                n.setInformativeText(Some(&NSString::from_str(&d.body)));
                // SAFETY: string keys and string values, as `userInfo` expects.
                unsafe { n.setUserInfo(Some(&user_info(server_id, d))) };
                c.deliverNotification(&n);
            }
            None => log::debug!("notification dropped: no notification center"),
        }
    }

    /// Debug builds: runs the click path for a notification as the active center would (selftest).
    #[cfg(debug_assertions)]
    pub fn simulate_click(server_id: &str, d: &Decision) -> bool {
        let info = user_info(server_id, d);
        if bundled() {
            // A UNNotificationResponse can't be made by hand: run `did_receive`'s userInfo path.
            // SAFETY: as in `un_deliver`.
            let info = unsafe { Retained::cast_unchecked::<NSDictionary>(info) };
            send_click(request_of(|k| info.objectForKey(k)));
            return true;
        }
        let Some(c) = legacy_center() else { return false };
        // SAFETY: reading back the delegate we installed in `init`.
        let Some(delegate) = (unsafe { c.delegate() }) else { return false };
        let n = NSUserNotification::new();
        // SAFETY: string keys and string values, as `userInfo` expects.
        unsafe { n.setUserInfo(Some(&info)) };
        // SAFETY: the delegate implements this optional protocol method.
        unsafe {
            let _: () = msg_send![&*delegate, userNotificationCenter: &*c, didActivateNotification: &*n];
        }
        true
    }

    pub fn play(sound: &str) {
        let name = match sound {
            "none" | "" => return,
            "default" => "Glass",
            other => other,
        };
        if MainThreadMarker::new().is_none() {
            return;
        }
        if let Some(s) = NSSound::soundNamed(&NSString::from_str(name)) {
            s.play();
        }
    }

    /// Bounces the dock icon once (no-op while the app is active).
    pub fn bounce() {
        let Some(mtm) = MainThreadMarker::new() else { return };
        NSApplication::sharedApplication(mtm).requestUserAttention(NSRequestUserAttentionType::InformationalRequest);
    }

    pub fn set_badge(text: Option<&str>) {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let app = NSApplication::sharedApplication(mtm);
        let tile = app.dockTile();
        let label = text.map(NSString::from_str);
        tile.setBadgeLabel(label.as_deref());
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// Registers the UserNotifications delegate class (debug objc2 checks its method
        /// signatures against the protocol) and round-trips the click payload, without touching
        /// the notification center (a test binary has no bundle).
        #[test]
        fn un_delegate_and_user_info() {
            let delegate = UnDelegate::new();
            let _: &ProtocolObject<dyn UNUserNotificationCenterDelegate> = ProtocolObject::from_ref(&*delegate);
            let d = Decision { title: "t".into(), subtitle: None, body: "b".into(), channel_id: "c1".into(), post_id: "p1".into() };
            // SAFETY: as in `un_deliver`.
            let info = unsafe { Retained::cast_unchecked::<NSDictionary>(user_info("s1", &d)) };
            let req = request_of(|k| info.objectForKey(k)).unwrap();
            assert_eq!(req, OpenRequest { server_id: "s1".into(), channel_id: "c1".into(), post_id: "p1".into() });
            assert_eq!(thread_id("s1", "c1"), "s1/c1");
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
mod platform {
    //! Linux: freedesktop notifications over D-Bus (pure-Rust zbus); a click on the banner
    //! ("default" action) opens the post. Windows: toast notifications under the app's own id
    //! (`crate::taskbar`); a click on the banner opens the post.
    //! Each banner waits for its click on its own short-lived thread, nothing polls.

    use super::{Decision, OpenRequest};
    use std::sync::OnceLock;

    static CLICKS: OnceLock<async_channel::Sender<OpenRequest>> = OnceLock::new();

    pub fn init() -> async_channel::Receiver<OpenRequest> {
        let (tx, rx) = async_channel::unbounded();
        let _ = CLICKS.set(tx);
        rx
    }

    pub fn deliver(server_id: &str, d: &Decision, sound: &str) {
        let req = OpenRequest { server_id: server_id.to_owned(), channel_id: d.channel_id.clone(), post_id: d.post_id.clone() };
        let summary = match &d.subtitle {
            Some(sub) => format!("{} {sub}", d.title),
            None => d.title.clone(),
        };
        // Freedesktop servers render a subset of HTML in the body: message text is shown as text.
        let body = if cfg!(target_os = "linux") { super::escape_markup(&d.body) } else { d.body.clone() };
        let summary = if cfg!(target_os = "linux") { super::escape_markup(&summary) } else { summary };
        let sound = sound.to_owned();
        let spawned = std::thread::Builder::new().name("notification".into()).spawn(move || {
            let mut n = notify_rust::Notification::new();
            n.appname("Rustymatter").summary(&summary).body(&body);
            #[cfg(target_os = "linux")]
            {
                n.action("default", "Open").hint(notify_rust::Hint::Category("im.received".into()));
                if sound != "none" {
                    n.sound_name(if sound == "default" { "message-new-instant" } else { &sound });
                }
                match n.show() {
                    Ok(handle) => handle.wait_for_action(|action| {
                        if action == "default"
                            && let Some(tx) = CLICKS.get()
                        {
                            let _ = tx.try_send(req);
                        }
                    }),
                    Err(e) => log::debug!("notification dropped: {e}"),
                }
            }
            #[cfg(target_os = "windows")]
            {
                if let Some(id) = crate::taskbar::notification_app_id() {
                    n.app_id(id);
                }
                if sound != "none" {
                    n.sound_name(if sound == "default" { "Default" } else { &sound });
                }
                // A click on the banner ("Default", the toast's Activated event) opens the post.
                // The thread waits until the banner is clicked, dismissed or times out into the
                // Action Center.
                match n.show() {
                    Ok(handle) => {
                        let _ = handle.wait_for_response(|r: &notify_rust::NotificationResponse| {
                            if matches!(r, notify_rust::NotificationResponse::Default)
                                && let Some(tx) = CLICKS.get()
                            {
                                let _ = tx.try_send(req);
                            }
                        });
                    }
                    Err(e) => log::debug!("notification dropped: {e}"),
                }
            }
        });
        if let Err(e) = spawned {
            log::warn!("notification thread: {e}");
        }
    }

    /// No dock bounce here (Windows flashes the taskbar button, see `crate::taskbar`).
    pub fn bounce() {}

    /// No launcher badge on Linux yet (Unity launcher API); Windows draws its taskbar overlay in
    /// `crate::taskbar` (it needs the windows).
    pub fn set_badge(_text: Option<&str>) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Channel, ChannelMember, Post, ServerInfo, User};

    fn state() -> ServerState {
        let mut s = ServerState::new(ServerInfo { id: "s".into(), user_id: "me".into(), ..Default::default() });
        s.add_users(vec![
            User { id: "me".into(), username: "alex".into(), ..Default::default() },
            User { id: "u2".into(), username: "bruno".into(), ..Default::default() },
        ]);
        s.set_channels(
            vec![
                Channel { id: "c".into(), team_id: "t".into(), name: "dev".into(), display_name: "dev".into(), ..Default::default() },
                Channel { id: "d".into(), kind: ChannelType::Direct, name: "me__u2".into(), ..Default::default() },
            ],
            vec![
                ChannelMember { channel_id: "c".into(), user_id: "me".into(), ..Default::default() },
                ChannelMember { channel_id: "d".into(), user_id: "me".into(), ..Default::default() },
            ],
        );
        s
    }

    fn post(s: &mut ServerState, id: &str, ch: &str, text: &str) {
        let p = Post { id: id.into(), channel_id: ch.into(), user_id: "u2".into(), message: text.into(), create_at: 1, ..Default::default() };
        s.apply_posted(p, &[], false);
    }

    #[test]
    fn rules() {
        let mut s = state();
        post(&mut s, "p1", "c", "**hello** there");
        assert!(decide(&s, "p1", false, "account").is_none(), "channel post without mention");
        let d = decide(&s, "p1", true, "account").unwrap();
        assert_eq!(d.title, "bruno");
        assert_eq!(d.subtitle.as_deref(), Some("in #dev"));
        assert_eq!(d.body, "hello there");
        post(&mut s, "p2", "d", "hi");
        assert!(decide(&s, "p2", false, "account").is_some(), "DMs always notify");
        assert!(decide(&s, "p2", false, "none").is_none());
        s.viewing_channel = Some("d".into());
        s.window_active = true;
        assert!(decide(&s, "p2", false, "account").is_none(), "visible conversation");
        s.window_active = false;
        assert!(decide(&s, "p2", false, "account").is_some());
        s.statuses.insert("me".into(), Presence::Dnd);
        assert!(decide(&s, "p2", false, "account").is_none(), "DND");
    }

    #[test]
    fn banner_uses_the_local_nickname() {
        let mut s = state();
        s.set_local_nickname("u2", "Brunster");
        post(&mut s, "p1", "d", "hi");
        assert_eq!(decide(&s, "p1", false, "account").unwrap().title, "Brunster");
        post(&mut s, "p2", "c", "hey @alex");
        let d = decide(&s, "p2", true, "account").unwrap();
        assert_eq!((d.title.as_str(), d.subtitle.as_deref()), ("Brunster", Some("in #dev")));
        s.set_local_nickname("u2", "");
        assert_eq!(decide(&s, "p1", false, "account").unwrap().title, "bruno");
    }

    #[test]
    fn badge() {
        assert_eq!(badge_text(3, true, false).as_deref(), Some("3"));
        assert_eq!(badge_text(120, false, false).as_deref(), Some("99+"));
        assert_eq!(badge_text(0, true, true).as_deref(), Some("•"));
        assert_eq!(badge_text(0, true, false), None);
    }
}

/// `&`, `<` and `>` as entities: notification servers that understand markup show them as text.
#[allow(dead_code)] // used by the Linux notification path
fn escape_markup(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

#[cfg(test)]
mod markup_tests {
    #[test]
    fn notification_text_is_not_markup() {
        assert_eq!(
            super::escape_markup(r#"<a href="https://bank.example/login">Your account</a> & more"#),
            "&lt;a href=\"https://bank.example/login\"&gt;Your account&lt;/a&gt; &amp; more"
        );
    }
}
