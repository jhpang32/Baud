use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, Textarea},
    v_flex,
};
use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, px,
};

use crate::core::serial::LineEnding;
use crate::core::session::SessionStatus;
use crate::ui::i18n;
use crate::ui::session_panel::SessionPanel;

/// Fixed width of the collapsible Quick Commands right drawer.
const DRAWER_WIDTH_PX: f32 = 264.;

/// Render the collapsible right-side Quick Commands drawer (default hidden, toggled via
/// toolbar button or `Ctrl+Shift+K`).
pub fn render_quick_commands_drawer(
    panel: &SessionPanel,
    cx: &mut Context<SessionPanel>,
) -> impl IntoElement {
    let theme = cx.theme();
    let t = i18n::t(cx);
    let id_prefix = panel.panel_uid;
    let is_connected = matches!(panel.session.status(), SessionStatus::Connected);
    let cmd_count = panel.quick_commands.len();

    let mut header = h_flex()
        .w_full()
        .h(px(32.))
        .px_2()
        .gap_1p5()
        .items_center()
        .border_b_1()
        .border_color(theme.border)
        .child(
            Icon::new(IconName::PanelRightOpen)
                .xsmall()
                .text_color(theme.muted_foreground),
        )
        .child(
            div()
                .text_xs()
                .font_semibold()
                .text_color(theme.foreground)
                .child(t.qc_panel_title),
        );
    if cmd_count > 0 {
        header = header.child(
            div()
                .px_1()
                .rounded(px(3.))
                .bg(theme.secondary)
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(cmd_count.to_string()),
        );
    }
    let header = header
        .child(div().flex_1())
        .child(
            Button::new(("qc-add-btn", id_prefix))
                .xsmall()
                .ghost()
                .icon(IconName::Plus)
                .tooltip(t.qc_add_tooltip)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.begin_add_quick_command(window, cx);
                })),
        )
        .child(
            Button::new(("qc-close-btn", id_prefix))
                .xsmall()
                .ghost()
                .icon(IconName::Close)
                .tooltip(t.qc_close_tooltip)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_quick_commands_drawer(window, cx);
                })),
        );

    let editor = if panel.qc_editor_open {
        let mode_btn = if panel.qc_editor_hex {
            Button::new(("qc-ed-mode", id_prefix))
                .xsmall()
                .warning()
                .label("HEX")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_qc_editor_hex(window, cx);
                }))
        } else {
            Button::new(("qc-ed-mode", id_prefix))
                .xsmall()
                .secondary()
                .label("ASCII")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_qc_editor_hex(window, cx);
                }))
        };

        let mut left_opts = h_flex().gap_1().items_center().child(mode_btn);
        if !panel.qc_editor_hex {
            left_opts = left_opts.child(
                Button::new(("qc-ed-eol", id_prefix))
                    .xsmall()
                    .ghost()
                    .label(panel.qc_editor_eol.label())
                    .on_click(cx.listener(|this, _, _window, cx| {
                        this.cycle_qc_editor_eol(cx);
                    })),
            );
        }

        let mut form = v_flex()
            .w_full()
            .p_2()
            .gap_1p5()
            .bg(theme.secondary.opacity(0.45))
            .border_b_1()
            .border_color(theme.border)
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let ks = &event.keystroke;
                if ks.key == "escape" {
                    cx.stop_propagation();
                    this.cancel_quick_command_edit(window, cx);
                } else if ks.key == "enter" && (ks.modifiers.control || ks.modifiers.platform) {
                    cx.stop_propagation();
                    this.commit_quick_command_edit(window, cx);
                }
            }))
            .child(Input::new(&panel.qc_name_input).xsmall())
            .child(Textarea::new(&panel.qc_payload_input).xsmall().h(px(58.)))
            .child(
                h_flex()
                    .w_full()
                    .gap_1()
                    .items_center()
                    .child(left_opts)
                    .child(div().flex_1())
                    .child(
                        Button::new(("qc-ed-cancel", id_prefix))
                            .xsmall()
                            .ghost()
                            .label(t.qc_cancel_label)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.cancel_quick_command_edit(window, cx);
                            })),
                    )
                    .child(
                        Button::new(("qc-ed-save", id_prefix))
                            .xsmall()
                            .primary()
                            .label(t.qc_save_label)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.commit_quick_command_edit(window, cx);
                            })),
                    ),
            );

        if let Some(err) = &panel.qc_editor_error {
            form = form.child(
                div()
                    .text_xs()
                    .text_color(theme.danger)
                    .child(err.clone()),
            );
        }

        Some(form)
    } else {
        None
    };

    let list_body = if panel.quick_commands.is_empty() {
        v_flex()
            .flex_1()
            .w_full()
            .px_4()
            .py_6()
            .gap_1p5()
            .items_center()
            .justify_center()
            .text_center()
            .child(
                Icon::new(IconName::SquareTerminal)
                    .size(px(20.))
                    .text_color(theme.muted_foreground.opacity(0.6)),
            )
            .child(
                div()
                    .text_xs()
                    .font_medium()
                    .text_color(theme.muted_foreground)
                    .child(t.qc_empty_title),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground.opacity(0.75))
                    .child(t.qc_empty_hint),
            )
            .into_any_element()
    } else {
        let mut cards = v_flex().w_full().p_1p5().gap_1p5();
        for (idx, cmd) in panel.quick_commands.iter().enumerate() {
            let cmd_id_send = cmd.id.clone();
            let cmd_id_send_btn = cmd.id.clone();
            let cmd_id_fill = cmd.id.clone();
            let cmd_id_edit = cmd.id.clone();
            let cmd_id_del = cmd.id.clone();
            let title = SharedString::from(cmd.display_name().to_owned());
            let preview_text = single_line_preview(&cmd.payload);
            let is_editing_this = panel.qc_editor_open
                && panel.qc_editing_id.as_deref() == Some(cmd.id.as_str());

            let (badge_label, badge_bg, badge_fg) = if cmd.hex_mode {
                (
                    SharedString::new_static("HEX"),
                    theme.warning.opacity(0.18),
                    theme.warning,
                )
            } else {
                let eol: LineEnding = cmd.line_ending.into();
                (
                    SharedString::new_static(eol.label()),
                    theme.secondary,
                    theme.muted_foreground,
                )
            };

            let card_border = if is_editing_this {
                theme.primary
            } else {
                theme.border
            };
            let hover_border = theme.primary.opacity(0.65);

            let card = v_flex()
                .id(("qc-card", id_prefix * 1000 + idx))
                .w_full()
                .p_1p5()
                .gap_1()
                .rounded(px(6.))
                .bg(theme.background)
                .border_1()
                .border_color(card_border)
                .cursor_pointer()
                .hover(move |s| s.border_color(hover_border))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.trigger_quick_command(&cmd_id_send, window, cx);
                }))
                .child(
                    h_flex()
                        .w_full()
                        .gap_1()
                        .items_center()
                        .child(
                            div()
                                .flex_shrink_0()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .child(
                                    Button::new(("qc-send-btn", id_prefix * 1000 + idx))
                                        .xsmall()
                                        .ghost()
                                        .icon(
                                            Icon::new(IconName::Play).text_color(if is_connected {
                                                theme.primary
                                            } else {
                                                theme.muted_foreground
                                            }),
                                        )
                                        .tooltip(t.qc_send_tooltip)
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.trigger_quick_command(
                                                &cmd_id_send_btn,
                                                window,
                                                cx,
                                            );
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .text_xs()
                                .font_medium()
                                .text_color(theme.foreground)
                                .child(title),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .px_1()
                                .rounded(px(3.))
                                .bg(badge_bg)
                                .text_xs()
                                .text_color(badge_fg)
                                .child(badge_label),
                        )
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .gap_0p5()
                                .items_center()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .child(
                                    Button::new(("qc-fill", id_prefix * 1000 + idx))
                                        .xsmall()
                                        .ghost()
                                        .icon(IconName::ArrowDown)
                                        .tooltip(t.qc_fill_tooltip)
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.fill_quick_command_to_tx(
                                                &cmd_id_fill,
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                                .child(
                                    Button::new(("qc-edit", id_prefix * 1000 + idx))
                                        .xsmall()
                                        .ghost()
                                        .icon(IconName::Settings2)
                                        .tooltip(t.qc_edit_tooltip)
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.begin_edit_quick_command(
                                                &cmd_id_edit,
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                                .child(
                                    Button::new(("qc-del", id_prefix * 1000 + idx))
                                        .xsmall()
                                        .ghost()
                                        .icon(IconName::Close)
                                        .tooltip(t.qc_delete_tooltip)
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.delete_quick_command(&cmd_id_del, window, cx);
                                        })),
                                ),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .font_family(theme.mono_font_family.clone())
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(preview_text),
                );

            cards = cards.child(card);
        }

        div()
            .id(("qc-scroll-list", id_prefix))
            .flex_1()
            .w_full()
            .min_h_0()
            .overflow_y_scroll()
            .child(cards)
            .into_any_element()
    };

    let mut drawer = v_flex()
        .w(px(DRAWER_WIDTH_PX))
        .flex_shrink_0()
        .h_full()
        .min_h_0()
        .bg(theme.title_bar)
        .border_l_1()
        .border_color(theme.border)
        .child(header);

    if let Some(editor) = editor {
        drawer = drawer.child(editor);
    }

    drawer.child(list_body)
}

fn single_line_preview(payload: &str) -> SharedString {
    let mut lines = payload.lines();
    let first = lines.next().unwrap_or("").trim();
    if lines.next().is_some() {
        SharedString::from(format!("{first} ↵…"))
    } else {
        SharedString::from(first.to_owned())
    }
}
