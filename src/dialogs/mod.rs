//! Dialogs for channel, team, people, status and account flows (DESIGN.md §5.2, §5.3, §5.6,
//! §5.10).
//!
//! Every entry point opens a `gpui_component` dialog in the given window: Delta colours from
//! `crate::theme`, ↵ confirms (also from a text field), ⎋ closes. Actions go through `Session`
//! where it has a method; the few REST calls it lacks are made with `Session::client()` on a
//! background thread.
//!
//! Callbacks that navigate (`OpenChannel`) are supplied by the shell, which owns routing.

mod browse;
mod channel_settings;
mod confirm;
mod create_channel;
mod nickname;
mod people;
mod profile;
mod status;

use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::h_flex;
use gpui_component::input::{Input, InputState};

use crate::theme::{color, metrics, palette};

#[allow(unused_imports)] // entry points for the shell
pub use browse::open_browse_channels;
#[allow(unused_imports)]
pub use channel_settings::open_channel_settings;
#[allow(unused_imports)]
pub use confirm::{confirm, open_leave_channel, open_leave_team, open_remove_server, open_sign_out};
#[allow(unused_imports)]
pub use create_channel::open_create_channel;
pub use nickname::{nickname_menu_items, open_set_nickname};
#[allow(unused_imports)]
pub use people::{open_add_members, open_invite_to_team, open_new_group_message};
#[allow(unused_imports)]
pub use profile::{open_edit_profile, open_user_profile};
#[allow(unused_imports)]
pub use status::{apply_status_choice, open_custom_status, open_set_status, status_choices};

/// Opens a conversation by id (the shell's `open_channel`). Called after a dialog created,
/// joined or found one.
pub type OpenChannel = Rc<dyn Fn(&str, &mut Window, &mut App)>;

/// A small muted label above a field.
fn label(text: impl Into<SharedString>) -> Div {
    div().text_size(px(metrics::SMALL_FONT)).text_color(color(palette::MUTED_2)).child(text.into())
}

/// Label + input + optional hint.
fn field(title: &'static str, input: &Entity<InputState>, hint: Option<&'static str>) -> Div {
    gpui_component::v_flex()
        .gap_1()
        .child(label(title))
        .child(Input::new(input))
        .when_some(hint, |el, hint| el.child(div().text_size(px(metrics::SMALL_FONT)).text_color(color(palette::MUTED)).child(hint)))
}

fn muted(text: impl Into<SharedString>) -> Div {
    div().text_color(color(palette::MUTED_2)).line_height(px(19.)).child(text.into())
}

fn error_line(error: &Option<SharedString>) -> Option<Div> {
    error.clone().map(|e| div().text_size(px(metrics::SMALL_FONT)).text_color(color(palette::DANGER)).child(e))
}

/// Right-aligned button row at the bottom of a dialog.
fn footer() -> Div {
    h_flex().pt_1().gap_2().justify_end()
}

fn input(window: &mut Window, cx: &mut App, placeholder: &str, value: &str) -> Entity<InputState> {
    let (placeholder, value) = (placeholder.to_owned(), value.to_owned());
    cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(value))
}

/// Whether one of these fields has keyboard focus. ↵ in a field reaches both the field
/// (`InputEvent::PressEnter`) and the dialog (`on_ok`); the dialog then leaves it to the field.
fn typing_in(inputs: &[&Entity<InputState>], window: &Window, cx: &App) -> bool {
    inputs.iter().any(|i| i.read(cx).focus_handle(cx).contains_focused(window, cx))
}

/// Human message for a failed request.
fn describe(e: &anyhow::Error) -> SharedString {
    if let Some(api) = e.downcast_ref::<mm_api::ApiError>() {
        return SharedString::from(api.to_string());
    }
    SharedString::from(format!("{e:#}"))
}
