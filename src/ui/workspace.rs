use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::base::ResizeHandleContext;
use gpui_kit::component::{
    ActiveTheme as _, IconName, Selectable as _, Sizable as _, StyledExt as _, Theme, ThemeMode,
    TitleBar,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    dock::{
        AnyDrag, BasePanelView, ClosePanel, DockArea, DockAreaRenderer, DockContext, DockLayout,
        DockPlacement, DockSkin, DragPanel, DropIndicator, InsertTarget, NodeId, PaneNode,
        PaneRef, PanelHandle, PanelId, PanelState, PanelStyle, TabGroupContext, TabGroupRenderer,
        ToggleZoom, panel_handle,
    },
    h_flex,
    input::Input,
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    tab::{Tab, TabBar},
    v_flex,
};
use gpui_kit::{
    Anchor, AnyElement, AnyView, App, AppContext as _, Axis, Context, Div, Empty, Entity, Image,
    ImageFormat, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, ParentElement as _,
    Pixels, Render, ScrollHandle, SharedString, Stateful, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, div, img, prelude::FluentBuilder as _, px, rems, size,
};

const APP_ICON_PNG: &[u8] = include_bytes!("../../assets/baud-64.png");

use crate::ui::i18n;
use crate::ui::session_panel::{SessionPanel, SessionPreset};

type NewTabCallback = Rc<dyn Fn(NodeId, &mut Window, &mut App)>;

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

/// Returns the first tab group node in `node` along with its currently active panel ID.
fn first_tab_group_info(node: &PaneNode) -> Option<(NodeId, Option<PanelId>)> {
    match node.kind() {
        PaneRef::Tabs { panels, active_ix } => Some((node.id(), panels.get(active_ix).copied())),
        PaneRef::Split { children, .. } => children.iter().find_map(first_tab_group_info),
    }
}

/// Compact drag preview shown while dragging a session tab to reorder or split panes.
struct BaudDragTabPreview {
    panel: Arc<dyn BasePanelView>,
}

impl Render for BaudDragTabPreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let label = match PanelHandle::of(&self.panel) {
            Some(handle) => match handle.tab_name(cx) {
                Some(name) => name.into_any_element(),
                None => handle.title(window, cx),
            },
            None => SharedString::from(self.panel.panel_name(cx)).into_any_element(),
        };
        let theme = cx.theme();

        div()
            .id("baud-drag-tab-preview")
            .cursor_grab()
            .py_1()
            .px_3()
            .w_24()
            .overflow_hidden()
            .whitespace_nowrap()
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius)
            .text_color(theme.tab_foreground)
            .bg(theme.tab_active)
            .opacity(0.8)
            .child(label)
    }
}

/// Thin [`DockAreaRenderer`] wrapper delegating all dock chrome to [`DockSkin`] while adding a
/// per-pane `+` New Tab button directly beside each tab group's tabs.
struct BaudDockRenderer {
    inner: Rc<DockSkin>,
    on_new_tab: NewTabCallback,
}

impl DockAreaRenderer for BaudDockRenderer {
    fn frame(&self, window: &mut Window, cx: &mut App) -> Stateful<Div> {
        self.inner.frame(window, cx)
    }

    fn split_frame(&self, node: NodeId, axis: Axis, window: &mut Window, cx: &mut App) -> Stateful<Div> {
        self.inner.split_frame(node, axis, window, cx)
    }

    fn center_frame(&self, window: &mut Window, cx: &mut App) -> Stateful<Div> {
        self.inner.center_frame(window, cx)
    }

    fn render_split_handle(
        &self,
        handle: &ResizeHandleContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.inner.render_split_handle(handle, window, cx)
    }

    fn closed_dock_extent(&self, placement: DockPlacement) -> Pixels {
        self.inner.closed_dock_extent(placement)
    }

    fn render_dock(
        &self,
        dock: &DockContext,
        content: AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        self.inner.render_dock(dock, content, window, cx)
    }

