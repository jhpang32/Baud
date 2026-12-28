use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui_kit::base::ResizeHandleContext;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, IndexPath, Selectable as _, Sizable as _, StyledExt as _,
    Theme, ThemeMode, TitleBar,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    dock::{
        AnyDrag, BasePanelView, DockArea, DockAreaRenderer, DockContext, DockEvent, DockLayout,
        DockPlacement, DockSkin, DragPanel, DropIndicator, InsertTarget, NodeId, PaneNode, PaneRef,
        PanelHandle, PanelId, PanelInfo, PanelState, PanelStyle, TabGroupContext, TabGroupRenderer,
        ToggleZoom, panel_handle,
    },
    h_flex,
    input::Input,
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    select::{SearchableVec, SelectEvent, SelectState},
    tab::{Tab, TabBar},
    v_flex,
};
use gpui_kit::{
    Anchor, AnyElement, AnyView, App, AppContext as _, Axis, Context, Div, Empty, Entity,
    ExternalPaths, FocusHandle, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton,
    ParentElement as _, PathPromptOptions, Pixels, Render, ScrollHandle, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, WindowBounds, black, div,
    prelude::FluentBuilder as _, px, rems, size,
};
#[cfg(not(target_os = "macos"))]
use gpui_kit::{Image, ImageFormat, img};

#[cfg(not(target_os = "macos"))]
const APP_ICON_PNG: &[u8] = include_bytes!("../../assets/baud-64.png");

use crate::core::config::{
    MAX_FONT_SIZE, MAX_LOG_ROTATE_MB, MIN_FONT_SIZE, SavedLanguage, SavedSplitAxis, SavedTabState,
    SavedTheme, SavedWindowBounds, SavedWindowMode, SavedWorkspaceNode,
};
use crate::core::highlight::ensure_highlights_dir_with_example;
use crate::core::log_store::LogStore;
use crate::core::session::default_log_dir;
use crate::core::updater::{
    self, CheckOutcome, InstallTarget, InstalledUpdate, ReleaseInfo, UpdateProgress,
};
use crate::ui::broadcast::{self, BROADCAST_ICON_SVG};
use crate::ui::fonts::{self, FontPickerKind, FontSelectItem};
use crate::ui::help_prefs_modal::{HelpPrefsTab, render_help_prefs_modal};
use crate::ui::session_panel::{
    SessionPanel, SessionPreset, launch_file_explorer, resolve_clean_abs_path,
    reveal_in_file_explorer,
};
use crate::ui::{config_store, i18n};

type NewTabCallback = Rc<dyn Fn(NodeId, &mut Window, &mut App)>;
type CloseTabCallback = Rc<dyn Fn(PanelId, &mut Window, &mut App)>;

/// Maximum number of `.log` files opened from a single drag-and-drop / file-picker batch.
const MAX_OPEN_LOG_FILES_PER_BATCH: usize = 8;

#[derive(Debug, Clone)]
enum PendingCloseConfirm {
    SingleTab {
        panel_id: PanelId,
        label: SharedString,
        is_transferring: bool,
    },
    Window {
        active_labels: Vec<SharedString>,
        any_transferring: bool,
        quit_app: bool,
        relaunch_target: Option<InstallTarget>,
    },
}

/// Live state of the background GitHub Releases self-updater shown in Preferences & TitleBar.
#[derive(Debug, Clone)]
pub(crate) enum UpdateUiState {
    Idle,
    Checking,
    UpToDate {
        checked_version: String,
    },
    Available(ReleaseInfo),
    Downloading {
        release: ReleaseInfo,
        downloaded: u64,
        total: Option<u64>,
    },
    Verifying {
        release: ReleaseInfo,
    },
    Installing {
        release: ReleaseInfo,
    },
    ReadyToRestart(InstalledUpdate),
    Error {
        message: String,
        release: Option<ReleaseInfo>,
        installed: Option<InstalledUpdate>,
    },
}

/// Lazily-initialized searchable font pickers for the Preferences modal.
pub(crate) struct FontSelectors {
    pub(crate) ui_font: Entity<SelectState<SearchableVec<FontSelectItem>>>,
    pub(crate) mono_font: Entity<SelectState<SearchableVec<FontSelectItem>>>,
    pub(crate) terminal_font: Entity<SelectState<SearchableVec<FontSelectItem>>>,
    synced_lang: i18n::Language,
    _subscriptions: Vec<Subscription>,
}

