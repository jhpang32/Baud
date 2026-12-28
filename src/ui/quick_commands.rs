use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, Textarea},
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    v_flex,
};
use gpui_kit::{
    Anchor, AnyElement, Context, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, div, px,
};

use crate::core::config::TriggerAction;
use crate::core::serial::{HexChecksum, LineEnding};
use crate::core::session::SessionStatus;
use crate::ui::i18n;
use crate::ui::session_panel::{QuickCommandsTab, SessionPanel};

/// Fixed width of the collapsible Quick Commands right drawer.
const DRAWER_WIDTH_PX: f32 = 296.;

/// Render the collapsible right-side Quick Commands & Sequences drawer (default hidden, toggled via
/// toolbar button or `Ctrl+Shift+K`).
pub fn render_quick_commands_drawer(
    panel: &SessionPanel,
    cx: &mut Context<SessionPanel>,
) -> impl IntoElement {
    let theme = cx.theme();
    let t = i18n::t(cx);
    let id_prefix = panel.panel_uid;
    let active_tab = panel.qc_active_tab;
    let cmd_count = panel.quick_commands.len();
    let seq_count = panel.command_sequences.len();
    let trg_count = panel.auto_triggers.len();

    let add_tooltip = match active_tab {
        QuickCommandsTab::Commands => t.qc_add_tooltip,
        QuickCommandsTab::Sequences => t.seq_add_tooltip,
        QuickCommandsTab::Triggers => t.trg_add_tooltip,
    };

    let header = h_flex()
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
        )
        .child(div().flex_1())
        .child(
            Button::new(("qc-add-btn", id_prefix))
                .xsmall()
                .ghost()
                .icon(IconName::Plus)
                .tooltip(add_tooltip)
                .on_click(cx.listener(|this, _, window, cx| match this.qc_active_tab {
                    QuickCommandsTab::Commands => this.begin_add_quick_command(window, cx),
                    QuickCommandsTab::Sequences => this.begin_add_sequence(window, cx),
                    QuickCommandsTab::Triggers => this.begin_add_trigger(window, cx),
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

    let cmd_tab_label = if cmd_count > 0 {
        format!("{} ({cmd_count})", t.qc_tab_commands)
    } else {
        t.qc_tab_commands.to_owned()
    };
    let seq_tab_label = if seq_count > 0 {
        format!("{} ({seq_count})", t.qc_tab_sequences)
    } else {
        t.qc_tab_sequences.to_owned()
    };
    let trg_tab_label = if trg_count > 0 {
        format!("{} ({trg_count})", t.qc_tab_triggers)
    } else {
        t.qc_tab_triggers.to_owned()
    };

    let tab_bar = h_flex()
        .w_full()
        .px_1p5()
        .py_1()
        .gap_1()
        .items_center()
        .border_b_1()
        .border_color(theme.border)
        .child(
            div().flex_1().child(
                if active_tab == QuickCommandsTab::Commands {
                    Button::new(("qc-tab-cmds", id_prefix))
                        .xsmall()
                        .w_full()
                        .secondary()
                        .label(cmd_tab_label)
                } else {
                    Button::new(("qc-tab-cmds", id_prefix))
                        .xsmall()
                        .w_full()
                        .ghost()
                        .label(cmd_tab_label)
                }
                .on_click(cx.listener(|this, _, window, cx| {
                    this.set_qc_active_tab(QuickCommandsTab::Commands, window, cx);
                })),
            ),
        )
        .child(
            div().flex_1().child(
                if active_tab == QuickCommandsTab::Sequences {
                    Button::new(("qc-tab-seqs", id_prefix))
                        .xsmall()
                        .w_full()
                        .secondary()
                        .label(seq_tab_label)
                } else {
                    Button::new(("qc-tab-seqs", id_prefix))
                        .xsmall()
                        .w_full()
                        .ghost()
                        .label(seq_tab_label)
                }
                .on_click(cx.listener(|this, _, window, cx| {
                    this.set_qc_active_tab(QuickCommandsTab::Sequences, window, cx);
                })),
            ),
        )
        .child(
            div().flex_1().child(
                if active_tab == QuickCommandsTab::Triggers {
                    Button::new(("qc-tab-trgs", id_prefix))
                        .xsmall()
                        .w_full()
                        .secondary()
                        .label(trg_tab_label)
                } else {
                    Button::new(("qc-tab-trgs", id_prefix))
                        .xsmall()
                        .w_full()
                        .ghost()
                        .label(trg_tab_label)
                }
                .on_click(cx.listener(|this, _, window, cx| {
                    this.set_qc_active_tab(QuickCommandsTab::Triggers, window, cx);
                })),
            ),
        );

    let drawer_bg = theme.title_bar;
    let drawer_border = theme.border;

    let (editor, list_body) = match active_tab {
        QuickCommandsTab::Commands => (
            render_command_editor(panel, cx),
            render_commands_list(panel, cx),
        ),
        QuickCommandsTab::Sequences => (
            render_sequence_editor(panel, cx),
            render_sequences_list(panel, cx),
        ),
        QuickCommandsTab::Triggers => (
            render_trigger_editor(panel, cx),
            render_triggers_list(panel, cx),
        ),
    };

    let mut drawer = v_flex()
        .w(px(DRAWER_WIDTH_PX))
        .flex_shrink_0()
        .h_full()
        .min_h_0()
        .bg(drawer_bg)
        .border_l_1()
        .border_color(drawer_border)
        .child(header)
        .child(tab_bar);

    if let Some(editor) = editor {
        drawer = drawer.child(editor);
    }

    drawer.child(list_body)
}

fn render_command_editor(
    panel: &SessionPanel,
    cx: &mut Context<SessionPanel>,
) -> Option<AnyElement> {
    if !panel.qc_editor_open {
        return None;
    }
    let theme = cx.theme();
    let t = i18n::t(cx);
    let id_prefix = panel.panel_uid;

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
    } else {
        let qc_crc_panel = cx.entity().clone();
        let active_ck = panel.qc_editor_checksum;
        let btn = Button::new(("qc-ed-crc", id_prefix))
            .xsmall()
            .label(active_ck.short_label())
            .tooltip(t.tx_crc_tooltip);
        let btn = if active_ck.is_enabled() {
            btn.secondary()
        } else {
            btn.ghost()
        };
        left_opts = left_opts.child(
            btn.dropdown_menu(move |mut menu: PopupMenu, _window, cx| {
                let zh = i18n::lang(cx) == i18n::Language::Zh;
                let current = qc_crc_panel.read(cx).qc_editor_checksum;
                for &ck in HexChecksum::ALL {
                    if matches!(
                        ck,
                        HexChecksum::Crc16Modbus | HexChecksum::Sum8 | HexChecksum::Crc32Le
                    ) {
                        menu = menu.separator();
                    }
                    let target = qc_crc_panel.clone();
                    menu = menu.item(
                        PopupMenuItem::new(ck.menu_label(zh))
                            .checked(ck == current)
                            .on_click(move |_, _window, cx| {
                                target.update(cx, |this, cx| {
                                    this.set_qc_editor_checksum(ck, cx);
                                });
                            }),
                    );
                }
                menu
            })
            .anchor(Anchor::TopLeft),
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
        form = form.child(div().text_xs().text_color(theme.danger).child(err.clone()));
    }

    Some(form.into_any_element())
}

fn render_commands_list(
    panel: &SessionPanel,
    cx: &mut Context<SessionPanel>,
) -> AnyElement {
    let theme = cx.theme();
    let t = i18n::t(cx);
    let id_prefix = panel.panel_uid;
    let is_connected = matches!(panel.session.status(), SessionStatus::Connected);
    let can_send = if crate::ui::broadcast::is_active(cx) {
        crate::ui::broadcast::ready_target_count_for(
            panel.panel_uid,
            is_connected,
            panel.session.is_transferring(),
            cx,
        ) > 0
    } else {
        is_connected && !panel.session.is_transferring()
    };

    if panel.quick_commands.is_empty() {
        return v_flex()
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
            .into_any_element();
    }

    let mut cards = v_flex().w_full().p_1p5().gap_1p5();
    for (idx, cmd) in panel.quick_commands.iter().enumerate() {
        let cmd_id_send = cmd.id.clone();
        let cmd_id_send_btn = cmd.id.clone();
        let cmd_id_fill = cmd.id.clone();
        let cmd_id_edit = cmd.id.clone();
        let cmd_id_del = cmd.id.clone();
        let title = SharedString::from(cmd.display_name().to_owned());
        let preview_text = single_line_preview(&cmd.payload);
        let is_editing_this =
            panel.qc_editor_open && panel.qc_editing_id.as_deref() == Some(cmd.id.as_str());

        let (badge_label, badge_bg, badge_fg) = if cmd.hex_mode {
            let label = if cmd.hex_checksum.is_enabled() {
                SharedString::from(format!("HEX · {}", cmd.hex_checksum.short_label()))
            } else {
                SharedString::new_static("HEX")
            };
            (label, theme.warning.opacity(0.18), theme.warning)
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
                                    .icon(Icon::new(IconName::Play).text_color(if can_send {
                                        theme.primary
                                    } else {
                                        theme.muted_foreground
                                    }))
                                    .tooltip(t.qc_send_tooltip)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.trigger_quick_command(&cmd_id_send_btn, window, cx);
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
                                        this.fill_quick_command_to_tx(&cmd_id_fill, window, cx);
                                    })),
                            )
                            .child(
                                Button::new(("qc-edit", id_prefix * 1000 + idx))
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::Settings2)
                                    .tooltip(t.qc_edit_tooltip)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.begin_edit_quick_command(&cmd_id_edit, window, cx);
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
}

fn render_sequence_editor(
    panel: &SessionPanel,
    cx: &mut Context<SessionPanel>,
) -> Option<AnyElement> {
    if !panel.seq_editor_open {
        return None;
    }
    let theme = cx.theme();
    let t = i18n::t(cx);
    let id_prefix = panel.panel_uid;
    let step_count = panel.seq_draft_steps.len();

    let loop_btn = if panel.seq_draft_loop {
        Button::new(("seq-ed-loop", id_prefix))
            .xsmall()
            .secondary()
            .icon(IconName::RotateCw)
            .label(t.seq_loop_label)
            .tooltip(t.seq_loop_tooltip)
            .on_click(cx.listener(|this, _, _window, cx| {
                this.toggle_seq_draft_loop(cx);
            }))
    } else {
        Button::new(("seq-ed-loop", id_prefix))
            .xsmall()
            .ghost()
            .label(t.seq_once_label)
            .tooltip(t.seq_loop_tooltip)
            .on_click(cx.listener(|this, _, _window, cx| {
                this.toggle_seq_draft_loop(cx);
            }))
    };

    let step_mode_btn = if panel.seq_step_hex {
        Button::new(("seq-step-mode", id_prefix))
            .xsmall()
            .warning()
            .label("HEX")
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_seq_step_hex(window, cx);
            }))
    } else {
        Button::new(("seq-step-mode", id_prefix))
            .xsmall()
            .secondary()
            .label("ASCII")
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_seq_step_hex(window, cx);
            }))
    };

    let mut step_opts = h_flex().w_full().gap_1().items_center().child(step_mode_btn);
    if !panel.seq_step_hex {
        step_opts = step_opts.child(
            Button::new(("seq-step-eol", id_prefix))
                .xsmall()
                .ghost()
                .label(panel.seq_step_eol.label())
                .on_click(cx.listener(|this, _, _window, cx| {
                    this.cycle_seq_step_eol(cx);
                })),
        );
    }
    step_opts = step_opts
        .child(div().flex_1())
        .child(
            div()
                .w(px(54.))
                .child(Input::new(&panel.seq_step_delay_input).xsmall()),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("ms"),
        )
        .child(
            Button::new(("seq-step-add", id_prefix))
                .xsmall()
                .secondary()
                .icon(IconName::Plus)
                .tooltip(t.seq_add_step_tooltip)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.add_sequence_draft_step(window, cx);
                })),
        );

    let mut steps_list = v_flex().w_full().gap_1();
    for (idx, step) in panel.seq_draft_steps.iter().enumerate() {
        let preview = single_line_preview(&step.payload);
        let badge = if step.hex_mode {
            SharedString::new_static("HEX")
        } else {
            let eol: LineEnding = step.line_ending.into();
            SharedString::new_static(eol.label())
        };
        let is_first = idx == 0;
        let is_last = idx + 1 >= step_count;

        steps_list = steps_list.child(
            h_flex()
                .w_full()
                .px_1p5()
                .py_0p5()
                .gap_1()
                .items_center()
                .rounded(px(4.))
                .bg(theme.background)
                .border_1()
                .border_color(theme.border)
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("{}.", idx + 1)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .font_family(theme.mono_font_family.clone())
                        .text_xs()
                        .text_color(theme.foreground)
                        .child(preview),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("{badge} · {}ms", step.delay_ms)),
                )
                .child(
                    Button::new(("seq-step-up", id_prefix * 1000 + idx))
                        .xsmall()
                        .ghost()
                        .icon(IconName::ArrowUp)
                        .disabled(is_first)
                        .on_click(cx.listener(move |this, _, _window, cx| {
                            this.move_sequence_draft_step(idx, -1, cx);
                        })),
                )
                .child(
                    Button::new(("seq-step-dn", id_prefix * 1000 + idx))
                        .xsmall()
                        .ghost()
                        .icon(IconName::ArrowDown)
                        .disabled(is_last)
                        .on_click(cx.listener(move |this, _, _window, cx| {
                            this.move_sequence_draft_step(idx, 1, cx);
                        })),
                )
                .child(
                    Button::new(("seq-step-rm", id_prefix * 1000 + idx))
                        .xsmall()
                        .ghost()
                        .icon(IconName::Close)
                        .on_click(cx.listener(move |this, _, _window, cx| {
                            this.remove_sequence_draft_step(idx, cx);
                        })),
                ),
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
                this.cancel_sequence_edit(window, cx);
            } else if ks.key == "enter" && (ks.modifiers.control || ks.modifiers.platform) {
                cx.stop_propagation();
                this.commit_sequence_edit(window, cx);
            }
        }))
        .child(Input::new(&panel.seq_name_input).xsmall());

    if step_count > 0 {
        form = form.child(
            div()
                .id(("seq-draft-steps-scroll", id_prefix))
                .w_full()
                .max_h(px(140.))
                .overflow_y_scroll()
                .child(steps_list),
        );
    }

    form = form
        .child(
            v_flex()
                .w_full()
                .p_1p5()
                .gap_1()
                .rounded(px(5.))
                .bg(theme.background.opacity(0.65))
                .border_1()
                .border_color(theme.border)
                .child(Input::new(&panel.seq_step_payload_input).xsmall())
                .child(step_opts),
        )
        .child(
            h_flex()
                .w_full()
                .gap_1()
                .items_center()
                .child(loop_btn)
                .child(div().flex_1())
                .child(
                    Button::new(("seq-ed-cancel", id_prefix))
                        .xsmall()
                        .ghost()
                        .label(t.qc_cancel_label)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.cancel_sequence_edit(window, cx);
                        })),
                )
                .child(
                    Button::new(("seq-ed-save", id_prefix))
                        .xsmall()
                        .primary()
                        .label(t.qc_save_label)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.commit_sequence_edit(window, cx);
                        })),
                ),
        );

    if let Some(err) = &panel.seq_editor_error {
        form = form.child(div().text_xs().text_color(theme.danger).child(err.clone()));
    }

    Some(form.into_any_element())
}