    fn build_placeholder(
        &self,
        state: &PanelState,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Arc<dyn BasePanelView>> {
        self.inner.build_placeholder(state, window, cx)
    }

    fn tab_group_renderer(&self) -> Rc<dyn TabGroupRenderer> {
        Rc::new(BaudTabGroupRenderer {
            inner: self.inner.tab_group_renderer(),
            on_new_tab: self.on_new_tab.clone(),
            scroll_handle: ScrollHandle::new(),
            last_active_ix: Cell::new(None),
        })
    }
}

/// Per-pane [`TabGroupRenderer`] that delegates frame/content/drop visuals to [`DockSkin`] and
/// renders a compact `+` button immediately after the tabs so every split pane can spawn new tabs.
struct BaudTabGroupRenderer {
    inner: Rc<dyn TabGroupRenderer>,
    on_new_tab: NewTabCallback,
    scroll_handle: ScrollHandle,
    last_active_ix: Cell<Option<usize>>,
}

impl TabGroupRenderer for BaudTabGroupRenderer {
    fn frame(&self, group: &TabGroupContext, window: &mut Window, cx: &mut App) -> Stateful<Div> {
        self.inner.frame(group, window, cx)
    }

    fn content_frame(
        &self,
        group: &TabGroupContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Stateful<Div> {
        self.inner.content_frame(group, window, cx)
    }

    fn render_active_panel(
        &self,
        panel: AnyView,
        group: &TabGroupContext,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        self.inner.render_active_panel(panel, group, window, cx)
    }

    fn render_drop_indicator(
        &self,
        indicator: DropIndicator,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.inner.render_drop_indicator(indicator, window, cx)
    }

    fn render_empty(
        &self,
        group: &TabGroupContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.inner.render_empty(group, window, cx)
    }

    fn render_tab_bar(
        &self,
        group: &TabGroupContext,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let visible: Vec<usize> = group
            .panels()
            .iter()
            .enumerate()
            .filter(|(_, panel)| panel.visible(cx))
            .map(|(ix, _)| ix)
            .collect();
        if visible.is_empty() {
            return Empty.into_any_element();
        }

        let t = i18n::t(cx);
        let droppable = group.is_droppable();
        let draggable = group.is_draggable();
        let tabs_count = group.panels().len();
        let active_ix = group.active_ix();
        let displayed = group.active_panel().map(|panel| panel.panel_id(cx));
        let displayed_ix = displayed.and_then(|displayed| {
            group
                .panels()
                .iter()
                .position(|panel| panel.panel_id(cx) == displayed)
        });

        if self.last_active_ix.replace(Some(active_ix)) != Some(active_ix)
            && let Some(visible_ix) = visible.iter().position(|ix| *ix == active_ix)
        {
            self.scroll_handle.scroll_to_item(visible_ix);
        }

        let tab_btn_variant = ButtonCustomVariant::new(cx)
            .foreground(cx.theme().secondary_foreground)
            .hover(cx.theme().secondary_hover)
            .active(cx.theme().secondary_active);

        let zoomed = group.is_zoomed();
        let closable = group.is_closable();
        let active_panel = group.active_panel();
        let active_handle = active_panel.and_then(PanelHandle::of);
        let zoom_control = active_panel
            .filter(|panel| panel.zoomable(cx))
            .and_then(PanelHandle::of)
            .and_then(|handle| handle.zoom_control(cx));
        let toolbar_zoom = zoom_control.is_some_and(|control| control.toolbar_visible());
        let menu_zoom = zoom_control.is_some_and(|control| control.menu_visible());
        let has_menu = closable || menu_zoom;
        let show_zoom_btn = zoomed || toolbar_zoom;
        let has_right_controls = show_zoom_btn || has_menu;

        let new_tab_btn = Button::new(("new-tab-btn", group.node().as_u64()))
            .icon(IconName::Plus)
            .xsmall()
            .custom(tab_btn_variant)
            .tab_stop(false)
            .tooltip(t.new_tab_tooltip)
            .on_click({
                let on_new_tab = self.on_new_tab.clone();
                let node = group.node();
                move |_, window, cx| {
                    cx.stop_propagation();
                    on_new_tab(node, window, cx);
                }
            });

        let right_suffix = if has_right_controls {
            let panel_for_menu = active_handle.map(|handle| handle.panel());
            h_flex()
                .items_center()
                .top_0()
                .border_l_1()
                .border_b_1()
                .h_full()
                .border_color(cx.theme().border)
                .bg(cx.theme().tab_bar)
                .px_2()
                .gap_1()
                .when(show_zoom_btn, |this| {
                    let (id, icon, tooltip) = if zoomed {
                        ("zoom-out", IconName::Minimize, t.dock_zoom_out)
                    } else {
                        ("zoom-in", IconName::Maximize, t.dock_zoom_in)
                    };
                    this.child(
                        Button::new(id)
                            .icon(icon)
                            .xsmall()
                            .ghost()
                            .tab_stop(false)
                            .tooltip(tooltip)
                            .selected(zoomed)
                            .on_click({
                                let group = group.clone();
                                move |_, window, cx| group.toggle_zoom(window, cx)
                            }),
                    )
                })
                .when(has_menu, |this| {
                    let zoom_label = if zoomed {
                        t.dock_zoom_out
                    } else {
                        t.dock_zoom_in
                    };
                    let close_label = t.dock_close_tab;
                    this.child(
                        Button::new("menu")
                            .icon(IconName::Ellipsis)
                            .xsmall()
                            .ghost()
                            .tab_stop(false)
                            .dropdown_menu(move |menu: PopupMenu, window, cx| {
                                menu.when_some(panel_for_menu.as_ref(), |menu, panel| {
                                    panel.dropdown_menu(menu, window, cx)
                                })
                                .when(menu_zoom, |menu| {
                                    menu.menu(zoom_label, Box::new(ToggleZoom))
                                })
                                .when(closable, |menu| {
                                    menu.when(menu_zoom, |menu| menu.separator())
                                        .menu(close_label, Box::new(ClosePanel))
                                })
                            })
                            .anchor(Anchor::TopRight),
                    )
                })
                .into_any_element()
        } else {
            // Keep a zero-width suffix so `TabBar` always mounts `last_empty_space`
            // (which hosts the `+` New Tab button right beside the last tab).
            div().into_any_element()
        };

        let visible_for_menu = visible.clone();
        let group_for_menu = group.clone();
        let last_active_for_menu = self.last_active_ix.clone();

        TabBar::new("tab-bar")
            .track_scroll(&self.scroll_handle)
            .context_menu(move |tab_ix, mut menu: PopupMenu, _window, cx| {
                let Some(&panel_ix) = visible_for_menu.get(tab_ix) else {
                    return menu;
                };
                let Some(panel) = group_for_menu.panels().get(panel_ix) else {
                    return menu;
                };
                let t = i18n::t(cx);
                let panel_id = panel.panel_id(cx);
                let is_closable = group_for_menu.is_panel_closable(panel_id, cx);

                if let Ok(session) = panel.view().downcast::<SessionPanel>() {
                    let has_note = session.read(cx).has_tab_note();
                    let session_edit = session.clone();
                    let group_edit = group_for_menu.clone();
                    let last_active_edit = last_active_for_menu.clone();
                    menu = menu.item(PopupMenuItem::new(t.tab_edit_note).on_click(
                        move |_, window, cx| {
                            last_active_edit.set(Some(panel_ix));
                            group_edit.select_tab(panel_ix, window, cx);
                            session_edit.update(cx, |s, cx| {
                                s.begin_tab_note_edit(window, cx);
                            });
                        },
                    ));
                    if has_note {
                        let session_clear = session.clone();
                        menu = menu.item(PopupMenuItem::new(t.tab_clear_note).on_click(
                            move |_, window, cx| {
                                session_clear.update(cx, |s, cx| {
                                    s.clear_tab_note(window, cx);
                                });
                            },
                        ));
                    }
                    if is_closable {
                        menu = menu.separator();
                    }
                }

                if is_closable {
                    let group_close = group_for_menu.clone();
                    menu = menu.item(PopupMenuItem::new(t.dock_close_tab).on_click(
                        move |_, window, cx| {
                            group_close.close(panel_id, window, cx);
                        },
                    ));
                }

                menu
            })
            .children(
                visible
                    .into_iter()
                    .map(|ix| {
                        let panel = &group.panels()[ix];
                        let handle = PanelHandle::of(panel);
                        let session_entity = panel.view().downcast::<SessionPanel>().ok();
                        let editing_note = session_entity
                            .as_ref()
                            .is_some_and(|s| s.read(cx).is_editing_tab_note());
                        let drag = (!editing_note && draggable)
                            .then(|| group.drag_panel(ix, cx))
                            .flatten();
                        let title_el = if let Some(session) =
                            session_entity.as_ref().filter(|_| editing_note)
                        {
                            let note_input = session.read(cx).tab_note_input();
                            let session_esc = session.clone();
                            div()
                                .w(px(136.))
                                .my_0p5()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .capture_key_down(move |event: &KeyDownEvent, window, cx| {
                                    if event.keystroke.key == "escape" {
                                        cx.stop_propagation();
                                        session_esc.update(cx, |s, cx| {
                                            s.cancel_tab_note_edit(window, cx);
                                        });
                                    }
                                })
                                .child(Input::new(&note_input).xsmall())
                                .into_any_element()
                        } else {
                            match handle.and_then(|handle| handle.tab_name(cx)) {
                                Some(tab_name) => tab_name.into_any_element(),
                                None => match handle {
                                    Some(handle) => handle.title(window, cx),
                                    None => {
                                        SharedString::from(panel.panel_name(cx)).into_any_element()
                                    }
                                },
                            }
                        };

                        Tab::new()
                            .child(title_el)
                            .when(
                                !editing_note && group.is_panel_closable(panel.panel_id(cx), cx),
                                |this| {
                                    this.suffix(
                                        Button::new(("close-tab", ix))
                                            .icon(IconName::Close)
                                            .xsmall()
                                            .custom(tab_btn_variant)
                                            .ml(-px(8.))
                                            .mr(rems(0.5))
                                            .tab_stop(false)
                                            .on_click({
                                                let group = group.clone();
                                                let panel_id = panel.panel_id(cx);
                                                move |_, window, cx| {
                                                    cx.stop_propagation();
                                                    group.close(panel_id, window, cx);
                                                }
                                            }),
                                    )
                                },
                            )
                            .selected(Some(ix) == displayed_ix)
                            .on_click({
                                let group = group.clone();
                                let last_active_ix = self.last_active_ix.clone();
                                move |_, window, cx| {
                                    last_active_ix.set(Some(ix));
                                    group.select_tab(ix, window, cx);
                                }
                            })
                            .when_some(drag, |this, drag| {
                                this.on_drag(drag, {
                                    let panel = panel.clone();
                                    move |drag, offset, _, cx| {
                                        cx.stop_propagation();
                                        drag.set_drag_offset(offset);
                                        drag.set_preview_size(size(px(120.), px(28.)));
                                        cx.new(|_| BaudDragTabPreview {
                                            panel: panel.clone(),
                                        })
                                    }
                                })
                            })
                            .when(droppable, |this| {
                                this.drag_over::<DragPanel>(|this, _, _, cx| {
                                    this.rounded_l_none()
                                        .border_l_2()
                                        .border_r_0()
                                        .border_color(cx.theme().drag_border)
                                })
                                .on_drop({
                                    let group = group.clone();
                                    move |drag: &DragPanel, window, cx| {
                                        group.drop_panel(drag.clone(), Some(ix), true, window, cx);
                                    }
                                })
                                .drag_over::<AnyDrag>(|this, _, _, cx| {
                                    this.rounded_l_none()
                                        .border_l_2()
                                        .border_r_0()
                                        .border_color(cx.theme().drag_border)
                                })
                                .on_drop({
                                    let group = group.clone();
                                    move |item: &AnyDrag, window, cx| {
                                        group.drop_item(item.clone(), None, window, cx);
                                    }
                                })
                            })
                    })
                    .collect::<Vec<_>>(),
            )
            .last_empty_space(
                h_flex()
                    .id("tab-bar-empty-space")
                    .h_full()
                    .flex_grow_1()
                    .min_w_16()
                    .items_center()
                    .pl_1()
                    .child(new_tab_btn)
                    .when(droppable, |this| {
                        this.drag_over::<DragPanel>(|this, _, _, cx| {
                            this.bg(cx.theme().drop_target)
                        })
                        .on_drop({
                            let group = group.clone();
                            let node = group.node();
                            move |drag: &DragPanel, window, cx| {
                                let ix = (drag.source() == node).then(|| tabs_count - 1);
                                group.drop_panel(drag.clone(), ix, false, window, cx);
                            }
                        })
                        .drag_over::<AnyDrag>(|this, _, _, cx| this.bg(cx.theme().drop_target))
                        .on_drop({
                            let group = group.clone();
                            move |item: &AnyDrag, window, cx| {
                                group.drop_item(item.clone(), None, window, cx);
                            }
                        })
                    }),
            )
            .suffix(right_suffix)
            .into_any_element()
    }
}

impl BaudWorkspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let workspace_weak = cx.weak_entity();
        let mut dock_skin = None;
        let dock_area = cx.new(|cx| {
            let skin = DockSkin::new(cx);
            dock_skin = Some(skin.clone());
            let renderer = Rc::new(BaudDockRenderer {
                inner: skin,
                on_new_tab: Rc::new(move |node, window, cx| {
                    _ = workspace_weak.update(cx, |this, cx| {
                        this.add_session_tab_in(node, window, cx);
                    });
                }),
            });
            DockArea::new("baud-main-dock", Some(1), window, cx).with_renderer(renderer)
        });
        let dock_skin = dock_skin.expect("DockSkin::new ran inside DockArea constructor");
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

