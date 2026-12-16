use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _, StyledExt as _, Theme, ThemeMode, TitleBar,
    button::{Button, ButtonVariants as _},
    dock::{DockArea, DockLayout, DockPlacement, DockSkin, PaneRef, PanelStyle, panel_handle},
    h_flex, v_flex,
};
use gpui_kit::{
    AppContext as _, Context, Entity, Image, ImageFormat, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Render, Styled as _, Subscription, Window, div, img, px,
};

const APP_ICON_PNG: &[u8] = include_bytes!("../../assets/baud-64.png");

use crate::ui::i18n;
use crate::ui::session_panel::{SessionPanel, SessionPreset};

/// Main Baud workbench shell hosting a multi-tab / split-pane [`DockArea`].
pub struct BaudWorkspace {
    dock_area: Entity<DockArea>,
    _dock_skin: Rc<DockSkin>,
    app_icon: Arc<Image>,
    has_split_panes: Arc<AtomicBool>,
    _subscriptions: Vec<Subscription>,
}

/// Returns `true` when the center dock layout is split into multiple panes.
fn dock_has_split_panes(area: &DockArea) -> bool {
    area.layout(DockPlacement::Center)
        .is_some_and(|tree| matches!(tree.root().kind(), PaneRef::Split { children, .. } if children.len() > 1))
}

impl BaudWorkspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (dock_area, dock_skin) = DockSkin::dock_area("baud-main-dock", Some(1), window, cx);
        dock_skin.set_panel_style(PanelStyle::TabBar, cx);
        dock_skin.set_close_button_visible(true, cx);

        let has_split_panes = Arc::new(AtomicBool::new(false));
        let primary = cx.new(|cx| {
            SessionPanel::new(
                SessionPreset::DEFAULT,
                Arc::clone(&has_split_panes),
                window,
                cx,
            )
        });
        dock_area.update(cx, |area, cx| {
            let layout = DockLayout::tabs().panel_view(panel_handle(primary), cx);
            area.set_center(layout, window, cx);
        });

        let mut subscriptions = Vec::new();
        subscriptions.push(cx.observe_in(
            &dock_area,
            window,
            |this, area, window, cx| {
                // Keep split-pane state synced without re-entering DockArea during zoomable().
                // If splits collapse back to a single pane while zoomed, exit zoom automatically
                // so the workbench never stays stuck in a no-op zoomed state.
                let (is_split, is_zoomed) = {
                    let read = area.read(cx);
                    (dock_has_split_panes(read), read.is_zoomed())
                };
                this.has_split_panes.store(is_split, Ordering::Relaxed);
                if is_zoomed && !is_split {
                    area.update(cx, |area, cx| area.set_zoomed_out(window, cx));
                }
                cx.notify();
            },
        ));

        Self {
            dock_area,
            _dock_skin: dock_skin,
            app_icon: Arc::new(Image::from_bytes(ImageFormat::Png, APP_ICON_PNG.to_vec())),
            has_split_panes,
            _subscriptions: subscriptions,
        }
    }

    /// Add a new serial session tab to the active center dock (disabled while a split pane is zoomed).
    fn add_session_tab(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dock_area.read(cx).is_zoomed() {
            return;
        }
        let has_split_panes = Arc::clone(&self.has_split_panes);
        let panel =
            cx.new(|cx| SessionPanel::new(SessionPreset::DEFAULT, has_split_panes, window, cx));
        self.dock_area.update(cx, |area, cx| {
            area.add_panel_view(panel_handle(panel), DockPlacement::Center, None, window, cx);
        });
    }

    fn toggle_language(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        i18n::toggle(cx);
        cx.notify();
    }

    fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next_mode = if cx.theme().is_dark() {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        };
        Theme::change(next_mode, Some(window), cx);
        cx.notify();
    }

    fn render_workbench_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let is_dark = theme.is_dark();
        let is_zoomed = self.dock_area.read(cx).is_zoomed();
        let t = i18n::t(cx);
        let lang = i18n::lang(cx);

        let mut left = h_flex()
            .gap_2()
            .items_center()
            .child(img(self.app_icon.clone()).size(px(18.)))
            .child(
                div()
                    .text_sm()
                    .font_semibold()
                    .text_color(theme.foreground)
                    .pr_2()
                    .child("Baud"),
            );

        if !is_zoomed {
            left = left.child(
                // Stop Left-MouseDown propagation inside Windows `HTCAPTION` drag area
                // so `DefWindowProcW(WM_NCLBUTTONDOWN)` does not swallow button clicks.
                h_flex()
                    .items_center()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        Button::new("baud-new-tab-btn")
                            .xsmall()
                            .primary()
                            .icon(IconName::Plus)
                            .label(t.new_tab)
                            .tooltip(t.new_tab_tooltip)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.add_session_tab(window, cx);
                            })),
                    ),
            );
        }

        TitleBar::new()
            .child(left)
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .pr_2()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        Button::new("baud-lang-btn")
                            .xsmall()
                            .ghost()
                            .icon(IconName::Globe)
                            .label(lang.toggle_button_label())
                            .tooltip(t.switch_lang_tooltip)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_language(window, cx);
                            })),
                    )
                    .child(
                        Button::new("baud-global-theme-btn")
                            .xsmall()
                            .ghost()
                            .icon(if is_dark {
                                IconName::Sun
                            } else {
                                IconName::Moon
                            })
                            .tooltip(if is_dark {
                                t.switch_to_light
                            } else {
                                t.switch_to_dark
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_theme(window, cx);
                            })),
                    ),
            )
    }
}

impl Render for BaudWorkspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();

        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(self.render_workbench_header(cx))
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .overflow_hidden()
                    .child(self.dock_area.clone()),
            )
    }
}