fn render_sequences_list(
    panel: &SessionPanel,
    cx: &mut Context<SessionPanel>,
) -> AnyElement {
    let theme = cx.theme();
    let t = i18n::t(cx);
    let id_prefix = panel.panel_uid;
    let is_connected = matches!(panel.session.status(), SessionStatus::Connected);
    let can_run_seq = is_connected && !panel.session.is_transferring();

    if panel.command_sequences.is_empty() {
        return v_flex()
            .flex_1()
            .w_full()
            .px_4()
            .py_6()
            .gap_1p5()
            .items_center()
            .justify_center()
            .text_center()
            .child(
                Icon::new(IconName::RotateCw)
                    .size(px(20.))
                    .text_color(theme.muted_foreground.opacity(0.6)),
            )
            .child(
                div()
                    .text_xs()
                    .font_medium()
                    .text_color(theme.muted_foreground)
                    .child(t.seq_empty_title),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground.opacity(0.75))
                    .child(t.seq_empty_hint),
            )
            .into_any_element();
    }

    let mut cards = v_flex().w_full().p_1p5().gap_1p5();
    for (idx, seq) in panel.command_sequences.iter().enumerate() {
        let seq_id_run = seq.id.clone();
        let seq_id_edit = seq.id.clone();
        let seq_id_del = seq.id.clone();
        let title = SharedString::from(seq.display_name().to_owned());
        let is_editing_this =
            panel.seq_editor_open && panel.seq_editing_id.as_deref() == Some(seq.id.as_str());
        let running_state = panel
            .active_sequence
            .as_ref()
            .filter(|run| run.sequence_id == seq.id);
        let is_running_this = running_state.is_some();

        let card_border = if is_running_this || is_editing_this {
            theme.primary
        } else {
            theme.border
        };
        let hover_border = theme.primary.opacity(0.65);

        let run_btn = if is_running_this {
            Button::new(("seq-run-btn", id_prefix * 1000 + idx))
                .xsmall()
                .danger()
                .child(Icon::new(IconName::Square).size(px(10.)))
                .tooltip(t.seq_stop_tooltip)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.toggle_run_command_sequence(&seq_id_run, window, cx);
                }))
        } else {
            Button::new(("seq-run-btn", id_prefix * 1000 + idx))
                .xsmall()
                .ghost()
                .icon(Icon::new(IconName::Play).text_color(if can_run_seq {
                    theme.primary
                } else {
                    theme.muted_foreground
                }))
                .tooltip(if can_run_seq {
                    t.seq_run_tooltip
                } else {
                    t.tx_send_disabled_tooltip
                })
                .disabled(!can_run_seq)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.toggle_run_command_sequence(&seq_id_run, window, cx);
                }))
        };

        let mut meta_row = h_flex().w_full().gap_1().items_center();
        if let Some(run) = running_state {
            let progress_label = if seq.is_infinite() {
                format!("#{} · {}/{}", run.iteration, run.step_index + 1, run.total_steps)
            } else {
                format!("{}/{}", run.step_index + 1, run.total_steps)
            };
            meta_row = meta_row.child(
                div()
                    .px_1()
                    .rounded(px(3.))
                    .bg(theme.primary.opacity(0.18))
                    .text_xs()
                    .font_medium()
                    .text_color(theme.primary)
                    .child(progress_label),
            );
        }
        meta_row = meta_row.child(
            div()
                .px_1()
                .rounded(px(3.))
                .bg(theme.secondary)
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format!("{} {}", seq.steps.len(), t.seq_steps_unit)),
        );
        if seq.is_infinite() {
            meta_row = meta_row.child(
                div()
                    .px_1()
                    .rounded(px(3.))
                    .bg(theme.secondary)
                    .text_xs()
                    .text_color(theme.primary)
                    .child("∞"),
            );
        }
        let total_ms = seq.total_delay_ms();
        if total_ms > 0 {
            meta_row = meta_row.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format_duration_ms(total_ms)),
            );
        }

        let preview_text = sequence_preview(seq);

        let card = v_flex()
            .id(("seq-card", id_prefix * 1000 + idx))
            .w_full()
            .p_1p5()
            .gap_1()
            .rounded(px(6.))
            .bg(theme.background)
            .border_1()
            .border_color(card_border)
            .hover(move |s| s.border_color(hover_border))
            .child(
                h_flex()
                    .w_full()
                    .gap_1()
                    .items_center()
                    .child(div().flex_shrink_0().child(run_btn))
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
                        h_flex()
                            .flex_shrink_0()
                            .gap_0p5()
                            .items_center()
                            .child(
                                Button::new(("seq-edit", id_prefix * 1000 + idx))
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::Settings2)
                                    .tooltip(t.seq_edit_tooltip)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.begin_edit_sequence(&seq_id_edit, window, cx);
                                    })),
                            )
                            .child(
                                Button::new(("seq-del", id_prefix * 1000 + idx))
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::Close)
                                    .tooltip(t.seq_delete_tooltip)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.delete_command_sequence(&seq_id_del, window, cx);
                                    })),
                            ),
                    ),
            )
            .child(meta_row)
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
        .id(("seq-scroll-list", id_prefix))
        .flex_1()
        .w_full()
        .min_h_0()
        .overflow_y_scroll()
        .child(cards)
        .into_any_element()
}

