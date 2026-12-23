use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, select::SelectItem};
use gpui_kit::{
    AnyElement, App, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Pixels,
    Point, SharedString, Styled as _, WeakEntity, Window, div, px,
};

use crate::core::serial::PortDescriptor;
use crate::ui::i18n;
use crate::ui::port_catalog;

use super::SessionPanel;

/// Selectable dropdown item rendering both the OS port name (`COM4`) and its friendly
/// hardware description (`USB-Enhanced-SERIAL-A CH344`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortSelectItem(pub PortDescriptor);

impl SelectItem for PortSelectItem {
    type Value = PortDescriptor;

    fn title(&self) -> SharedString {
        self.0.display_title.clone()
    }

    fn display_title(&self) -> Option<AnyElement> {
        if self.0.friendly_name.is_empty() {
            return None;
        }
        Some(
            h_flex()
                .w_full()
                .min_w_0()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .min_w_0()
                        .flex_shrink(1.)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .child(self.0.friendly_name.clone()),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .child(format!("({})", self.0.port_name)),
                )
                .into_any_element(),
        )
    }

    fn render(&self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let in_use = port_catalog::is_port_in_use(&self.0.port_name, cx);
        let t = i18n::t(cx);
        let text_color = if in_use {
            theme.muted_foreground
        } else {
            theme.foreground
        };

        let label = if self.0.friendly_name.is_empty() {
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .truncate()
                .text_xs()
                .text_color(text_color)
                .child(self.0.port_name.clone())
                .into_any_element()
        } else {
            h_flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap_1()
                .text_xs()
                .text_color(text_color)
                .child(
                    div()
                        .min_w_0()
                        .flex_shrink(1.)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .child(self.0.friendly_name.clone()),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .child(format!("({})", self.0.port_name)),
                )
                .into_any_element()
        };

        let mut row = h_flex()
            .w_full()
            .gap_2()
            .items_center()
            .overflow_hidden()
            .child(label);

        if in_use {
            row = row.child(
                div()
                    .flex_shrink_0()
                    .px_1()
                    .rounded(px(3.))
                    .bg(theme.warning.opacity(0.18))
                    .text_xs()
                    .text_color(theme.warning)
                    .child(t.port_in_use_badge),
            );
        }

        row.into_any_element()
    }

    fn value(&self) -> &Self::Value {
        &self.0
    }
}

/// Value emitted when confirming an item in the baud rate selector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BaudSelectValue {
    Rate(SharedString),
    AddCustom,
}

/// Selectable dropdown item for the baud rate selector: either a numeric baud rate
/// (with in-place right-click deletion for user-added custom rates so the dropdown stays
/// open cleanly) or the bottom action item to add a custom baud rate.
#[derive(Clone)]
pub enum BaudSelectItem {
    Rate {
        value: BaudSelectValue,
        is_custom: bool,
        pending_delete: bool,
        panel: Option<WeakEntity<SessionPanel>>,
    },
    AddCustom(BaudSelectValue),
}

impl BaudSelectItem {
    pub(super) fn rate(
        label: SharedString,
        is_custom: bool,
        pending_delete: bool,
        panel: Option<WeakEntity<SessionPanel>>,
    ) -> Self {
        Self::Rate {
            value: BaudSelectValue::Rate(label),
            is_custom,
            pending_delete,
            panel,
        }
    }

    pub(super) fn add_custom() -> Self {
        Self::AddCustom(BaudSelectValue::AddCustom)
    }
}

impl SelectItem for BaudSelectItem {
    type Value = BaudSelectValue;

    fn title(&self) -> SharedString {
        match self {
            Self::Rate {
                value: BaudSelectValue::Rate(baud),
                ..
            } => baud.clone(),
            Self::Rate { .. } | Self::AddCustom(_) => SharedString::new_static("Custom…"),
        }
    }

    fn render(&self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        match self {
            Self::Rate {
                value: BaudSelectValue::Rate(baud),
                is_custom,
                pending_delete,
                panel,
            } => {
                if *is_custom && *pending_delete {
                    let theme = cx.theme();
                    let t = i18n::t(cx);
                    let danger = theme.danger;
                    let mut row = h_flex()
                        .w_full()
                        .min_w(px(100.))
                        .gap_1()
                        .items_center()
                        .text_xs()
                        .text_color(danger)
                        .whitespace_nowrap()
                        .cursor_pointer()
                        .child(Icon::new(IconName::CircleX).xsmall().text_color(danger))
                        .child(format!("{} {}", t.baud_delete_short, baud));
                    if let Some(weak) = panel.clone() {
                        let rate_del = baud.clone();
                        let weak_del = weak.clone();
                        let rate_cancel = baud.clone();
                        row = row
                            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                cx.stop_propagation();
                                let rate = rate_del.clone();
                                let weak = weak_del.clone();
                                window.defer(cx, move |window, cx| {
                                    let _ = weak.update(cx, |this, cx| {
                                        this.delete_custom_baud_rate(
                                            rate.as_ref(),
                                            true,
                                            window,
                                            cx,
                                        );
                                    });
                                });
                            })
                            .on_mouse_up(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                                cx.stop_propagation();
                                let rate = rate_cancel.clone();
                                let weak = weak.clone();
                                window.defer(cx, move |window, cx| {
                                    let _ = weak.update(cx, |this, cx| {
                                        this.toggle_pending_baud_delete(rate, window, cx);
                                    });
                                });
                            });
                    }
                    return row.into_any_element();
                }

                let mut row = div()
                    .w_full()
                    .min_w(px(100.))
                    .text_xs()
                    .whitespace_nowrap()
                    .child(baud.clone());
                if *is_custom
                    && let Some(weak) = panel.clone()
                {
                    let rate = baud.clone();
                    row = row.on_mouse_down(MouseButton::Right, move |_, window, cx| {
                        cx.stop_propagation();
                        let rate = rate.clone();
                        let weak = weak.clone();
                        window.defer(cx, move |window, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.toggle_pending_baud_delete(rate, window, cx);
                            });
                        });
                    });
                }
                row.into_any_element()
            }
            Self::Rate { .. } | Self::AddCustom(_) => {
                let theme = cx.theme();
                let t = i18n::t(cx);
                h_flex()
                    .w_full()
                    .gap_1()
                    .items_center()
                    .text_xs()
                    .text_color(theme.primary)
                    .whitespace_nowrap()
                    .child(Icon::new(IconName::Plus).xsmall())
                    .child(t.baud_add_custom)
                    .into_any_element()
            }
        }
    }

    fn value(&self) -> &Self::Value {
        match self {
            Self::Rate { value, .. } | Self::AddCustom(value) => value,
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct BaudDeleteMenu {
    pub(super) baud: SharedString,
    pub(super) position: Point<Pixels>,
}
