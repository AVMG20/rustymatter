//! Settings ▸ Encryption (DESIGN.md §5.9, §5.12): per account status, the "Encryption on this
//! Mac" switch, set-up choices, key transfer, device list, copy / paste key, reset.

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::switch::Switch;
use gpui_component::{Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use rustymatter_crypto::{DeviceKey, Identity, keyexport};

use super::{Account, Status, registry};
use crate::session::Sessions;
use crate::settings::{Reveal, anchored};
use crate::theme::{color, metrics, palette};

pub struct SettingsSection {
    /// The row picked in the settings search, to scroll to and highlight.
    reveal: Option<Reveal>,
    _observe: Option<Subscription>,
}

impl SettingsSection {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let _observe = registry(cx).map(|r| cx.observe(&r, |_, _, cx| cx.notify()));
        // Fresh device lists for the page.
        if let Some(registry) = registry(cx) {
            for account in &registry.read(cx).accounts {
                let engine = account.engine.clone();
                let me = account.user_id.clone();
                let registry = registry.clone();
                cx.spawn(async move |_, cx| {
                    cx.background_spawn(async move {
                        let _ = engine.fetch_devices(&[me], true);
                    })
                    .await;
                    registry.update(cx, |_, cx| cx.notify());
                })
                .detach();
            }
        }
        SettingsSection { reveal: None, _observe }
    }

    pub fn set_reveal(&mut self, reveal: Option<Reveal>, cx: &mut Context<Self>) {
        self.reveal = reveal;
        cx.notify();
    }
}

fn host(url: &str) -> String {
    url.split("://").nth(1).unwrap_or(url).trim_end_matches('/').to_owned()
}

fn muted(text: impl Into<SharedString>) -> Div {
    div().text_color(color(palette::MUTED)).line_height(px(18.)).child(text.into())
}

/// A fingerprint (hex) in groups of four for reading aloud.
fn grouped(hex: &str) -> String {
    hex.as_bytes().chunks(4).map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>().join(" ")
}

fn device_row(device: &DeviceKey, this_mac: bool) -> Div {
    let fp = rustymatter_crypto::fingerprint(std::slice::from_ref(device));
    h_flex()
        .gap_2()
        .py_1()
        .child(div().font_family(crate::theme::MONO_FAMILY).text_size(px(metrics::MONO_FONT)).text_color(color(palette::TEXT)).child(device.id.clone()))
        .when(this_mac, |row| {
            row.child(
                div()
                    .px_1p5()
                    .rounded(px(4.))
                    .bg(color(palette::SELECTED))
                    .text_size(px(11.))
                    .text_color(color(palette::MUTED_2))
                    .child(format!("This {}", crate::ui::DEVICE)),
            )
        })
        .child(div().flex_1())
        .child(
            div()
                .font_family(crate::theme::MONO_FAMILY)
                .text_size(px(11.))
                .text_color(color(palette::MUTED))
                .child(grouped(&fp[..16])),
        )
}

fn confirm_reset(server_id: String, window: &mut Window, cx: &mut App) {
    window.open_dialog(cx, move |dialog, _, _| {
        let server_id = server_id.clone();
        dialog.title("Reset encryption keys?").w(px(440.)).child(
            v_flex()
                .gap_3()
                .child(muted(format!(
                    "New keys replace the current ones. Your other {} stop getting new encrypted messages until they get the new keys, this {} can't read earlier messages, and the people you verified see new keys.",
                    crate::ui::DEVICES,
                    crate::ui::DEVICE
                )))
                .child(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(Button::new("reset-cancel").label("Cancel").ghost().on_click(|_, window, cx| window.close_dialog(cx)))
                        .child(Button::new("reset-ok").label("Reset keys").danger().on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            super::reset_keys(&server_id, cx);
                        })),
                ),
        )
    });
}

/// How long an exported key stays on the clipboard.
const CLIPBOARD_SECONDS: u64 = 60;

fn confirm_copy_key(server_id: String, window: &mut Window, cx: &mut App) {
    window.open_dialog(cx, move |dialog, _, _| {
        let server_id = server_id.clone();
        dialog.title("Copy your encryption key?").w(px(440.)).child(
            v_flex()
                .gap_3()
                .child(muted(format!(
                    "This is your private key. Anyone who has it can read your encrypted messages. Only paste it into your own Rustymatter, in Settings ▸ Encryption ▸ Paste key… on your other {}.",
                    crate::ui::DEVICE
                )))
                .child(muted(format!("It is removed from the clipboard after {CLIPBOARD_SECONDS} seconds.")))
                .child(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(Button::new("copy-key-cancel").label("Cancel").ghost().on_click(|_, window, cx| window.close_dialog(cx)))
                        .child(Button::new("copy-key-ok").label("Copy key").primary().on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            copy_key(&server_id, cx);
                        })),
                ),
        )
    });
}

