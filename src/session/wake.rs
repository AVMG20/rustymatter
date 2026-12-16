//! Wake from sleep, user session switches and network changes (DESIGN.md §5.11): each one makes
//! every session check its socket right away (ping with a short grace, or skip the reconnect
//! backoff), and a reconnect catches up as usual. macOS is event-driven only: AppKit /
//! SystemConfiguration call back on the main run loop; nothing runs between events. Linux and
//! Windows detect sleep from a wall-clock gap (see `gap`); network changes there are noticed by
//! the socket's own ping / reconnect.

use super::Sessions;
use gpui::App;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Trigger {
    Wake,
    SessionActive,
    Network,
}

pub(super) fn install(cx: &mut App) {
    let (tx, rx) = async_channel::unbounded::<Trigger>();
    #[cfg(target_os = "macos")]
    macos::observe(tx);
    #[cfg(not(target_os = "macos"))]
    gap::watch(tx, cx);
    cx.spawn(async move |cx| {
        while let Ok(first) = rx.recv().await {
            // Network changes come in bursts while interfaces settle: act once, shortly after.
            cx.background_executor().timer(Duration::from_millis(400)).await;
            let mut triggers = vec![first];
            while let Ok(t) = rx.try_recv() {
                triggers.push(t);
            }
            log::info!("connectivity check after {triggers:?}");
            cx.update(|cx| {
                let sessions = cx.try_global::<Sessions>().map(|s| s.list.clone()).unwrap_or_default();
                for s in sessions {
                    s.update(cx, |s, cx| s.check_connection(cx));
                }
            });
        }
    })
    .detach();
}

/// Linux / Windows fallback: no sleep notification is wired up, so a slow timer looks for a gap.
/// Either the tick arrives far too late (the clock it uses kept counting through the sleep), or
/// the wall clock moved much further than the monotonic one (Linux `CLOCK_MONOTONIC` stops while
/// suspended). One wakeup per tick, nothing else.
#[cfg(not(target_os = "macos"))]
mod gap {
    use super::Trigger;
    use gpui::App;
    use std::time::{Duration, Instant, SystemTime};

    const TICK: Duration = Duration::from_secs(20);
    const SLACK: Duration = Duration::from_secs(10);

    pub(super) fn watch(tx: async_channel::Sender<Trigger>, cx: &mut App) {
        cx.spawn(async move |cx| {
            let mut mono = Instant::now();
            let mut wall = SystemTime::now();
            loop {
                cx.background_executor().timer(TICK).await;
                let (m, w) = (Instant::now(), SystemTime::now());
                let mono_elapsed = m.duration_since(mono);
                let wall_elapsed = w.duration_since(wall).unwrap_or_default();
                let slept = mono_elapsed > TICK + SLACK || wall_elapsed > mono_elapsed + SLACK;
                if slept && tx.try_send(Trigger::Wake).is_err() {
                    return;
                }
                (mono, wall) = (m, w);
            }
        })
        .detach();
    }
}

/// Debug builds: posts `NSWorkspaceDidWakeNotification` in-process, as macOS does after sleep
/// (selftest).
#[cfg(all(debug_assertions, target_os = "macos"))]
pub(super) fn simulate_wake() {
    macos::simulate_wake();
}

#[cfg(target_os = "macos")]
mod macos {
    use super::Trigger;
    use objc2::rc::Retained;
    use objc2::runtime::{NSObject, Sel};
    use objc2::{AnyThread, define_class, msg_send, sel};
    use objc2_app_kit::{NSWorkspace, NSWorkspaceDidWakeNotification, NSWorkspaceSessionDidBecomeActiveNotification};
    use objc2_foundation::{NSArray, NSNotification, NSNotificationName, NSString};
    use std::ffi::c_void;
    use std::sync::OnceLock;

    static TX: OnceLock<async_channel::Sender<Trigger>> = OnceLock::new();

    fn send(t: Trigger) {
        if let Some(tx) = TX.get() {
            let _ = tx.try_send(t);
        }
    }

    define_class!(
        // SAFETY: NSObject subclass without ivars; the selectors take one NSNotification.
        #[unsafe(super(NSObject))]
        #[name = "RustymatterWakeObserver"]
        struct Observer;

        impl Observer {
            #[unsafe(method(didWake:))]
            fn did_wake(&self, _n: &NSNotification) {
                send(Trigger::Wake);
            }

            #[unsafe(method(sessionDidBecomeActive:))]
            fn session_active(&self, _n: &NSNotification) {
                send(Trigger::SessionActive);
            }
        }
    );

