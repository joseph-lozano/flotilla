//! The Claude token field: where the app's own server (This Mac) is given the token `claude
//! setup-token` prints, which agents on the server sign in with (they can't without one). It
//! sits under the Agents check, in Settings and in the setup shown where New thread would be,
//! as the boat key's field sits under its check. Never for a paired server: its own `flotilla
//! setup` keeps its token, and it refuses one from a client.

use gpui_kit::component::button::{Button, ButtonVariant};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme, Sizable, StyledExt as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// What the field asks the app to do; it answers with [`ClaudeTokenField::done`].
pub enum TokenEvent {
    /// Keep this token (in place of any kept).
    Save(String),
    /// Remove the token kept.
    Remove,
}

pub struct ClaudeTokenField {
    input: Entity<InputState>,
    /// Whether a token is kept (`Settings::claude_token`): never the token itself.
    kept: bool,
    /// Saved or removed, until the server answers.
    busy: bool,
    _subscription: Subscription,
}

impl EventEmitter<TokenEvent> for ClaudeTokenField {}

/// What the field says to paste, with no token kept and with one.
const PASTE: &str = "Paste the token from claude setup-token";
const REPLACE: &str = "Paste a new token to replace it";

impl ClaudeTokenField {
    pub fn new(kept: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(if kept { REPLACE } else { PASTE })
                .masked(true)
        });
        let sub = cx.subscribe_in(&input, window, |this, _, event, _, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.save(cx);
            }
        });
        ClaudeTokenField {
            input,
            kept,
            busy: false,
            _subscription: sub,
        }
    }

    /// Whether a token is kept, as the server says.
    pub fn set_kept(&mut self, kept: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.kept == kept {
            return;
        }
        self.kept = kept;
        self.input.update(cx, |i, cx| {
            i.set_placeholder(if kept { REPLACE } else { PASTE }, window, cx)
        });
        cx.notify();
    }

    /// The server answered: saved or removed (the field empties), or not (it's left as it
    /// was, to fix; the app says why).
    pub fn done(&mut self, ok: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.busy = false;
        if ok {
            self.input.update(cx, |i, cx| i.set_value("", window, cx));
        }
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let token = self.input.read(cx).value().trim().to_string();
        if token.is_empty() || self.busy {
            return;
        }
        self.busy = true;
        cx.emit(TokenEvent::Save(token));
        cx.notify();
    }

    /// Agents stop working without it: asked first.
    fn confirm_remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let this = this.clone();
            alert
                .title("Remove the Claude token?")
                .description("Agents can't run here without one, until you paste another.")
                .confirm()
                .ok_text("Remove")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.busy = true;
                        cx.emit(TokenEvent::Remove);
                        cx.notify();
                    });
                    true
                })
        });
    }

    /// Dev: paste `token` and save it, as a click would.
    #[cfg(feature = "snapshot")]
    pub(crate) fn snapshot_type(
        &mut self,
        token: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.input
            .update(cx, |i, cx| i.set_value(token.to_string(), window, cx));
        cx.notify();
    }
}

impl Render for ClaudeTokenField {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .gap_1()
            .pl_6()
            .child(
                h_flex()
                    .gap_1()
                    .text_xs()
                    .child(div().font_medium().child("Claude token"))
                    .child(
                        div()
                            .text_color(theme.muted_foreground)
                            .child(if self.kept { "· Kept" } else { "· None kept" }),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.input).small()),
                    )
                    .child(
                        div().flex_none().child(
                            Button::new("save-claude-token")
                                .small()
                                .label(if self.kept { "Replace" } else { "Save" })
                                .loading(self.busy)
                                .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                        ),
                    )
                    .when(self.kept, |el| {
                        el.child(
                            div().flex_none().child(
                                Button::new("remove-claude-token")
                                    .small()
                                    .outline()
                                    .label("Remove")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.confirm_remove(window, cx)
                                    })),
                            ),
                        )
                    }),
            )
    }
}