/// A fingerprint (not the key) of the last key copied, so quitting can take it off the clipboard.
struct CopiedKey(u64);
impl gpui::Global for CopiedKey {}

fn text_hash(text: &str) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// Quitting within the minute must not leave the key on the clipboard either.
fn clear_on_quit(text: &str, cx: &mut App) {
    let first = !cx.has_global::<CopiedKey>();
    cx.set_global(CopiedKey(text_hash(text)));
    if first {
        cx.on_app_quit(|cx| {
            let copied = cx.try_global::<CopiedKey>().map(|c| c.0);
            let still_there = cx.read_from_clipboard().and_then(|item| item.text()).is_some_and(|t| Some(text_hash(rustymatter_crypto::Zeroizing::new(t).as_str())) == copied);
            if still_there {
                cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
            }
            async {}
        })
        .detach();
    }
}

/// Puts the exported key on the clipboard and takes it off again after a minute, unless
/// something else was copied meanwhile.
fn copy_key(server_id: &str, cx: &mut App) {
    let identity = registry(cx).and_then(|r| r.read(cx).account(server_id).and_then(|a| a.engine.identity()));
    let Some(identity) = identity else {
        crate::ui::toast_error("There is no encryption key to copy.", cx);
        return;
    };
    let text = keyexport::export(&identity);
    cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
    clear_on_quit(&text, cx);
    crate::ui::toast_success(format!("Key copied. It is removed from the clipboard in {CLIPBOARD_SECONDS} seconds."), cx);
    cx.spawn(async move |cx| {
        cx.background_executor().timer(std::time::Duration::from_secs(CLIPBOARD_SECONDS)).await;
        cx.update(|cx| {
            let still_there = cx.read_from_clipboard().and_then(|item| item.text()).is_some_and(|t| rustymatter_crypto::Zeroizing::new(t).as_str() == text.as_str());
            if still_there {
                cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
            }
        });
    })
    .detach();
}

fn open_paste_key(server_id: String, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| PasteKey::new(server_id, window, cx));
    let input = view.read(cx).input.clone();
    let v = view.clone();
    window.open_dialog(cx, move |dialog, _, _| dialog.title("Paste an encryption key").w(px(480.)).child(v.clone()));
    // After open_dialog, which focuses the dialog itself.
    input.update(cx, |i, cx| i.focus(window, cx));
}

/// Settings ▸ Paste key…: checks the pasted text, shows which device key it is, and only
/// replaces this device's key after a second confirmation. The text is never logged.
struct PasteKey {
    server_id: String,
    input: Entity<InputState>,
    /// The parsed key, waiting for confirmation.
    parsed: Option<Identity>,
    error: Option<SharedString>,
    _sub: Subscription,
}

impl PasteKey {
    fn new(server_id: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Paste the key here").masked(true));
        let _sub = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::PressEnter { .. } => this.check(window, cx),
            InputEvent::Change => {
                this.parsed = None;
                this.error = None;
                cx.notify();
            }
            _ => {}
        });
        PasteKey { server_id, input, parsed: None, error: None, _sub }
    }

    fn check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = rustymatter_crypto::Zeroizing::new(self.input.read(cx).value().to_string());
        match keyexport::import(&text) {
            Ok(identity) => {
                self.parsed = Some(identity);
                self.error = None;
                // The key is parsed and held until confirmed; the field need not keep it.
                self.clear(window, cx);
            }
            Err(_) => {
                self.parsed = None;
                self.error = Some("That doesn't look like an encryption key.".into());
            }
        }
        cx.notify();
    }

    fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let parsed = self.parsed.take();
        self.input.update(cx, |i, cx| i.set_value(String::new(), window, cx));
        // Setting the value fires `Change`, which resets `parsed`; keep it.
        self.parsed = parsed;
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.parsed = None;
        self.clear(window, cx);
        window.close_dialog(cx);
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(identity) = self.parsed.take() else { return };
        self.clear(window, cx);
        window.close_dialog(cx);
        super::import_key(&self.server_id, identity, cx);
    }
}