/// Main Baud workbench shell hosting a multi-tab / split-pane [`DockArea`].
pub struct BaudWorkspace {
    dock_area: Entity<DockArea>,
    _dock_skin: Rc<DockSkin>,
    #[cfg(not(target_os = "macos"))]
    app_icon: Arc<Image>,
    has_split_panes: Arc<AtomicBool>,
    last_active_node: Rc<Cell<Option<NodeId>>>,
    pending_close: Option<PendingCloseConfirm>,
    force_window_close: bool,
    close_confirm_focus: FocusHandle,
    help_prefs_tab: Option<HelpPrefsTab>,
    help_prefs_focus: FocusHandle,
    font_selectors: Option<FontSelectors>,
    update_state: UpdateUiState,
    update_cancel: Option<Arc<AtomicBool>>,
    open_log_error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

/// Snapshot of a single tab group in the center dock, used to resolve `Cmd/Ctrl+W` and `Cmd/Ctrl+T`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TabGroupSnapshot {
    node_id: u64,
    panel_count: usize,
    active_panel: Option<PanelId>,
    is_focused: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloseTabDecision {
    ClosePanel(PanelId),
    CloseWindow,
}

/// Resolve the active tab group node using consistent workspace priority:
/// zoomed pane -> focused pane -> last interacted pane -> first group.
fn select_active_group(
    groups: &[TabGroupSnapshot],
    zoomed_group_id: Option<u64>,
    last_active_node_id: Option<u64>,
) -> Option<&TabGroupSnapshot> {
    zoomed_group_id
        .and_then(|z| groups.iter().find(|g| g.node_id == z))
        .or_else(|| groups.iter().find(|g| g.is_focused))
        .or_else(|| {
            last_active_node_id.and_then(|last| groups.iter().find(|g| g.node_id == last))
        })
        .or_else(|| groups.first())
}

/// Decide whether closing the current tab should remove a single panel or close the window.
///
/// Mirrors standard desktop multi-tab apps: close the active tab while multiple tabs exist across
/// the workspace, and close the window once the last remaining tab is closed.
fn decide_close_tab(
    groups: &[TabGroupSnapshot],
    zoomed_group_id: Option<u64>,
    last_active_node_id: Option<u64>,
) -> CloseTabDecision {
    let total_panels: usize = groups.iter().map(|g| g.panel_count).sum();
    if total_panels <= 1 {
        return CloseTabDecision::CloseWindow;
    }

    let target = select_active_group(groups, zoomed_group_id, last_active_node_id)
        .and_then(|g| g.active_panel)
        .or_else(|| groups.iter().find_map(|g| g.active_panel));

    match target {
        Some(panel_id) => CloseTabDecision::ClosePanel(panel_id),
        None => CloseTabDecision::CloseWindow,
    }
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

/// Snapshot the live center-dock split/tab tree (including resolved measured split sizes and each
/// tab's selected port / view mode / drawer state) for persistence in `config.toml`.
fn snapshot_center_layout(area: &DockArea, cx: &App) -> Option<SavedWorkspaceNode> {
    let tree = area.layout(DockPlacement::Center)?;
    let dumped_center = area.dump(cx).center;
    snapshot_pane_node(area, tree.root(), Some(&dumped_center), cx)
        .and_then(SavedWorkspaceNode::sanitize)
}

fn snapshot_pane_node(
    area: &DockArea,
    node: &PaneNode,
    dumped: Option<&PanelState>,
    cx: &App,
) -> Option<SavedWorkspaceNode> {
    match node.kind() {
        PaneRef::Tabs { panels, active_ix } => {
            let mut tabs: Vec<SavedTabState> = Vec::with_capacity(panels.len());
            let mut saved_active_ix = 0usize;
            for (ix, &pid) in panels.iter().enumerate() {
                if let Some(session) = area
                    .panel(pid)
                    .and_then(|p| p.view().downcast::<SessionPanel>().ok())
                {
                    let panel = session.read(cx);
                    if !panel.is_read_only_viewer() {
                        if ix == active_ix {
                            saved_active_ix = tabs.len();
                        }
                        tabs.push(panel.export_tab_state(cx));
                    }
                }
            }
            if tabs.is_empty() {
                return None;
            }
            Some(SavedWorkspaceNode::Tabs {
                active_ix: saved_active_ix.min(tabs.len() - 1),
                tabs,
            })
        }
        PaneRef::Split {
            axis,
            children,
            sizes,
        } => {
            let dumped_split = dumped.and_then(|state| match &state.info {
                PanelInfo::Stack {
                    sizes: dumped_sizes,
                    ..
                } if state.children.len() == children.len() => {
                    Some((&state.children, dumped_sizes))
                }
                _ => None,
            });

            let mut saved_children = Vec::with_capacity(children.len());
            let mut saved_sizes = Vec::with_capacity(children.len());
            for (ix, child) in children.iter().enumerate() {
                let child_dump = dumped_split.and_then(|(kids, _)| kids.get(ix));
                if let Some(saved_child) = snapshot_pane_node(area, child, child_dump, cx) {
                    saved_children.push(saved_child);
                    let px_size = dumped_split
                        .and_then(|(_, ds)| ds.get(ix).copied())
                        .filter(|p| *p > px(0.))
                        .or_else(|| sizes.get(ix).copied().flatten().filter(|p| *p > px(0.)))
                        .map(|p| f32::from(p).round().max(0.0) as u32)
                        .unwrap_or(0);
                    saved_sizes.push(px_size);
                }
            }

            match saved_children.len() {
                0 => None,
                1 => saved_children.pop(),
                _ => Some(SavedWorkspaceNode::Split {
                    axis: match axis {
                        Axis::Horizontal => SavedSplitAxis::Horizontal,
                        Axis::Vertical => SavedSplitAxis::Vertical,
                    },
                    children: saved_children,
                    sizes: saved_sizes,
                }),
            }
        }
    }
}

/// Reconstruct a [`DockLayout`] from a persisted [`SavedWorkspaceNode`] tree, spawning fresh
/// disconnected [`SessionPanel`]s for each saved tab.
fn build_restored_layout(
    node: &SavedWorkspaceNode,
    has_split_panes: &Arc<AtomicBool>,
    window: &mut Window,
    cx: &mut App,
) -> DockLayout {
    match node {
        SavedWorkspaceNode::Tabs { tabs, active_ix } => {
            let mut layout = DockLayout::tabs();
            for tab in tabs {
                let split_flag = Arc::clone(has_split_panes);
                let panel = cx.new(|cx| {
                    SessionPanel::new_with_state(
                        SessionPreset::DEFAULT,
                        Some(tab),
                        split_flag,
                        window,
                        cx,
                    )
                });
                layout = layout.panel_view(panel_handle(panel), cx);
            }
            layout.active_index((*active_ix).min(tabs.len().saturating_sub(1)))
        }
        SavedWorkspaceNode::Split {
            axis,
            children,
            sizes,
        } => {
            let mut layout = match axis {
                SavedSplitAxis::Horizontal => DockLayout::h_split(),
                SavedSplitAxis::Vertical => DockLayout::v_split(),
            };
            let use_sizes =
                sizes.len() == children.len() && sizes.iter().all(|&size_px| size_px > 0);
            for (ix, child) in children.iter().enumerate() {
                let child_layout = build_restored_layout(child, has_split_panes, window, cx);
                let slot_size = use_sizes.then(|| px(sizes[ix] as f32));
                layout = layout.child(child_layout, slot_size);
            }
            layout
        }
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
    on_close_tab: CloseTabCallback,
    last_active_node: Rc<Cell<Option<NodeId>>>,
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
            on_close_tab: self.on_close_tab.clone(),
            last_active_node: self.last_active_node.clone(),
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
    on_close_tab: CloseTabCallback,
    last_active_node: Rc<Cell<Option<NodeId>>>,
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
                    let on_close_tab = self.on_close_tab.clone();
                    this.child(
                        Button::new("menu")
                            .icon(IconName::Ellipsis)
                            .xsmall()
                            .ghost()
                            .tab_stop(false)
                            .dropdown_menu(move |menu: PopupMenu, window, cx| {
                                let on_close_tab = on_close_tab.clone();
                                menu.when_some(panel_for_menu.as_ref(), |menu, panel| {
                                    panel.dropdown_menu(menu, window, cx)
                                })
                                .when(menu_zoom, |menu| {
                                    menu.menu(zoom_label, Box::new(ToggleZoom))
                                })
                                .when_some(displayed.filter(|_| closable), |menu, pid| {
                                    menu.when(menu_zoom, |menu| menu.separator()).item(
                                        PopupMenuItem::new(close_label).on_click(
                                            move |_, window, cx| {
                                                on_close_tab(pid, window, cx);
                                            },
                                        ),
                                    )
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
        let last_active_node_for_menu = self.last_active_node.clone();
        let on_close_for_menu = self.on_close_tab.clone();
        let on_close_for_btn = self.on_close_tab.clone();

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
                    let last_active_node_edit = last_active_node_for_menu.clone();
                    menu = menu.item(PopupMenuItem::new(t.tab_edit_note).on_click(
                        move |_, window, cx| {
                            last_active_edit.set(Some(panel_ix));
                            last_active_node_edit.set(Some(group_edit.node()));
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
                    let on_close = on_close_for_menu.clone();
                    menu = menu.item(PopupMenuItem::new(t.dock_close_tab).on_click(
                        move |_, window, cx| {
                            on_close(panel_id, window, cx);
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
                        let is_bcast_target = session_entity.as_ref().is_some_and(|s| {
                            let p = s.read(cx);
                            broadcast::is_panel_live_target(
                                p.panel_uid,
                                matches!(
                                    p.session.status(),
                                    crate::core::session::SessionStatus::Connected
                                ),
                                p.session.is_transferring(),
                                cx,
                            )
                        });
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
                            let base_el = match handle {
                                Some(handle) => handle.title(window, cx),
                                None => SharedString::from(panel.panel_name(cx)).into_any_element(),
                            };
                            if is_bcast_target {
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .child(
                                        Icon::default()
                                            .data(BROADCAST_ICON_SVG)
                                            .size(px(11.))
                                            .text_color(cx.theme().warning),
                                    )
                                    .child(base_el)
                                    .into_any_element()
                            } else {
                                base_el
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
                                                let on_close = on_close_for_btn.clone();
                                                let panel_id = panel.panel_id(cx);
                                                move |_, window, cx| {
                                                    cx.stop_propagation();
                                                    on_close(panel_id, window, cx);
                                                }
                                            }),
                                    )
                                },
                            )
                            .selected(Some(ix) == displayed_ix)
                            .on_click({
                                let group = group.clone();
                                let last_active_ix = self.last_active_ix.clone();
                                let last_active_node = self.last_active_node.clone();
                                move |_, window, cx| {
                                    last_active_ix.set(Some(ix));
                                    last_active_node.set(Some(group.node()));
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
        let workspace_close_tab_weak = cx.weak_entity();
        let workspace_should_close_weak = cx.weak_entity();
        let close_confirm_focus = cx.focus_handle();
        let help_prefs_focus = cx.focus_handle();
        let last_active_node = Rc::new(Cell::new(None));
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
                on_close_tab: Rc::new(move |panel_id, window, cx| {
                    _ = workspace_close_tab_weak.update(cx, |this, cx| {
                        this.request_close_panel(panel_id, window, cx);
                    });
                }),
                last_active_node: last_active_node.clone(),
            });
            DockArea::new("baud-main-dock", Some(1), window, cx).with_renderer(renderer)
        });
        let dock_skin = dock_skin.expect("DockSkin::new ran inside DockArea constructor");
        dock_skin.set_panel_style(PanelStyle::TabBar, cx);
        dock_skin.set_close_button_visible(true, cx);

        window.on_window_should_close(cx, move |window, cx| {
            let Some(ws) = workspace_should_close_weak.upgrade() else {
                return true;
            };
            ws.update(cx, |this, cx| this.handle_os_window_should_close(window, cx))
        });

        let has_split_panes = Arc::new(AtomicBool::new(false));
        let initial_layout = match config_store::workspace_layout(cx)
            .and_then(SavedWorkspaceNode::sanitize)
        {
            Some(saved_tree) => build_restored_layout(&saved_tree, &has_split_panes, window, cx),
            None => {
                let primary = cx.new(|cx| {
                    SessionPanel::new(
                        SessionPreset::DEFAULT,
                        Arc::clone(&has_split_panes),
                        window,
                        cx,
                    )
                });
                DockLayout::tabs().panel_view(panel_handle(primary), cx)
            }
        };
        dock_area.update(cx, |area, cx| {
            area.set_center(initial_layout, window, cx);
        });
        has_split_panes.store(dock_has_split_panes(dock_area.read(cx)), Ordering::Relaxed);

        // Capture true post-`Root::new` window theme font defaults and apply persisted font overrides.
        cx.defer_in(window, |_, _, cx| {
            fonts::init(cx);
        });

        let mut subscriptions = Vec::new();
        subscriptions.push(cx.observe_window_bounds(window, |_, window, cx| {
            let (mode, b) = match window.window_bounds() {
                WindowBounds::Windowed(b) => (SavedWindowMode::Windowed, b),
                WindowBounds::Maximized(b) => (SavedWindowMode::Maximized, b),
                WindowBounds::Fullscreen(b) => (SavedWindowMode::Fullscreen, b),
            };
            let prev = config_store::window_bounds(cx);
            if let Some(next) = SavedWindowBounds::from_raw(
                f32::from(b.origin.x).round() as i32,
                f32::from(b.origin.y).round() as i32,
                f32::from(b.size.width).round() as i32,
                f32::from(b.size.height).round() as i32,
                mode,
                prev,
            ) {
                config_store::update_window_bounds(cx, next);
            }
        }));
        subscriptions.push(cx.subscribe_in(
            &dock_area,
            window,
            |this, _area, event: &DockEvent, _window, cx| {
                if matches!(event, DockEvent::LayoutChanged) {
                    this.persist_workspace_layout(cx);
                }
            },
        ));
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

        if !cfg!(test) && config_store::read(cx).auto_check_updates {
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_secs(2))
                    .await;
                let _ = this.update(cx, |workspace, cx| {
                    workspace.start_update_check(true, cx);
                });
            })
            .detach();
        }

        Self {
            dock_area,
            _dock_skin: dock_skin,
            #[cfg(not(target_os = "macos"))]
            app_icon: Arc::new(Image::from_bytes(ImageFormat::Png, APP_ICON_PNG.to_vec())),
            has_split_panes,
            last_active_node,
            pending_close: None,
            force_window_close: false,
            close_confirm_focus,
            help_prefs_tab: None,
            help_prefs_focus,
            font_selectors: None,
            update_state: UpdateUiState::Idle,
            update_cancel: None,
            open_log_error: None,
            _subscriptions: subscriptions,
        }
    }

    pub(crate) fn update_state(&self) -> &UpdateUiState {
        &self.update_state
    }

    /// Open Preferences and trigger a manual update check (used by the macOS menu item).
    pub fn open_preferences_and_check_updates(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending_close.is_some() {
            return;
        }
        self.help_prefs_tab = Some(HelpPrefsTab::Preferences);
        self.ensure_font_selectors(window, cx);
        let focus = self.help_prefs_focus.clone();
        cx.defer_in(window, move |_, window, cx| {
            focus.focus(window, cx);
        });
        self.start_update_check(false, cx);
        cx.notify();
    }

    pub(crate) fn set_auto_check_updates(&mut self, enabled: bool, cx: &mut Context<Self>) {
        config_store::update(cx, |cfg| {
            cfg.auto_check_updates = enabled;
        });
        cx.notify();
    }

    /// Check GitHub Releases on a dedicated short-lived OS thread without blocking GPUI.
    pub(crate) fn start_update_check(&mut self, silent: bool, cx: &mut Context<Self>) {
        if matches!(
            self.update_state,
            UpdateUiState::Checking
                | UpdateUiState::Downloading { .. }
                | UpdateUiState::Verifying { .. }
                | UpdateUiState::Installing { .. }
                | UpdateUiState::ReadyToRestart(_)
        ) {
            return;
        }
        self.update_state = UpdateUiState::Checking;
        cx.notify();

        let (tx, rx) = async_channel::bounded(1);
        if let Err(err) = std::thread::Builder::new()
            .name("baud-update-check".to_owned())
            .spawn(move || {
                let _ = tx.send_blocking(updater::check_for_updates());
            })
        {
            self.update_state = if silent {
                UpdateUiState::Idle
            } else {
                UpdateUiState::Error {
                    message: format!("failed to spawn update check thread: {err}"),
                    release: None,
                    installed: None,
                }
            };
            cx.notify();
            return;
        }

        cx.spawn(async move |this, cx| {
            let received = rx.recv().await;
            let _ = this.update(cx, |workspace, cx| {
                match received {
                    Ok(Ok(CheckOutcome::UpdateAvailable(info))) => {
                        workspace.update_state = UpdateUiState::Available(info);
                    }
                    Ok(Ok(CheckOutcome::UpToDate { latest, .. })) => {
                        workspace.update_state = if silent {
                            UpdateUiState::Idle
                        } else {
                            UpdateUiState::UpToDate {
                                checked_version: latest,
                            }
                        };
                    }
                    Ok(Err(err)) => {
                        workspace.update_state = if silent {
                            UpdateUiState::Idle
                        } else {
                            UpdateUiState::Error {
                                message: format!("{err:#}"),
                                release: None,
                                installed: None,
                            }
                        };
                    }
                    Err(_) => {
                        workspace.update_state = if silent {
                            UpdateUiState::Idle
                        } else {
                            UpdateUiState::Error {
                                message: String::from("update check worker exited unexpectedly"),
                                release: None,
                                installed: None,
                            }
                        };
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Stream-download the matched release archive, verify SHA-256, and replace the binary in place.
    pub(crate) fn start_download_and_install(&mut self, cx: &mut Context<Self>) {
        let release = match &self.update_state {
            UpdateUiState::Available(info) => info.clone(),
            UpdateUiState::Error {
                release: Some(info),
                ..
            } => info.clone(),
            _ => return,
        };

        let cancel = Arc::new(AtomicBool::new(false));
        self.update_cancel = Some(Arc::clone(&cancel));
        self.update_state = UpdateUiState::Downloading {
            release: release.clone(),
            downloaded: 0,
            total: (release.asset_size > 0).then_some(release.asset_size),
        };
        cx.notify();

        enum WorkerMsg {
            Progress(UpdateProgress),
            Done(anyhow::Result<InstalledUpdate>),
        }

        let (tx, rx) = async_channel::unbounded();
        let release_for_thread = release.clone();
        let cancel_for_thread = Arc::clone(&cancel);
        if let Err(err) = std::thread::Builder::new()
            .name("baud-update-install".to_owned())
            .spawn(move || {
                let res = updater::download_and_install_update(
                    &release_for_thread,
                    &cancel_for_thread,
                    |prog| {
                        let _ = tx.send_blocking(WorkerMsg::Progress(prog));
                    },
                );
                let _ = tx.send_blocking(WorkerMsg::Done(res));
            })
        {
            self.update_cancel = None;
            self.update_state = UpdateUiState::Error {
                message: format!("failed to spawn update installer thread: {err}"),
                release: Some(release),
                installed: None,
            };
            cx.notify();
            return;
        }

        cx.spawn(async move |this, cx| {
            let mut saw_done = false;
            while let Ok(msg) = rx.recv().await {
                let keep_going = this
                    .update(cx, |workspace, cx| {
                        match msg {
                            WorkerMsg::Progress(UpdateProgress::Downloading {
                                downloaded,
                                total,
                            }) => {
                                workspace.update_state = UpdateUiState::Downloading {
                                    release: release.clone(),
                                    downloaded,
                                    total,
                                };
                                cx.notify();
                                true
                            }
                            WorkerMsg::Progress(UpdateProgress::Verifying) => {
                                workspace.update_state = UpdateUiState::Verifying {
                                    release: release.clone(),
                                };
                                cx.notify();
                                true
                            }
                            WorkerMsg::Progress(UpdateProgress::Installing) => {
                                workspace.update_state = UpdateUiState::Installing {
                                    release: release.clone(),
                                };
                                cx.notify();
                                true
                            }
                            WorkerMsg::Done(Ok(installed)) => {
                                saw_done = true;
                                workspace.update_cancel = None;
                                workspace.update_state = UpdateUiState::ReadyToRestart(installed);
                                cx.notify();
                                false
                            }
                            WorkerMsg::Done(Err(err)) => {
                                saw_done = true;
                                let was_cancelled = cancel.load(Ordering::Relaxed);
                                workspace.update_cancel = None;
                                workspace.update_state = if was_cancelled {
                                    UpdateUiState::Available(release.clone())
                                } else {
                                    UpdateUiState::Error {
                                        message: format!("{err:#}"),
                                        release: Some(release.clone()),
                                        installed: None,
                                    }
                                };
                                cx.notify();
                                false
                            }
                        }
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
            if !saw_done {
                let _ = this.update(cx, |workspace, cx| {
                    workspace.update_cancel = None;
                    workspace.update_state = UpdateUiState::Error {
                        message: String::from("update installer worker exited unexpectedly"),
                        release: Some(release.clone()),
                        installed: None,
                    };
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(crate) fn cancel_update_download(&mut self) {
        if let Some(cancel) = &self.update_cancel {
            cancel.store(true, Ordering::Relaxed);
        }
    }

    pub(crate) fn restart_for_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let installed = match &self.update_state {
            UpdateUiState::ReadyToRestart(installed) => installed.clone(),
            UpdateUiState::Error {
                installed: Some(installed),
                ..
            } => installed.clone(),
            _ => return,
        };
        let target = installed.target.clone();

        let mut active_labels = Vec::new();
        let mut any_transferring = false;
        for (_, session) in self.collect_center_session_panels(cx) {
            let panel = session.read(cx);
            if panel.is_capture_active() {
                active_labels.push(panel.display_tab_label(cx));
                if panel.is_transfer_active() {
                    any_transferring = true;
                }
            }
        }

        if !active_labels.is_empty() {
            self.help_prefs_tab = None;
            self.pending_close = Some(PendingCloseConfirm::Window {
                active_labels,
                any_transferring,
                quit_app: true,
                relaunch_target: Some(target),
            });
            let focus = self.close_confirm_focus.clone();
            cx.defer_in(window, move |_, window, cx| {
                focus.focus(window, cx);
            });
            cx.notify();
            return;
        }

        self.persist_workspace_layout(cx);
        config_store::flush_now(cx);
        if let Err(err) = updater::relaunch_installed_update(&target) {
            self.update_state = UpdateUiState::Error {
                message: format!("{err:#}"),
                release: None,
                installed: Some(installed),
            };
            self.help_prefs_tab = Some(HelpPrefsTab::Preferences);
            self.ensure_font_selectors(window, cx);
            let focus = self.help_prefs_focus.clone();
            cx.defer_in(window, move |_, window, cx| {
                focus.focus(window, cx);
            });
            cx.notify();
            return;
        }
        self.force_window_close = true;
        cx.quit();
    }

    pub(crate) fn open_update_release_page(&self) {
        let url = match &self.update_state {
            UpdateUiState::Available(info)
            | UpdateUiState::Downloading { release: info, .. }
            | UpdateUiState::Verifying { release: info }
            | UpdateUiState::Installing { release: info } => info.html_url.as_str(),
            UpdateUiState::Error {
                release: Some(info),
                ..
            } => info.html_url.as_str(),
            _ => updater::RELEASES_PAGE_URL,
        };
        let _ = updater::open_url_in_browser(url);
    }

    pub(crate) fn help_prefs_focus_handle(&self) -> &FocusHandle {
        &self.help_prefs_focus
    }

    pub(crate) fn focus_help_prefs_modal(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.help_prefs_focus.focus(window, cx);
    }

    pub(crate) fn font_selectors(&self) -> Option<&FontSelectors> {
        self.font_selectors.as_ref()
    }

    fn find_font_item_index(
        items: &[FontSelectItem],
        override_name: Option<&str>,
    ) -> IndexPath {
        let row = match override_name.map(str::trim).filter(|s| !s.is_empty()) {
            Some(wanted) => items
                .iter()
                .position(|it| {
                    it.value
                        .as_deref()
                        .is_some_and(|v| v.eq_ignore_ascii_case(wanted))
                })
                .unwrap_or(0),
            None => 0,
        };
        IndexPath::default().row(row)
    }

    fn ensure_font_selectors(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let lang = i18n::lang(cx);
        let zh = lang == i18n::Language::Zh;
        if let Some(existing) = &self.font_selectors {
            if existing.synced_lang != lang {
                self.refresh_font_selectors(window, cx);
            }
            return;
        }

        let sys_fonts = fonts::installed_system_fonts(cx);
        let cfg = config_store::read(cx);

        let ui_items = fonts::build_font_select_items(
            &sys_fonts,
            FontPickerKind::GlobalUi,
            cfg.ui_font_family.as_deref(),
            zh,
        );
        let mono_items = fonts::build_font_select_items(
            &sys_fonts,
            FontPickerKind::GlobalMono,
            cfg.mono_font_family.as_deref(),
            zh,
        );
        let term_items = fonts::build_font_select_items(
            &sys_fonts,
            FontPickerKind::Terminal,
            cfg.terminal_font_family.as_deref(),
            zh,
        );

        let ui_idx = Self::find_font_item_index(&ui_items, cfg.ui_font_family.as_deref());
        let mono_idx = Self::find_font_item_index(&mono_items, cfg.mono_font_family.as_deref());
        let term_idx = Self::find_font_item_index(&term_items, cfg.terminal_font_family.as_deref());

        let ui_font = cx.new(|cx| {
            SelectState::new(SearchableVec::new(ui_items), Some(ui_idx), window, cx)
                .searchable(true)
        });
        let mono_font = cx.new(|cx| {
            SelectState::new(SearchableVec::new(mono_items), Some(mono_idx), window, cx)
                .searchable(true)
        });
        let terminal_font = cx.new(|cx| {
            SelectState::new(SearchableVec::new(term_items), Some(term_idx), window, cx)
                .searchable(true)
        });

        let mut subs = Vec::with_capacity(3);
        subs.push(cx.subscribe_in(
            &ui_font,
            window,
            |this, _, event: &SelectEvent<SearchableVec<FontSelectItem>>, window, cx| {
                if let SelectEvent::Confirm(Some(choice)) = event {
                    let next = choice.as_ref().map(|s| s.to_string());
                    this.set_ui_font_family(next, window, cx);
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &mono_font,
            window,
            |this, _, event: &SelectEvent<SearchableVec<FontSelectItem>>, window, cx| {
                if let SelectEvent::Confirm(Some(choice)) = event {
                    let next = choice.as_ref().map(|s| s.to_string());
                    this.set_mono_font_family(next, window, cx);
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &terminal_font,
            window,
            |this, _, event: &SelectEvent<SearchableVec<FontSelectItem>>, window, cx| {
                if let SelectEvent::Confirm(Some(choice)) = event {
                    let next = choice.as_ref().map(|s| s.to_string());
                    this.set_terminal_font_family(next, window, cx);
                }
            },
        ));

        self.font_selectors = Some(FontSelectors {
            ui_font,
            mono_font,
            terminal_font,
            synced_lang: lang,
            _subscriptions: subs,
        });
    }

    fn refresh_font_selectors(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(selectors) = &mut self.font_selectors else {
            return;
        };
        let lang = i18n::lang(cx);
        let zh = lang == i18n::Language::Zh;
        selectors.synced_lang = lang;
        let ui_ent = selectors.ui_font.clone();
        let mono_ent = selectors.mono_font.clone();
        let term_ent = selectors.terminal_font.clone();

        let sys_fonts = fonts::installed_system_fonts(cx);
        let cfg = config_store::read(cx);

        let ui_items = fonts::build_font_select_items(
            &sys_fonts,
            FontPickerKind::GlobalUi,
            cfg.ui_font_family.as_deref(),
            zh,
        );
        let mono_items = fonts::build_font_select_items(
            &sys_fonts,
            FontPickerKind::GlobalMono,
            cfg.mono_font_family.as_deref(),
            zh,
        );
        let term_items = fonts::build_font_select_items(
            &sys_fonts,
            FontPickerKind::Terminal,
            cfg.terminal_font_family.as_deref(),
            zh,
        );

        let ui_idx = Self::find_font_item_index(&ui_items, cfg.ui_font_family.as_deref());
        let mono_idx = Self::find_font_item_index(&mono_items, cfg.mono_font_family.as_deref());
        let term_idx = Self::find_font_item_index(&term_items, cfg.terminal_font_family.as_deref());

        ui_ent.update(cx, |s, cx| {
            s.set_items(SearchableVec::new(ui_items), window, cx);
            s.set_selected_index(Some(ui_idx), window, cx);
        });
        mono_ent.update(cx, |s, cx| {
            s.set_items(SearchableVec::new(mono_items), window, cx);
            s.set_selected_index(Some(mono_idx), window, cx);
        });
        term_ent.update(cx, |s, cx| {
            s.set_items(SearchableVec::new(term_items), window, cx);
            s.set_selected_index(Some(term_idx), window, cx);
        });
    }

    pub(crate) fn set_ui_font_family(
        &mut self,
        family: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cleaned = family
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        config_store::update(cx, |cfg| {
            cfg.ui_font_family = cleaned;
        });
        fonts::apply_from_config(cx);
        self.refresh_font_selectors(window, cx);
        cx.refresh_windows();
        cx.notify();
    }

    pub(crate) fn set_mono_font_family(
        &mut self,
        family: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cleaned = family
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        config_store::update(cx, |cfg| {
            cfg.mono_font_family = cleaned;
        });
        fonts::apply_from_config(cx);
        self.refresh_font_selectors(window, cx);
        cx.refresh_windows();
        cx.notify();
    }

    pub(crate) fn set_terminal_font_family(
        &mut self,
        family: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cleaned = family
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        config_store::update(cx, |cfg| {
            cfg.terminal_font_family = cleaned;
        });
        fonts::apply_from_config(cx);
        self.refresh_font_selectors(window, cx);
        cx.refresh_windows();
        cx.notify();
    }

    /// Open the Shortcuts & Syntax / Preferences modal on `tab`, or close it if already showing `tab`.
    pub fn toggle_help_prefs_modal(
        &mut self,
        tab: HelpPrefsTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending_close.is_some() {
            return;
        }
        if self.help_prefs_tab == Some(tab) {
            self.close_help_prefs_modal(window, cx);
            return;
        }
        if tab == HelpPrefsTab::Preferences {
            self.ensure_font_selectors(window, cx);
        }
        self.help_prefs_tab = Some(tab);
        self.help_prefs_focus.focus(window, cx);
        let focus = self.help_prefs_focus.clone();
        cx.defer_in(window, move |_, window, cx| {
            focus.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn set_help_prefs_tab(
        &mut self,
        tab: HelpPrefsTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if tab == HelpPrefsTab::Preferences {
            self.ensure_font_selectors(window, cx);
        }
        if self.help_prefs_tab != Some(tab) {
            self.help_prefs_tab = Some(tab);
        }
        self.help_prefs_focus.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn switch_help_prefs_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(active_tab) = self.help_prefs_tab else {
            return;
        };
        let next = match active_tab {
            HelpPrefsTab::Cheatsheet => HelpPrefsTab::Preferences,
            HelpPrefsTab::Preferences => HelpPrefsTab::Cheatsheet,
        };
        self.set_help_prefs_tab(next, window, cx);
    }

    pub(crate) fn close_help_prefs_modal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.help_prefs_tab.take().is_none() {
            return;
        }
        self.focus_active_session_viewport(window, cx);
        cx.notify();
    }

    fn focus_active_session_viewport(&self, window: &mut Window, cx: &mut Context<Self>) {
        let (groups_with_nodes, zoomed_group) = self.center_tab_group_snapshots(window, cx);
        let snapshots: Vec<TabGroupSnapshot> =
            groups_with_nodes.into_iter().map(|(_, s)| s).collect();
        if let Some(pid) = select_active_group(
            &snapshots,
            zoomed_group.map(NodeId::as_u64),
            self.last_active_node.get().map(NodeId::as_u64),
        )
        .and_then(|g| g.active_panel)
            && let Some(session) = self
                .dock_area
                .read(cx)
                .panel(pid)
                .and_then(|p| p.view().downcast::<SessionPanel>().ok())
        {
            session.update(cx, |panel, cx| {
                panel.restore_viewport_focus(window, cx);
            });
        }
    }

    pub(crate) fn set_language(
        &mut self,
        lang: i18n::Language,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        i18n::set_lang(lang, cx);
        let saved = match lang {
            i18n::Language::En => SavedLanguage::En,
            i18n::Language::Zh => SavedLanguage::Zh,
        };
        config_store::update(cx, |cfg| {
            cfg.language = saved;
        });
        self.refresh_font_selectors(window, cx);
        cx.notify();
    }

    pub(crate) fn set_theme_dark(
        &mut self,
        dark: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next_mode = if dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        };
        let saved = if dark {
            SavedTheme::Dark
        } else {
            SavedTheme::Light
        };
        Theme::change(next_mode, Some(window), cx);
        fonts::reapply_to_theme(cx);
        config_store::update(cx, |cfg| {
            cfg.theme = saved;
        });
        cx.notify();
    }

    pub(crate) fn adjust_global_font_size(&mut self, delta: i8, cx: &mut Context<Self>) {
        let cur = config_store::read(cx)
            .font_size
            .clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
        let next = (i16::from(cur) + i16::from(delta))
            .clamp(i16::from(MIN_FONT_SIZE), i16::from(MAX_FONT_SIZE)) as u8;
        self.set_global_font_size(next, cx);
    }

    pub(crate) fn set_global_font_size(&mut self, next: u8, cx: &mut Context<Self>) {
        let clamped = next.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
        config_store::update(cx, |cfg| {
            cfg.font_size = clamped;
        });
        cx.refresh_windows();
        cx.notify();
    }

    pub(crate) fn choose_global_log_dir(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(SharedString::new_static(match i18n::lang(cx) {
                i18n::Language::Zh => "选择日志保存目录",
                i18n::Language::En => "Select Log Directory",
            })),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(chosen) = paths.into_iter().next() else {
                return;
            };
            let abs = resolve_clean_abs_path(&chosen);
            let _ = std::fs::create_dir_all(&abs);
            let _ = this.update(cx, |workspace, cx| {
                let dir_str = abs.to_string_lossy().into_owned();
                config_store::update(cx, |cfg| {
                    cfg.log_dir = Some(dir_str);
                });
                workspace.sync_all_session_panels_log_settings(cx);
                cx.refresh_windows();
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn reset_global_log_dir(&mut self, cx: &mut Context<Self>) {
        config_store::update(cx, |cfg| {
            cfg.log_dir = None;
        });
        self.sync_all_session_panels_log_settings(cx);
        cx.refresh_windows();
        cx.notify();
    }

    pub(crate) fn open_global_log_dir(&self, cx: &App) {
        let cfg = config_store::read(cx);
        let dir = cfg
            .log_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(std::path::PathBuf::from)
            .unwrap_or_else(default_log_dir);
        let _ = std::fs::create_dir_all(&dir);
        let _ = launch_file_explorer(&resolve_clean_abs_path(&dir));
    }

    pub(crate) fn set_global_log_rotate_mb(&mut self, mb: u32, cx: &mut Context<Self>) {
        let clamped = mb.min(MAX_LOG_ROTATE_MB);
        config_store::update(cx, |cfg| {
            cfg.log_rotate_mb = clamped;
        });
        self.sync_all_session_panels_log_settings(cx);
        cx.refresh_windows();
        cx.notify();
    }

    fn sync_all_session_panels_log_settings(&self, cx: &mut App) {
        for (_, panel) in self.collect_center_session_panels(cx) {
            panel.update(cx, |this, cx| {
                this.sync_log_settings_from_store(cx);
            });
        }
    }

    pub(crate) fn reveal_config_file(&self, cx: &App) {
        let path = resolve_clean_abs_path(&config_store::config_path(cx));
        if path.is_file() {
            let _ = reveal_in_file_explorer(&path);
        } else if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
            let _ = launch_file_explorer(parent);
        }
    }

    pub(crate) fn open_highlights_folder(&self) {
        if let Ok(dir) = ensure_highlights_dir_with_example() {
            let _ = launch_file_explorer(&resolve_clean_abs_path(&dir));
        }
    }

    /// Snapshot the live split-pane / tab workspace layout into the debounced config store.
    fn persist_workspace_layout(&self, cx: &mut App) {
        if let Some(layout) = snapshot_center_layout(self.dock_area.read(cx), cx) {
            config_store::update_workspace_layout(cx, layout);
        }
    }

    /// Collect snapshots of all tab groups in the center dock.
    fn center_tab_group_snapshots(
        &self,
        window: &Window,
        cx: &App,
    ) -> (Vec<(NodeId, TabGroupSnapshot)>, Option<NodeId>) {
        let area = self.dock_area.read(cx);
        let mut groups = Vec::new();
        if let Some(tree) = area.layout(DockPlacement::Center) {
            tree.root().walk(&mut |node| {
                if let PaneRef::Tabs { panels, active_ix } = node.kind() {
                    let active_panel = panels.get(active_ix).copied();
                    let is_focused = active_panel
                        .and_then(|id| area.panel(id))
                        .is_some_and(|panel| panel.focus_handle(cx).contains_focused(window, cx));
                    groups.push((
                        node.id(),
                        TabGroupSnapshot {
                            node_id: node.id().as_u64(),
                            panel_count: panels.len(),
                            active_panel,
                            is_focused,
                        },
                    ));
                }
            });
        }
        (groups, area.zoomed_group())
    }

    fn active_target_node(&self, window: &Window, cx: &App) -> Option<NodeId> {
        let (groups_with_nodes, zoomed_group) = self.center_tab_group_snapshots(window, cx);
        let snapshots: Vec<TabGroupSnapshot> =
            groups_with_nodes.iter().map(|(_, s)| s.clone()).collect();
        select_active_group(
            &snapshots,
            zoomed_group.map(NodeId::as_u64),
            self.last_active_node.get().map(NodeId::as_u64),
        )
        .and_then(|selected| {
            groups_with_nodes
                .iter()
                .find(|(_, s)| s.node_id == selected.node_id)
                .map(|(node, _)| *node)
        })
    }

    fn insert_session_panel_in(
        &self,
        panel: Entity<SessionPanel>,
        target_node: Option<NodeId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(target_node) = target_node {
            self.last_active_node.set(Some(target_node));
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
        } else {
            self.dock_area.update(cx, |area, cx| {
                area.add_panel_view(panel_handle(panel), DockPlacement::Center, None, window, cx);
            });
        }
    }

    /// Open a native file picker to load one or more historical `.log` files in read-only tabs.
    pub fn open_log_file_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_close.is_some() || self.help_prefs_tab.is_some() {
            return;
        }
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(SharedString::new_static(match i18n::lang(cx) {
                i18n::Language::Zh => "打开历史日志文件",
                i18n::Language::En => "Open Log File",
            })),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let _ = this.update_in(cx, |workspace, window, cx| {
                workspace.open_readonly_log_files(paths, window, cx);
            });
        })
        .detach();
    }

    /// Index one or more historical `.log` files off the UI thread and open each in a read-only
    /// viewer tab (or activate + reload an already-open tab for the same file path).
    pub fn open_readonly_log_files(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut unique_files = Vec::new();
        for raw in paths {
            let abs = resolve_clean_abs_path(&raw);
            if !abs.is_file() {
                continue;
            }
            if !unique_files.iter().any(|existing: &PathBuf| existing == &abs) {
                unique_files.push(abs);
            }
            if unique_files.len() >= MAX_OPEN_LOG_FILES_PER_BATCH {
                break;
            }
        }

        if unique_files.is_empty() {
            return;
        }
        self.open_log_error = None;

        // If a requested file is already open in a read-only viewer tab, focus and reload it.
        let existing_panels = self.collect_center_session_panels(cx);
        let mut to_index = Vec::new();
        for path in unique_files {
            if let Some((pid, session)) = existing_panels.iter().find(|(_, s)| {
                s.read(cx)
                    .read_only_file_path()
                    .is_some_and(|open| open == path.as_path())
            }) {
                let pid = *pid;
                let session = session.clone();
                self.dock_area.update(cx, |area, cx| {
                    area.select_panel(pid, window, cx);
                });
                session.update(cx, |panel, cx| {
                    panel.reload_readonly_log(window, cx);
                });
            } else {
                to_index.push(path);
            }
        }

        if to_index.is_empty() {
            cx.notify();
            return;
        }

        let (tx, rx) = async_channel::unbounded();
        std::thread::Builder::new()
            .name("baud-open-log".to_owned())
            .spawn(move || {
                for path in to_index {
                    let result = LogStore::open_readonly(&path);
                    if tx.send_blocking((path, result)).is_err() {
                        break;
                    }
                }
            })
            .ok();

        cx.spawn_in(window, async move |this, cx| {
            while let Ok((path, result)) = rx.recv().await {
                let keep_going = this
                    .update_in(cx, |workspace, window, cx| {
                        match result {
                            Ok(store) => {
                                // Deduplicate again on completion in case the same `.log` file
                                // was dropped or opened concurrently while indexing ran.
                                let existing = workspace.collect_center_session_panels(cx);
                                if let Some((pid, session)) = existing.iter().find(|(_, s)| {
                                    s.read(cx)
                                        .read_only_file_path()
                                        .is_some_and(|open| open == path.as_path())
                                }) {
                                    let pid = *pid;
                                    let session = session.clone();
                                    workspace.dock_area.update(cx, |area, cx| {
                                        area.select_panel(pid, window, cx);
                                    });
                                    session.update(cx, |panel, cx| {
                                        panel.reload_readonly_log(window, cx);
                                    });
                                } else {
                                    let target_node = workspace.active_target_node(window, cx);
                                    let has_split_panes = Arc::clone(&workspace.has_split_panes);
                                    let panel = cx.new(|cx| {
                                        SessionPanel::new_readonly_log(
                                            path,
                                            store,
                                            has_split_panes,
                                            window,
                                            cx,
                                        )
                                    });
                                    workspace.insert_session_panel_in(
                                        panel,
                                        target_node,
                                        window,
                                        cx,
                                    );
                                }
                            }
                            Err(err) => {
                                workspace.open_log_error = Some(SharedString::from(match i18n::lang(cx) {
                                    i18n::Language::Zh => format!(
                                        "无法打开日志文件 {}: {err:#}",
                                        path.display()
                                    ),
                                    i18n::Language::En => format!(
                                        "Failed to open log file {}: {err:#}",
                                        path.display()
                                    ),
                                }));
                            }
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    /// Open a new serial session tab in the active pane (`Cmd+T` on macOS, `Ctrl+T` on Windows/Linux).
    pub fn add_session_tab_in_active_pane(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending_close.is_some() || self.help_prefs_tab.is_some() {
            return;
        }
        let target_node = self.active_target_node(window, cx);
        let has_split_panes = Arc::clone(&self.has_split_panes);
        let panel =
            cx.new(|cx| SessionPanel::new(SessionPreset::DEFAULT, has_split_panes, window, cx));
        self.insert_session_panel_in(panel, target_node, window, cx);
    }

    /// Close the currently active session tab, or close the window when closing the last tab.
    pub fn close_active_tab_or_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_close.is_some() {
            return;
        }
        if self.help_prefs_tab.is_some() {
            self.close_help_prefs_modal(window, cx);
            return;
        }
        let (groups_with_nodes, zoomed_group) = self.center_tab_group_snapshots(window, cx);
        let groups: Vec<TabGroupSnapshot> =
            groups_with_nodes.into_iter().map(|(_, s)| s).collect();
        match decide_close_tab(
            &groups,
            zoomed_group.map(NodeId::as_u64),
            self.last_active_node.get().map(NodeId::as_u64),
        ) {
            CloseTabDecision::ClosePanel(panel_id) => {
                self.request_close_panel(panel_id, window, cx);
            }
            CloseTabDecision::CloseWindow => {
                self.request_close_window(false, window, cx);
            }
        }
    }

    fn collect_center_session_panels(&self, cx: &App) -> Vec<(PanelId, Entity<SessionPanel>)> {
        let area = self.dock_area.read(cx);
        let mut out = Vec::new();
        if let Some(tree) = area.layout(DockPlacement::Center) {
            tree.root().walk(&mut |node| {
                if let PaneRef::Tabs { panels, .. } = node.kind() {
                    for &pid in panels {
                        if let Some(session) = area
                            .panel(pid)
                            .and_then(|p| p.view().downcast::<SessionPanel>().ok())
                        {
                            out.push((pid, session));
                        }
                    }
                }
            });
        }
        out
    }

    /// Guarded tab close: closes idle tabs immediately and prompts before interrupting active capture.
    pub fn request_close_panel(
        &mut self,
        panel_id: PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let all_sessions = self.collect_center_session_panels(cx);
        if all_sessions.len() <= 1 {
            self.request_close_window(false, window, cx);
            return;
        }
        let Some((_, session)) = all_sessions.into_iter().find(|(id, _)| *id == panel_id) else {
            return;
        };
        let (is_active, is_transferring, label) = {
            let panel = session.read(cx);
            (
                panel.is_capture_active(),
                panel.is_transfer_active(),
                panel.display_tab_label(cx),
            )
        };
        if !is_active {
            self.dock_area.update(cx, |area, cx| {
                area.remove_panel(session, window, cx);
            });
            return;
        }

        self.pending_close = Some(PendingCloseConfirm::SingleTab {
            panel_id,
            label,
            is_transferring,
        });
        let focus = self.close_confirm_focus.clone();
        cx.defer_in(window, move |_, window, cx| {
            focus.focus(window, cx);
        });
        cx.notify();
    }

    /// Guarded window / app close: closes immediately if all tabs are idle, otherwise prompts.
    pub fn request_close_window(
        &mut self,
        quit_app: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut active_labels = Vec::new();
        let mut any_transferring = false;
        for (_, session) in self.collect_center_session_panels(cx) {
            let panel = session.read(cx);
            if panel.is_capture_active() {
                active_labels.push(panel.display_tab_label(cx));
                if panel.is_transfer_active() {
                    any_transferring = true;
                }
            }
        }

        if active_labels.is_empty() {
            self.persist_workspace_layout(cx);
            self.force_window_close = true;
            if quit_app {
                cx.quit();
            } else {
                window.remove_window();
            }
            return;
        }

        self.pending_close = Some(PendingCloseConfirm::Window {
            active_labels,
            any_transferring,
            quit_app,
            relaunch_target: None,
        });
        let focus = self.close_confirm_focus.clone();
        cx.defer_in(window, move |_, window, cx| {
            focus.focus(window, cx);
        });
        cx.notify();
    }

    fn handle_os_window_should_close(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.force_window_close {
            self.persist_workspace_layout(cx);
            return true;
        }
        let mut active_labels = Vec::new();
        let mut any_transferring = false;
        for (_, session) in self.collect_center_session_panels(cx) {
            let panel = session.read(cx);
            if panel.is_capture_active() {
                active_labels.push(panel.display_tab_label(cx));
                if panel.is_transfer_active() {
                    any_transferring = true;
                }
            }
        }
        if active_labels.is_empty() {
            self.persist_workspace_layout(cx);
            return true;
        }

        if self.pending_close.is_some() {
            // Preserve an existing close-confirm dialog (especially a self-update relaunch_target)
            // if the user clicks the OS close button a second time while the dialog is visible.
            let focus = self.close_confirm_focus.clone();
            cx.defer_in(window, move |_, window, cx| {
                focus.focus(window, cx);
            });
            cx.notify();
            return false;
        }

        self.pending_close = Some(PendingCloseConfirm::Window {
            active_labels,
            any_transferring,
            quit_app: false,
            relaunch_target: None,
        });
        let focus = self.close_confirm_focus.clone();
        cx.defer_in(window, move |_, window, cx| {
            focus.focus(window, cx);
        });
        cx.notify();
        false
    }

    fn cancel_pending_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_close.take().is_none() {
            return;
        }
        if self.help_prefs_tab.is_some() {
            let focus = self.help_prefs_focus.clone();
            cx.defer_in(window, move |_, window, cx| {
                focus.focus(window, cx);
            });
            cx.notify();
            return;
        }
        // Return keyboard focus to the currently active session tab's viewport.
        self.focus_active_session_viewport(window, cx);
        cx.notify();
    }

    fn confirm_pending_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.pending_close.take() else {
            return;
        };
        match target {
            PendingCloseConfirm::SingleTab { panel_id, .. } => {
                if let Some((_, session)) = self
                    .collect_center_session_panels(cx)
                    .into_iter()
                    .find(|(id, _)| *id == panel_id)
                {
                    self.dock_area.update(cx, |area, cx| {
                        area.remove_panel(session, window, cx);
                    });
                }
                cx.notify();
            }
            PendingCloseConfirm::Window {
                quit_app,
                relaunch_target,
                ..
            } => {
                self.persist_workspace_layout(cx);
                config_store::flush_now(cx);
                for (_, session) in self.collect_center_session_panels(cx) {
                    session.update(cx, |panel, cx| {
                        panel.force_disconnect(cx);
                    });
                }
                if let Some(target) = relaunch_target
                    && let Err(err) = updater::relaunch_installed_update(&target)
                {
                    let preserved = match &self.update_state {
                        UpdateUiState::ReadyToRestart(installed) => Some(installed.clone()),
                        UpdateUiState::Error { installed, .. } => installed.clone(),
                        _ => None,
                    };
                    self.update_state = UpdateUiState::Error {
                        message: format!("{err:#}"),
                        release: None,
                        installed: preserved,
                    };
                    self.help_prefs_tab = Some(HelpPrefsTab::Preferences);
                    self.ensure_font_selectors(window, cx);
                    let focus = self.help_prefs_focus.clone();
                    cx.defer_in(window, move |_, window, cx| {
                        focus.focus(window, cx);
                    });
                    cx.notify();
                    return;
                }
                self.force_window_close = true;
                if quit_app {
                    cx.quit();
                } else {
                    window.remove_window();
                }
            }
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
        self.insert_session_panel_in(panel, Some(target_node), window, cx);
    }

    /// Quick-toggle workspace-wide Broadcast TX (`Ctrl+Shift+B` / `⌘⇧B`).
    pub fn toggle_broadcast(&mut self, cx: &mut Context<Self>) {
        if self.pending_close.is_some() || self.help_prefs_tab.is_some() {
            return;
        }
        broadcast::toggle_quick(cx);
        cx.notify();
    }

    fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next_mode = if cx.theme().is_dark() {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        };
        let saved = match next_mode {
            ThemeMode::Light => SavedTheme::Light,
            ThemeMode::Dark => SavedTheme::Dark,
        };
        Theme::change(next_mode, Some(window), cx);
        fonts::reapply_to_theme(cx);
        config_store::update(cx, |cfg| {
            cfg.theme = saved;
        });
        cx.notify();
    }

    fn render_workbench_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let is_dark = theme.is_dark();
        let t = i18n::t(cx);

        // On macOS, the system menu bar already displays the application name (`Baud`),
        // so omit the redundant icon + title beside the traffic-light buttons.
        #[cfg(target_os = "macos")]
        let left = div();
        #[cfg(not(target_os = "macos"))]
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

        let bcast_active = broadcast::is_active(cx);
        let bcast_targets = broadcast::ready_target_count(cx);
        let bcast_btn = {
            let btn = Button::new("baud-global-broadcast-btn")
                .xsmall()
                .icon(Icon::default().data(BROADCAST_ICON_SVG))
                .when(bcast_active, |btn| {
                    btn.label(format!("{} ×{bcast_targets}", t.bcast_short_label))
                })
                .tooltip(if bcast_active {
                    t.bcast_btn_on_tooltip
                } else {
                    t.bcast_btn_off_tooltip
                });
            let btn = if bcast_active {
                btn.warning()
            } else {
                btn.ghost()
            };
            btn.dropdown_menu(|menu: PopupMenu, _window, cx| {
                broadcast::populate_broadcast_menu(menu, cx)
            })
            .anchor(Anchor::TopRight)
        };

        let update_badge: Option<AnyElement> = match &self.update_state {
            UpdateUiState::Available(info) => {
                let label = format!("v{}", info.version);
                let tooltip = if i18n::lang(cx) == i18n::Language::Zh {
                    format!("发现新版本 v{} — 点击前往偏好设置下载更新", info.version)
                } else {
                    format!("Update available: v{} — click to download in Preferences", info.version)
                };
                Some(
                    Button::new("baud-titlebar-update-btn")
                        .xsmall()
                        .ghost()
                        .icon(IconName::ArrowUp)
                        .label(label)
                        .tooltip(tooltip)
                        .text_color(theme.success)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_help_prefs_modal(HelpPrefsTab::Preferences, window, cx);
                        }))
                        .into_any_element(),
                )
            }
            UpdateUiState::ReadyToRestart(installed) => {
                let label = if i18n::lang(cx) == i18n::Language::Zh {
                    format!("重启至 v{}", installed.version)
                } else {
                    format!("Restart v{}", installed.version)
                };
                Some(
                    Button::new("baud-titlebar-restart-btn")
                        .xsmall()
                        .primary()
                        .icon(IconName::RefreshCw)
                        .label(label)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.restart_for_update(window, cx);
                        }))
                        .into_any_element(),
                )
            }
            _ => None,
        };

        let ws_linux_close = cx.weak_entity();
        TitleBar::new()
            .on_close_window(move |_, window, cx| {
                if let Some(ws) = ws_linux_close.upgrade() {
                    ws.update(cx, |this, cx| {
                        this.request_close_window(false, window, cx);
                    });
                } else {
                    window.remove_window();
                }
            })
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
                    .children(update_badge)
                    .child(bcast_btn)
                    .child(
                        Button::new("baud-prefs-btn")
                            .xsmall()
                            .ghost()
                            .icon(IconName::Settings)
                            .tooltip(t.prefs_modal_tooltip)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_help_prefs_modal(HelpPrefsTab::Preferences, window, cx);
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
    fn render_close_confirm_modal(
        &self,
        pending: &PendingCloseConfirm,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let is_dark = theme.is_dark();
        let t = i18n::t(cx);
        let lang = i18n::lang(cx);

        let (title, body, confirm_label) = match pending {
            PendingCloseConfirm::SingleTab {
                label,
                is_transferring,
                ..
            } => {
                let body = match (lang, *is_transferring) {
                    (i18n::Language::Zh, true) => format!(
                        "会话“{label}”正在传输文件并采集串口数据。关闭标签页将立即中止文件传输并断开串口（已落盘的 .log 日志完整保留）。"
                    ),
                    (i18n::Language::Zh, false) => format!(
                        "会话“{label}”正在连接采集中。确定要停止采集并关闭该标签页吗？（已落盘的 .log 日志完整保留）"
                    ),
                    (i18n::Language::En, true) => format!(
                        "\"{label}\" has an active file transfer in progress. Closing this tab will abort the transfer and disconnect (captured .log data is preserved)."
                    ),
                    (i18n::Language::En, false) => format!(
                        "\"{label}\" is actively capturing serial output. Disconnect and close this tab? (captured .log data is preserved)"
                    ),
                };
                (
                    t.close_guard_tab_title,
                    body,
                    t.close_guard_confirm_tab_label,
                )
            }
            PendingCloseConfirm::Window {
                active_labels,
                any_transferring,
                relaunch_target,
                ..
            } => {
                let is_restart = relaunch_target.is_some();
                let count = active_labels.len();
                let preview = active_labels
                    .iter()
                    .take(3)
                    .map(|s| s.as_ref())
                    .collect::<Vec<_>>()
                    .join(", ");
                let list_str = if count > 3 {
                    format!("{preview} (+{})", count - 3)
                } else {
                    preview
                };
                let body = match (lang, *any_transferring, is_restart) {
                    (i18n::Language::Zh, true, true) => format!(
                        "当前有 {count} 个串口正在采集且存在进行中的文件传输（{list_str}）。立即重启应用更新将中止传输并断开全部串口（已落盘日志完整保留）。"
                    ),
                    (i18n::Language::Zh, false, true) => format!(
                        "当前有 {count} 个串口正在连接采集中（{list_str}）。确定要全部断开并重启以应用新版本吗？（已落盘日志完整保留）"
                    ),
                    (i18n::Language::En, true, true) => format!(
                        "{count} serial session(s) are active with a file transfer in progress ({list_str}). Restarting to apply the update will abort the transfer and disconnect all ports (captured .log files are preserved)."
                    ),
                    (i18n::Language::En, false, true) => format!(
                        "{count} serial session(s) are actively capturing ({list_str}). Disconnect all ports and restart Baud to apply the update? (captured .log files are preserved)"
                    ),
                    (i18n::Language::Zh, true, false) => format!(
                        "当前有 {count} 个串口正在采集且存在进行中的文件传输（{list_str}）。关闭窗口将中止传输并断开全部串口（已落盘日志完整保留）。"
                    ),
                    (i18n::Language::Zh, false, false) => format!(
                        "当前有 {count} 个串口正在连接采集中（{list_str}）。确定要全部断开并关闭窗口吗？（已落盘日志完整保留）"
                    ),
                    (i18n::Language::En, true, false) => format!(
                        "{count} serial session(s) are active with a file transfer in progress ({list_str}). Closing will abort the transfer and disconnect all ports (captured .log files are preserved)."
                    ),
                    (i18n::Language::En, false, false) => format!(
                        "{count} serial session(s) are actively capturing ({list_str}). Disconnect all ports and close Baud? (captured .log files are preserved)"
                    ),
                };
                let win_title = if is_restart {
                    if lang == i18n::Language::Zh {
                        "断开串口并重启更新？"
                    } else {
                        "Disconnect & Restart for Update?"
                    }
                } else {
                    t.close_guard_window_title
                };
                let confirm_btn_label = if is_restart {
                    if lang == i18n::Language::Zh {
                        "断开并重启"
                    } else {
                        "Disconnect & Restart"
                    }
                } else {
                    t.close_guard_confirm_win_label
                };
                (win_title, body, confirm_btn_label)
            }
        };

        div()
            .id("baud-close-guard-backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(black().opacity(if is_dark { 0.52 } else { 0.30 }))
            .track_focus(&self.close_confirm_focus)
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                if key == "escape" {
                    cx.stop_propagation();
                    this.cancel_pending_close(window, cx);
                } else if key == "enter" {
                    cx.stop_propagation();
                    this.confirm_pending_close(window, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.cancel_pending_close(window, cx);
                }),
            )
            .child(
                v_flex()
                    .id("baud-close-guard-dialog")
                    .w(px(420.))
                    .p_4()
                    .gap_3()
                    .bg(theme.popover)
                    .text_color(theme.popover_foreground)
                    .border_1()
                    .border_color(theme.border)
                    .rounded(theme.radius_lg)
                    .shadow_lg()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                Icon::new(IconName::TriangleAlert)
                                    .size(px(18.))
                                    .text_color(theme.warning),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .text_color(theme.foreground)
                                    .child(title),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .line_height(rems(1.3))
                            .text_color(theme.muted_foreground)
                            .child(body),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .pt_1()
                            .gap_2()
                            .justify_end()
                            .items_center()
                            .child(
                                Button::new("close-guard-keep-btn")
                                    .small()
                                    .secondary()
                                    .label(t.close_guard_keep_label)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.cancel_pending_close(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("close-guard-confirm-btn")
                                    .small()
                                    .danger()
                                    .label(confirm_label)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.confirm_pending_close(window, cx);
                                    })),
                            ),
                    ),
            )
    }
}

impl Render for BaudWorkspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.help_prefs_tab == Some(HelpPrefsTab::Preferences) {
            self.ensure_font_selectors(window, cx);
        }
        let font_family = cx.theme().font_family.clone();
        let bg = cx.theme().background;
        let fg = cx.theme().foreground;
        let danger = cx.theme().danger;
        let pending = self.pending_close.clone();
        let help_tab = self.help_prefs_tab;
        let open_log_err = self.open_log_error.clone();

        let mut root = v_flex()
            .id("baud-workspace-root")
            .relative()
            .size_full()
            .font_family(font_family)
            .bg(bg)
            .text_color(fg)
            .child(self.render_workbench_header(cx))
            .when_some(open_log_err, |this, err| {
                this.child(
                    h_flex()
                        .w_full()
                        .px_3()
                        .py_1()
                        .gap_2()
                        .items_center()
                        .bg(danger.opacity(0.12))
                        .border_b_1()
                        .border_color(danger.opacity(0.35))
                        .child(
                            Icon::new(IconName::TriangleAlert)
                                .size(px(14.))
                                .text_color(danger),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(danger)
                                .child(err),
                        )
                        .child(
                            Button::new("dismiss-open-log-err")
                                .xsmall()
                                .ghost()
                                .icon(IconName::Close)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_log_error = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .child(
                div()
                    .id("baud-workspace-drop-zone")
                    .flex_1()
                    .w_full()
                    .overflow_hidden()
                    .drag_over::<ExternalPaths>(|style, _, _, cx| {
                        style
                            .border_2()
                            .border_color(cx.theme().drag_border)
                            .bg(cx.theme().drop_target)
                    })
                    .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                        this.open_readonly_log_files(paths.paths().to_vec(), window, cx);
                    }))
                    .child(self.dock_area.clone()),
            );

        if let Some(tab) = help_tab {
            root = root.child(render_help_prefs_modal(self, tab, cx));
        }

        if let Some(confirm) = pending {
            root = root.child(self.render_close_confirm_modal(&confirm, cx));
        }

        root
    }
}

#[cfg(test)]
impl BaudWorkspace {
    pub(crate) fn has_pending_close(&self) -> bool {
        self.pending_close.is_some()
    }

    pub(crate) fn has_pending_update_restart(&self) -> bool {
        matches!(
            &self.pending_close,
            Some(PendingCloseConfirm::Window {
                relaunch_target: Some(_),
                ..
            })
        )
    }

    pub(crate) fn cancel_pending_close_for_test(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_pending_close(window, cx);
    }

    pub(crate) fn set_update_state_for_test(
        &mut self,
        state: UpdateUiState,
        cx: &mut Context<Self>,
    ) {
        self.update_state = state;
        cx.notify();
    }

    pub(crate) fn help_prefs_tab(&self) -> Option<HelpPrefsTab> {
        self.help_prefs_tab
    }

    pub(crate) fn has_split_panes(&self) -> bool {
        self.has_split_panes.load(Ordering::Relaxed)
    }

    pub(crate) fn snapshot_layout_for_test(&self, cx: &App) -> Option<SavedWorkspaceNode> {
        snapshot_center_layout(self.dock_area.read(cx), cx)
    }

    pub(crate) fn session_panels(&self, cx: &App) -> Vec<Entity<SessionPanel>> {
        let mut out = Vec::new();
        let area = self.dock_area.read(cx);
        let Some(tree) = area.layout(DockPlacement::Center) else {
            return out;
        };
        fn collect(area: &DockArea, node: &PaneNode, out: &mut Vec<Entity<SessionPanel>>) {
            match node.kind() {
                PaneRef::Tabs { panels, .. } => {
                    for &panel_id in panels {
                        if let Some(panel) = area
                            .panel(panel_id)
                            .and_then(|p| p.view().downcast::<SessionPanel>().ok())
                        {
                            out.push(panel);
                        }
                    }
                }
                PaneRef::Split { children, .. } => {
                    for child in children {
                        collect(area, child, out);
                    }
                }
            }
        }
        collect(area, tree.root(), &mut out);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_tab_closes_active_tab_until_last_tab_remains() {
        let g1 = TabGroupSnapshot {
            node_id: 1,
            panel_count: 1,
            active_panel: Some(PanelId::from_u64(10)),
            is_focused: true,
        };
        assert_eq!(
            decide_close_tab(&[g1], None, None),
            CloseTabDecision::CloseWindow
        );

        let g_multi = TabGroupSnapshot {
            node_id: 1,
            panel_count: 3,
            active_panel: Some(PanelId::from_u64(12)),
            is_focused: false,
        };
        assert_eq!(
            decide_close_tab(&[g_multi], None, None),
            CloseTabDecision::ClosePanel(PanelId::from_u64(12))
        );
    }

    #[test]
    fn close_tab_prioritizes_zoomed_then_focused_then_last_active_split_pane() {
        let left = TabGroupSnapshot {
            node_id: 1,
            panel_count: 2,
            active_panel: Some(PanelId::from_u64(10)),
            is_focused: false,
        };
        let right = TabGroupSnapshot {
            node_id: 2,
            panel_count: 1,
            active_panel: Some(PanelId::from_u64(20)),
            is_focused: true,
        };

        // Zoomed pane overrides focused pane.
        assert_eq!(
            decide_close_tab(&[left.clone(), right.clone()], Some(1), Some(2)),
            CloseTabDecision::ClosePanel(PanelId::from_u64(10))
        );

        // Focused split pane wins when not zoomed (even when that pane only has 1 tab,
        // because total tabs across the workspace is 3 > 1).
        assert_eq!(
            decide_close_tab(&[left.clone(), right], None, Some(1)),
            CloseTabDecision::ClosePanel(PanelId::from_u64(20))
        );

        // When no pane holds focus, fall back to last_active_node before first group.
        let right_unfocused = TabGroupSnapshot {
            node_id: 2,
            panel_count: 1,
            active_panel: Some(PanelId::from_u64(20)),
            is_focused: false,
        };
        assert_eq!(
            decide_close_tab(&[left, right_unfocused], None, Some(2)),
            CloseTabDecision::ClosePanel(PanelId::from_u64(20))
        );
    }
}