    /// Add a new serial session tab directly into `target_node` (the tab group whose `+` button
    /// was clicked), preserving the active tab of every other split pane.
    fn add_session_tab_in(
        &self,
        target_node: NodeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let has_split_panes = Arc::clone(&self.has_split_panes);
        let panel =
            cx.new(|cx| SessionPanel::new(SessionPreset::DEFAULT, has_split_panes, window, cx));
        let handle = panel_handle(panel);
        let new_panel_id = handle.panel_id(cx);

        self.dock_area.update(cx, |area, cx| {
            let first_group = area
                .layout(DockPlacement::Center)
                .and_then(|tree| first_tab_group_info(tree.root()));
            area.add_panel_view(handle, DockPlacement::Center, None, window, cx);
            if let Some((first_node, prev_active)) = first_group
                && first_node != target_node
            {
                area.move_panel(
                    new_panel_id,
                    InsertTarget::Tabs {
                        node: target_node,
                        ix: None,
                        activate: true,
                    },
                    window,
                    cx,
                );
                if let Some(prev_active) = prev_active {
                    area.select_panel(prev_active, window, cx);
                }
                area.select_panel(new_panel_id, window, cx);
            }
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
        let t = i18n::t(cx);
        let lang = i18n::lang(cx);

        let left = h_flex()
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

        TitleBar::new()
            .child(left)
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .pr_2()
                    // Stop Left-MouseDown propagation inside Windows `HTCAPTION` drag area
                    // so `DefWindowProcW(WM_NCLBUTTONDOWN)` does not swallow button clicks.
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