impl Render for PasteKey {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current = registry(cx).and_then(|r| r.read(cx).account(&self.server_id).and_then(|a| a.engine.device()));
        let mut root = v_flex().gap_3().text_size(px(metrics::UI_FONT));
        let Some(identity) = &self.parsed else {
            return root
                .child(muted(format!(
                    "Paste a key you copied with Copy key… in Rustymatter on another {}. It replaces this {}'s key for this account.",
                    crate::ui::DEVICE,
                    crate::ui::DEVICE
                )))
                .child(Input::new(&self.input))
                .when_some(self.error.clone(), |el, e| el.child(div().text_color(color(palette::DANGER)).child(e)))
                .child(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(Button::new("paste-key-cancel").label("Cancel").ghost().on_click(cx.listener(|this, _, window, cx| this.close(window, cx))))
                        .child(Button::new("paste-key-check").label("Continue").primary().on_click(cx.listener(|this, _, window, cx| this.check(window, cx)))),
                );
        };
        let device = identity.device_key();
        let fp = rustymatter_crypto::fingerprint(std::slice::from_ref(&device));
        let same = current.as_ref().is_some_and(|c| *c == device);
        root = root
            .child(muted("This key belongs to the device:"))
            .child(
                v_flex()
                    .gap_1()
                    .font_family(crate::theme::MONO_FAMILY)
                    .text_size(px(metrics::MONO_FONT))
                    .text_color(color(palette::TEXT))
                    .child(device.id.clone())
                    .child(grouped(&fp[..32])),
            )
            .child(muted(if same {
                format!("This is already this {}'s key. Continuing only makes sure it is in your profile.", crate::ui::DEVICE)
            } else if current.is_some() {
                format!(
                    "Replace this {}'s key? The current key is kept for reading messages that were already sent to it; new messages use this key.",
                    crate::ui::DEVICE
                )
            } else {
                format!("Use this key on this {}?", crate::ui::DEVICE)
            }));
        root.child(
            h_flex()
                .gap_2()
                .justify_end()
                .child(Button::new("paste-key-cancel").label("Cancel").ghost().on_click(cx.listener(|this, _, window, cx| this.close(window, cx))))
                .child(
                    Button::new("paste-key-ok")
                        .label(if current.is_some() && !same { "Replace key" } else { "Use key" })
                        .when(current.is_some() && !same, |b| b.danger())
                        .when(current.is_none() || same, |b| b.primary())
                        .on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx))),
                ),
        )
    }
}