fn render_trigger_editor(
    panel: &SessionPanel,
    cx: &mut Context<SessionPanel>,
) -> Option<AnyElement> {
    if !panel.trg_editor_open {
        return None;
    }
    let theme = cx.theme();
    let t = i18n::t(cx);
    let id_prefix = panel.panel_uid;

    let case_btn = if panel.trg_editor_case {
        Button::new(("trg-ed-case", id_prefix))
            .xsmall()
            .secondary()
            .icon(IconName::CaseSensitive)
            .tooltip(t.case_on_tooltip)
            .on_click(cx.listener(|this, _, _window, cx| {
                this.toggle_trg_editor_case(cx);
            }))
    } else {
        Button::new(("trg-ed-case", id_prefix))
            .xsmall()
            .ghost()
            .icon(IconName::CaseSensitive)
            .tooltip(t.case_off_tooltip)
            .on_click(cx.listener(|this, _, _window, cx| {
                this.toggle_trg_editor_case(cx);
            }))
    };

    let regex_btn = if panel.trg_editor_regex {
        Button::new(("trg-ed-regex", id_prefix))
            .xsmall()
            .secondary()
            .label(".*")
            .tooltip(t.regex_on_tooltip)
            .on_click(cx.listener(|this, _, _window, cx| {
                this.toggle_trg_editor_regex(cx);
            }))
    } else {
        Button::new(("trg-ed-regex", id_prefix))
            .xsmall()
            .ghost()
            .label(".*")
            .tooltip(t.regex_off_tooltip)
            .on_click(cx.listener(|this, _, _window, cx| {
                this.toggle_trg_editor_regex(cx);
            }))
    };

    let oneshot_btn = if panel.trg_editor_one_shot {
        Button::new(("trg-ed-oneshot", id_prefix))
            .xsmall()
            .secondary()
            .label(t.trg_oneshot_label)
            .tooltip(t.trg_oneshot_tooltip)
            .on_click(cx.listener(|this, _, _window, cx| {
                this.toggle_trg_editor_one_shot(cx);
            }))
    } else {
        Button::new(("trg-ed-oneshot", id_prefix))
            .xsmall()
            .ghost()
            .label(t.trg_oneshot_label)
            .tooltip(t.trg_oneshot_tooltip)
            .on_click(cx.listener(|this, _, _window, cx| {
                this.toggle_trg_editor_one_shot(cx);
            }))
    };

    let action_label = match panel.trg_editor_action {
        TriggerAction::Reply => t.trg_action_reply,
        TriggerAction::Alert => t.trg_action_alert,
        TriggerAction::StopAndAlert => t.trg_action_stop_alert,
    };
    let action_btn = {
        let btn = Button::new(("trg-ed-action", id_prefix))
            .xsmall()
            .label(action_label)
            .tooltip(t.trg_action_tooltip)
            .on_click(cx.listener(|this, _, _window, cx| {
                this.cycle_trg_editor_action(cx);
            }));
        match panel.trg_editor_action {
            TriggerAction::Reply => btn.secondary(),
            TriggerAction::Alert => btn.info(),
            TriggerAction::StopAndAlert => btn.warning(),
        }
    };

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
                this.cancel_trigger_edit(window, cx);
            } else if ks.key == "enter" && (ks.modifiers.control || ks.modifiers.platform) {
                cx.stop_propagation();
                this.commit_trigger_edit(window, cx);
            }
        }))
        .child(Input::new(&panel.trg_name_input).xsmall())
        .child(Input::new(&panel.trg_pattern_input).xsmall())
        .child(
            h_flex()
                .w_full()
                .gap_1()
                .items_center()
                .child(case_btn)
                .child(regex_btn)
                .child(oneshot_btn)
                .child(div().flex_1())
                .child(action_btn),
        );

    if panel.trg_editor_action == TriggerAction::Reply {
        let mode_btn = if panel.trg_editor_hex {
            Button::new(("trg-ed-mode", id_prefix))
                .xsmall()
                .warning()
                .label("HEX")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_trg_editor_hex(window, cx);
                }))
        } else {
            Button::new(("trg-ed-mode", id_prefix))
                .xsmall()
                .secondary()
                .label("ASCII")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_trg_editor_hex(window, cx);
                }))
        };

        let mut reply_opts = h_flex().w_full().gap_1().items_center().child(mode_btn);
        if !panel.trg_editor_hex {
            reply_opts = reply_opts.child(
                Button::new(("trg-ed-eol", id_prefix))
                    .xsmall()
                    .ghost()
                    .label(panel.trg_editor_eol.label())
                    .on_click(cx.listener(|this, _, _window, cx| {
                        this.cycle_trg_editor_eol(cx);
                    })),
            );
        }
        reply_opts = reply_opts
            .child(div().flex_1())
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t.trg_delay_label),
            )
            .child(div().w(px(50.)).child(Input::new(&panel.trg_delay_input).xsmall()))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("ms"),
            );

        form = form.child(
            v_flex()
                .w_full()
                .p_1p5()
                .gap_1()
                .rounded(px(5.))
                .bg(theme.background.opacity(0.65))
                .border_1()
                .border_color(theme.border)
                .child(Input::new(&panel.trg_reply_input).xsmall())
                .child(reply_opts),
        );
    }

    form = form.child(
        h_flex()
            .w_full()
            .gap_1()
            .items_center()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t.trg_cooldown_label),
            )
            .child(
                div()
                    .w(px(54.))
                    .child(Input::new(&panel.trg_cooldown_input).xsmall()),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("ms"),
            )
            .child(div().flex_1())
            .child(
                Button::new(("trg-ed-cancel", id_prefix))
                    .xsmall()
                    .ghost()
                    .label(t.qc_cancel_label)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.cancel_trigger_edit(window, cx);
                    })),
            )
            .child(
                Button::new(("trg-ed-save", id_prefix))
                    .xsmall()
                    .primary()
                    .label(t.qc_save_label)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.commit_trigger_edit(window, cx);
                    })),
            ),
    );

    if let Some(err) = &panel.trg_editor_error {
        form = form.child(div().text_xs().text_color(theme.danger).child(err.clone()));
    }

    Some(form.into_any_element())
}