    impl Observer {
        fn new() -> Retained<Self> {
            let this = Self::alloc().set_ivars(());
            // SAFETY: plain NSObject init.
            unsafe { msg_send![super(this), init] }
        }
    }

    #[cfg(debug_assertions)]
    pub(super) fn simulate_wake() {
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        // SAFETY: AppKit's notification name constant; no object.
        unsafe { center.postNotificationName_object(NSWorkspaceDidWakeNotification, None) };
    }

    pub(super) fn observe(tx: async_channel::Sender<Trigger>) {
        if TX.set(tx).is_err() {
            return;
        }
        // NSWorkspace notifications (posted on the workspace's own center, main thread).
        let observer: &'static Retained<Observer> = Box::leak(Box::new(Observer::new()));
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        let pairs: [(Sel, &NSNotificationName); 2] = [
            // SAFETY: AppKit's notification name constants.
            (sel!(didWake:), unsafe { NSWorkspaceDidWakeNotification }),
            (sel!(sessionDidBecomeActive:), unsafe { NSWorkspaceSessionDidBecomeActiveNotification }),
        ];
        for (selector, name) in pairs {
            // SAFETY: the observer is leaked (never deallocated) and implements `selector`.
            unsafe { center.addObserver_selector_name_object(observer, selector, Some(name), None) };
        }
        observe_network();
    }

    // SystemConfiguration's dynamic store has no binding among our dependencies, so it is
    // declared here (unsafe FFI wrapping a macOS API). NSString / NSArray are toll-free bridged
    // with CFString / CFArray.
    type CFTypeRef = *const c_void;
    type StoreCallback = unsafe extern "C" fn(store: CFTypeRef, changed_keys: CFTypeRef, info: *mut c_void);

    #[link(name = "SystemConfiguration", kind = "framework")]
    unsafe extern "C" {
        fn SCDynamicStoreCreate(allocator: CFTypeRef, name: CFTypeRef, callout: Option<StoreCallback>, context: *mut c_void) -> CFTypeRef;
        fn SCDynamicStoreSetNotificationKeys(store: CFTypeRef, keys: CFTypeRef, patterns: CFTypeRef) -> u8;
        fn SCDynamicStoreCreateRunLoopSource(allocator: CFTypeRef, store: CFTypeRef, order: isize) -> CFTypeRef;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFRunLoopCommonModes: CFTypeRef;
        fn CFRunLoopGetMain() -> CFTypeRef;
        fn CFRunLoopAddSource(run_loop: CFTypeRef, source: CFTypeRef, mode: CFTypeRef);
    }

    /// The primary interface, its addresses or the global IP/DNS state changed (Wi-Fi switch,
    /// cable, VPN up/down). Runs on the main run loop.
    unsafe extern "C" fn network_changed(_store: CFTypeRef, _keys: CFTypeRef, _info: *mut c_void) {
        send(Trigger::Network);
    }

    fn observe_network() {
        let strings = |list: &[&str]| -> Retained<NSArray<NSString>> {
            NSArray::from_retained_slice(&list.iter().map(|s| NSString::from_str(s)).collect::<Vec<_>>())
        };
        let name = NSString::from_str("Rustymatter");
        let keys = strings(&["State:/Network/Global/IPv4", "State:/Network/Global/IPv6", "State:/Network/Global/DNS"]);
        let patterns = strings(&[
            "State:/Network/Interface/[^/]+/IPv4",
            "State:/Network/Interface/[^/]+/IPv6",
            "State:/Network/Interface/[^/]+/Link",
        ]);
        let ptr = |o: &NSObject| o as *const NSObject as CFTypeRef;
        // SAFETY: plain CoreFoundation calls with valid (bridged) objects. The store and its run
        // loop source are kept for the whole process (never released).
        unsafe {
            let store = SCDynamicStoreCreate(std::ptr::null(), ptr(&name), Some(network_changed), std::ptr::null_mut());
            if store.is_null() {
                log::warn!("network monitor: SCDynamicStoreCreate failed");
                return;
            }
            if SCDynamicStoreSetNotificationKeys(store, ptr(&keys), ptr(&patterns)) == 0 {
                log::warn!("network monitor: SCDynamicStoreSetNotificationKeys failed");
                return;
            }
            let source = SCDynamicStoreCreateRunLoopSource(std::ptr::null(), store, 0);
            if source.is_null() {
                log::warn!("network monitor: no run loop source");
                return;
            }
            CFRunLoopAddSource(CFRunLoopGetMain(), source, kCFRunLoopCommonModes);
        }
    }
}