fn account_block(account: &Account, reveal: Option<&Reveal>, cx: &App) -> Div {
    let server_id = account.server_id.clone();
    let busy = account.busy;
    let engine = &account.engine;
    let name = account
        .session
        .upgrade()
        .and_then(|s| s.read(cx).state.me().map(|u| format!("@{}", u.username)))
        .unwrap_or_default();
    let mut block = v_flex()
        .gap_2()
        .p_3()
        .rounded(px(6.))
        .border_1()
        .border_color(color(palette::BORDER))
        .child(
            h_flex()
                .gap_2()
                .child(div().text_color(color(palette::TEXT)).font_weight(FontWeight::MEDIUM).child(host(&account.server_url)))
                .child(div().text_color(color(palette::MUTED)).child(name)),
        );

    let enabled = !matches!(account.status, Status::Disabled);
    let id = server_id.clone();
    block = block.child(anchored(
        &["encryption.enabled"],
        reveal,
        h_flex()
            .justify_between()
            .child(div().text_color(color(palette::TEXT)).child(format!("Encryption on this {}", crate::ui::DEVICE)))
            .child(
                Switch::new(SharedString::from(format!("e2ee-enabled-{server_id}")))
                    .checked(enabled)
                    .small()
                    .disabled(busy || matches!(account.status, Status::Starting))
                    .on_click(move |on: &bool, _, cx| super::set_enabled(&id, *on, cx)),
            ),
    ));

    let status: Div = match &account.status {
        Status::Starting => muted("Loading encryption keys…"),
        Status::Ready { .. } => muted("On. Direct and group messages with people who use encryption can be end-to-end encrypted."),
        Status::NeedsSetup => muted(if cfg!(target_os = "macos") {
            "Encryption isn't set up for this account yet. New keys are stored in your keychain."
        } else {
            "Encryption isn't set up for this account yet. New keys are stored in this computer's credential store."
        }),
        Status::NeedsChoice { other_devices } => muted(format!(
            "Your account already has encryption keys on {} other {}. Get them from there to read your encrypted messages here, or use separate keys on this {}.",
            other_devices,
            if *other_devices == 1 { crate::ui::DEVICE } else { crate::ui::DEVICES },
            crate::ui::DEVICE
        )),
        Status::Disabled => muted(format!("Off: encrypted messages can't be read on this {} and its key is not in your profile.", crate::ui::DEVICE)),
        Status::Failed(error) => div().text_color(color(palette::DANGER)).line_height(px(18.)).child(SharedString::from(error.clone())),
    };
    block = block.child(status);

    let mut actions = h_flex().gap_2().flex_wrap();
    match &account.status {
        Status::NeedsSetup => {
            let id = server_id.clone();
            actions = actions.child(
                Button::new("e2ee-setup").label("Set up encryption").primary().small().disabled(busy).on_click(move |_, _, cx| super::create_separate_keys(&id, cx)),
            );
        }
        Status::NeedsChoice { .. } if account.request.is_none() => {
            let (a, b) = (server_id.clone(), server_id.clone());
            actions = actions
                .child(Button::new("e2ee-request").label(if cfg!(target_os = "macos") { "Get keys from your other Mac" } else { "Get keys from your other device" }).primary().small().disabled(busy).on_click(move |_, _, cx| super::request_keys(&a, cx)))
                .child(Button::new("e2ee-separate").label(format!("Use separate keys on this {}", crate::ui::DEVICE)).small().disabled(busy).on_click(move |_, _, cx| super::create_separate_keys(&b, cx)));
        }
        Status::Failed(_) => {
            let id = server_id.clone();
            actions = actions.child(Button::new("e2ee-retry").label("Try again").small().disabled(busy).on_click(move |_, _, cx| super::retry(&id, cx)));
        }
        _ => {}
    }
    if matches!(account.status, Status::NeedsSetup | Status::NeedsChoice { .. } | Status::Failed(_)) && account.request.is_none() {
        let id = server_id.clone();
        actions = actions.child(
            Button::new("e2ee-paste").label("Paste key…").small().ghost().disabled(busy).on_click(move |_, window, cx| open_paste_key(id.clone(), window, cx)),
        );
    }
    block = block.child(anchored(&["encryption.setup", "encryption.paste_key"], reveal, actions));

    if let Some(request) = &account.request {
        let id = server_id.clone();
        block = block.child(
            v_flex()
                .gap_2()
                .child(muted(format!("On your other {}, accept the request and check that it shows this code:", crate::ui::DEVICE)))
                .child(div().font_family(crate::theme::MONO_FAMILY).text_size(px(17.)).text_color(color(palette::TEXT)).child(request.code.clone()))
                .child(h_flex().child(Button::new("e2ee-cancel-request").label("Cancel").small().ghost().on_click(move |_, _, cx| super::cancel_request(&id, cx)))),
        );
    }

    if matches!(account.status, Status::Ready { .. }) {
        let mine = engine.device();
        let devices = engine.devices_of(&account.user_id).unwrap_or_default();
        let mut list = v_flex().gap_2().child(div().pt_1().text_color(color(palette::MUTED_2)).child("Devices in your profile"));
        if devices.is_empty() {
            list = list.child(muted("Loading…"));
        }
        for device in &devices {
            list = list.child(device_row(device, mine.as_ref().is_some_and(|m| m.id == device.id)));
        }
        block = block.child(anchored(&["encryption.devices"], reveal, list));
        if let Some(fp) = engine.my_fingerprint() {
            block = block.child(anchored(&["encryption.fingerprint"], reveal, muted(format!("Fingerprint: {}", grouped(&fp[..32])))));
        }
        let (id, copy_id, paste_id) = (server_id.clone(), server_id.clone(), server_id.clone());
        block = block.child(anchored(
            &["encryption.copy_key", "encryption.paste_key", "encryption.reset_keys"],
            reveal,
            h_flex()
                .pt_1()
                .gap_2()
                .flex_wrap()
                .child(
                    Button::new("e2ee-copy-key")
                        .label("Copy key…")
                        .small()
                        .disabled(busy)
                        .on_click(move |_, window, cx| confirm_copy_key(copy_id.clone(), window, cx)),
                )
                .child(
                    Button::new("e2ee-paste-key")
                        .label("Paste key…")
                        .small()
                        .disabled(busy)
                        .on_click(move |_, window, cx| open_paste_key(paste_id.clone(), window, cx)),
                )
                .child(
                    Button::new("e2ee-reset")
                        .label("Reset keys…")
                        .small()
                        .danger()
                        .disabled(busy)
                        .on_click(move |_, window, cx| confirm_reset(id.clone(), window, cx)),
                ),
        ));
    }
    block
}

impl Render for SettingsSection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut root = v_flex().gap_3().text_size(px(metrics::UI_FONT));
        root = root.child(muted(
            "Direct and group messages can be end-to-end encrypted. Use the lock next to “+” in a conversation to turn it on or off there.",
        ));
        let Some(registry) = registry(cx) else { return root.child(muted("Encryption is not available.")) };
        let accounts = &registry.read(cx).accounts;
        if accounts.is_empty() {
            let signed_in = cx.try_global::<Sessions>().is_some_and(|s| !s.list.is_empty());
            return root.child(muted(if signed_in { "Connecting…" } else { "Sign in to a server to set up encryption." }));
        }
        for account in accounts {
            root = root.child(account_block(account, self.reveal.as_ref(), cx));
        }
        root
    }
}