fn render_triggers_list(
    panel: &SessionPanel,
    cx: &mut Context<SessionPanel>,
) -> AnyElement {
    let theme = cx.theme();
    let t = i18n::t(cx);
    let id_prefix = panel.panel_uid;

    if panel.auto_triggers.is_empty() {
        return v_flex()
            .flex_1()
            .w_full()
            .px_4()
            .py_6()
            .gap_1p5()
            .items_center()
            .justify_center()
            .text_center()
            .child(
                Icon::new(IconName::TriangleAlert)
                    .size(px(20.))
                    .text_color(theme.muted_foreground.opacity(0.6)),
            )
            .child(
                div()
                    .text_xs()
                    .font_medium()
                    .text_color(theme.muted_foreground)
                    .child(t.trg_empty_title),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground.opacity(0.75))
                    .child(t.trg_empty_hint),
            )
            .into_any_element();
    }

    let armed_dot = if panel.triggers_armed {
        theme.success
    } else {
        theme.muted_foreground.opacity(0.4)
    };
    let armed_btn = {
        let btn = Button::new(("trg-master-armed", id_prefix))
            .xsmall()
            .child(div().size(px(6.)).rounded_full().bg(armed_dot))
            .child(if panel.triggers_armed {
                t.trg_armed_label
            } else {
                t.trg_paused_label
            })
            .tooltip(if panel.triggers_armed {
                t.trg_armed_tooltip
            } else {
                t.trg_paused_tooltip
            })
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_triggers_armed(window, cx);
            }));
        if panel.triggers_armed {
            btn.secondary()
        } else {
            btn.ghost()
        }
    };

    let has_disarmed_oneshot = !panel.trigger_disarmed_oneshots.is_empty();
    let has_any_hits = panel.trigger_hit_counts.values().any(|&c| c > 0);

    let mut controls_bar = h_flex()
        .w_full()
        .px_2()
        .py_1()
        .gap_1()
        .items_center()
        .border_b_1()
        .border_color(theme.border)
        .child(armed_btn)
        .child(div().flex_1());

    if has_disarmed_oneshot {
        controls_bar = controls_bar.child(
            Button::new(("trg-rearm-btn", id_prefix))
                .xsmall()
                .ghost()
                .icon(IconName::RefreshCw)
                .label(t.trg_rearm_label)
                .tooltip(t.trg_rearm_tooltip)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.rearm_oneshot_triggers(window, cx);
                })),
        );
    }
    if has_any_hits {
        controls_bar = controls_bar.child(
            Button::new(("trg-reset-hits", id_prefix))
                .xsmall()
                .ghost()
                .icon(IconName::Delete)
                .tooltip(t.trg_reset_hits_tooltip)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.reset_trigger_hit_counts(window, cx);
                })),
        );
    }

    let mut cards = v_flex().w_full().p_1p5().gap_1p5();
    for (idx, trig) in panel.auto_triggers.iter().enumerate() {
        let trg_id_toggle = trig.id.clone();
        let trg_id_edit = trig.id.clone();
        let trg_id_del = trig.id.clone();
        let title = SharedString::from(trig.display_name().to_owned());
        let is_editing_this =
            panel.trg_editor_open && panel.trg_editing_id.as_deref() == Some(trig.id.as_str());
        let hit_count = panel.trigger_hit_counts.get(&trig.id).copied().unwrap_or(0);
        let is_disarmed_oneshot = panel.trigger_disarmed_oneshots.contains(&trig.id);
        let effectively_active = panel.triggers_armed && trig.enabled && !is_disarmed_oneshot;

        let dot_color = if effectively_active {
            theme.success
        } else if trig.enabled {
            theme.warning.opacity(0.6)
        } else {
            theme.muted_foreground.opacity(0.35)
        };

        let card_border = if is_editing_this {
            theme.primary
        } else if hit_count > 0 && effectively_active {
            theme.primary.opacity(0.55)
        } else {
            theme.border
        };
        let hover_border = theme.primary.opacity(0.65);

        let pattern_preview = if trig.use_regex {
            format!("IF /{}/", trig.pattern)
        } else {
            format!("IF \"{}\"", trig.pattern)
        };

        let action_summary = match trig.action {
            TriggerAction::Reply => {
                let mut s = if trig.reply_hex {
                    format!("→ HEX {}", single_line_preview(&trig.reply_payload))
                } else {
                    let eol: LineEnding = trig.reply_line_ending.into();
                    let body = single_line_preview(&trig.reply_payload);
                    if body.is_empty() {
                        format!("→ ({})", eol.label())
                    } else {
                        format!("→ {body} ({})", eol.label())
                    }
                };
                if trig.delay_ms > 0 {
                    s.push_str(&format!(" · +{}ms", trig.delay_ms));
                }
                s
            }
            TriggerAction::Alert => format!("→ {}", t.trg_action_alert),
            TriggerAction::StopAndAlert => format!("→ {}", t.trg_action_stop_alert),
        };

        let mut header_row = h_flex()
            .w_full()
            .gap_1()
            .items_center()
            .child(
                Button::new(("trg-toggle", id_prefix * 1000 + idx))
                    .xsmall()
                    .ghost()
                    .tooltip(t.trg_toggle_tooltip)
                    .child(div().size(px(8.)).rounded_full().bg(dot_color))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.toggle_auto_trigger_enabled(&trg_id_toggle, window, cx);
                    })),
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
                    .text_color(if trig.enabled {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    })
                    .child(title),
            );

        if is_disarmed_oneshot {
            header_row = header_row.child(
                div()
                    .flex_shrink_0()
                    .px_1()
                    .rounded(px(3.))
                    .bg(theme.secondary)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t.trg_done_badge),
            );
        } else if trig.one_shot {
            header_row = header_row.child(
                div()
                    .flex_shrink_0()
                    .px_1()
                    .rounded(px(3.))
                    .bg(theme.secondary)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("1×"),
            );
        }

        if hit_count > 0 {
            header_row = header_row.child(
                div()
                    .flex_shrink_0()
                    .px_1()
                    .rounded(px(3.))
                    .bg(theme.primary.opacity(0.18))
                    .text_xs()
                    .font_semibold()
                    .text_color(theme.primary)
                    .child(format!("×{hit_count}")),
            );
        }

        header_row = header_row.child(
            h_flex()
                .flex_shrink_0()
                .gap_0p5()
                .items_center()
                .child(
                    Button::new(("trg-edit", id_prefix * 1000 + idx))
                        .xsmall()
                        .ghost()
                        .icon(IconName::Settings2)
                        .tooltip(t.trg_edit_tooltip)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.begin_edit_trigger(&trg_id_edit, window, cx);
                        })),
                )
                .child(
                    Button::new(("trg-del", id_prefix * 1000 + idx))
                        .xsmall()
                        .ghost()
                        .icon(IconName::Close)
                        .tooltip(t.trg_delete_tooltip)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.delete_auto_trigger(&trg_id_del, window, cx);
                        })),
                ),
        );

        let card = v_flex()
            .id(("trg-card", id_prefix * 1000 + idx))
            .w_full()
            .p_1p5()
            .gap_0p5()
            .rounded(px(6.))
            .bg(theme.background)
            .border_1()
            .border_color(card_border)
            .hover(move |s| s.border_color(hover_border))
            .child(header_row)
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
                    .child(pattern_preview),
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
                    .text_color(match trig.action {
                        TriggerAction::Reply => theme.primary,
                        TriggerAction::Alert => theme.info,
                        TriggerAction::StopAndAlert => theme.warning,
                    })
                    .child(action_summary),
            );

        cards = cards.child(card);
    }

    v_flex()
        .flex_1()
        .w_full()
        .min_h_0()
        .child(controls_bar)
        .child(
            div()
                .id(("trg-scroll-list", id_prefix))
                .flex_1()
                .w_full()
                .min_h_0()
                .overflow_y_scroll()
                .child(cards),
        )
        .into_any_element()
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

fn sequence_preview(seq: &crate::core::config::CommandSequence) -> SharedString {
    let mut parts = Vec::with_capacity(3);
    for step in seq.steps.iter().take(2) {
        let first = step.payload.lines().next().unwrap_or("").trim();
        parts.push(first.to_owned());
    }
    let mut joined = parts.join(" → ");
    if seq.steps.len() > 2 {
        joined.push_str(" → …");
    }
    SharedString::from(joined)
}

fn format_duration_ms(ms: u64) -> String {
    if ms >= 1000 && ms.is_multiple_of(1000) {
        format!("{}s", ms / 1000)
    } else if ms >= 1000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else {
        format!("{ms}ms")
    }
}
