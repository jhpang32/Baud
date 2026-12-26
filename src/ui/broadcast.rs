//! Workspace-wide multi-tab Broadcast TX registry and target selector.
//!
//! Keeps track of live [`SessionPanel`] entities across tabs and split panes without introducing
//! circular references to [`BaudWorkspace`], enforces safety guardrails (off by default, never
//! persisted as active across restarts, skips tabs running file transfers), and ensures the
//! initiating panel is never double-borrowed when dispatching broadcasts.

use std::collections::HashSet;

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::{App, Entity, Global, SharedString, WeakEntity};

use crate::core::session::SessionStatus;
use crate::ui::i18n;
use crate::ui::session_panel::SessionPanel;

/// Inline Lucide `radio` icon for Broadcast TX controls and targeted tab badges.
pub(crate) const BROADCAST_ICON_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M4.9 19.1C1 15.2 1 8.8 4.9 4.9" /><path d="M7.8 16.2c-2.3-2.3-2.3-6.1 0-8.5" /><circle cx="12" cy="12" r="2" /><path d="M16.2 7.8c2.3 2.3 2.3 6.1 0 8.5" /><path d="M19.1 4.9C23 8.8 23 15.1 19.1 19" /></svg>"#;

/// Workspace-wide broadcast TX routing mode (always starts `Off` on app launch).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BroadcastMode {
    /// Disabled (default): TX and terminal input go strictly to the active tab.
    #[default]
    Off,
    /// Broadcast to every currently connected tab (automatically skipping active file transfers).
    AllConnected,
    /// Broadcast only to the user-checked subset of tabs (`selected_uids`).
    Selected,
}

/// Snapshot of a registered session tab for rendering the Broadcast target selector menu.
#[derive(Debug, Clone)]
pub struct BroadcastPanelInfo {
    pub uid: usize,
    pub label: SharedString,
    pub connected: bool,
    pub transferring: bool,
    pub selected: bool,
}

/// Pure, testable state machine for broadcast mode and per-tab target selection.
#[derive(Debug, Default)]
struct BroadcastState {
    mode: BroadcastMode,
    last_active_mode: BroadcastMode,
    selected_uids: HashSet<usize>,
}

impl BroadcastState {
    fn set_mode(&mut self, mode: BroadcastMode) {
        if mode != BroadcastMode::Off {
            self.last_active_mode = mode;
        }
        self.mode = mode;
    }

    /// Quick-toggle (`Ctrl+Shift+B` / `⌘⇧B`): switches between `Off` and the last active mode
    /// (falling back to `AllConnected` if `Selected` has no remaining live panels).
    fn toggle_quick(&mut self, live_uids: &[usize]) -> BroadcastMode {
        self.selected_uids.retain(|uid| live_uids.contains(uid));
        if self.mode != BroadcastMode::Off {
            self.last_active_mode = self.mode;
            self.mode = BroadcastMode::Off;
        } else if self.last_active_mode == BroadcastMode::Selected && !self.selected_uids.is_empty()
        {
            self.mode = BroadcastMode::Selected;
        } else {
            self.mode = BroadcastMode::AllConnected;
            self.last_active_mode = BroadcastMode::AllConnected;
        }
        self.mode
    }

    /// Toggle a single tab in the target set:
    /// - From `Off`: selects `[uid]` and enters `Selected`.
    /// - From `AllConnected`: snapshots all live tabs EXCEPT `uid` into `Selected` (1-click exclude).
    /// - From `Selected`: toggles `uid`, automatically dropping back to `Off` if none remain.
    fn toggle_panel(&mut self, uid: usize, live_uids: &[usize]) {
        self.selected_uids.retain(|id| live_uids.contains(id));
        match self.mode {
            BroadcastMode::Off => {
                self.selected_uids.clear();
                self.selected_uids.insert(uid);
                self.mode = BroadcastMode::Selected;
                self.last_active_mode = BroadcastMode::Selected;
            }
            BroadcastMode::AllConnected => {
                self.selected_uids.clear();
                for &id in live_uids {
                    if id != uid {
                        self.selected_uids.insert(id);
                    }
                }
                if self.selected_uids.is_empty() {
                    self.mode = BroadcastMode::Off;
                } else {
                    self.mode = BroadcastMode::Selected;
                    self.last_active_mode = BroadcastMode::Selected;
                }
            }
            BroadcastMode::Selected => {
                if !self.selected_uids.remove(&uid) {
                    self.selected_uids.insert(uid);
                }
                if self.selected_uids.is_empty() {
                    self.mode = BroadcastMode::Off;
                } else {
                    self.last_active_mode = BroadcastMode::Selected;
                }
            }
        }
    }

    fn remove_panel(&mut self, uid: usize) {
        self.selected_uids.remove(&uid);
        if self.mode == BroadcastMode::Selected && self.selected_uids.is_empty() {
            self.mode = BroadcastMode::Off;
        }
    }

    fn is_uid_selected(&self, uid: usize) -> bool {
        match self.mode {
            BroadcastMode::Off => false,
            BroadcastMode::AllConnected => true,
            BroadcastMode::Selected => self.selected_uids.contains(&uid),
        }
    }
}

#[derive(Default)]
struct BroadcastHub {
    panels: Vec<(usize, WeakEntity<SessionPanel>)>,
    state: BroadcastState,
}

impl Global for BroadcastHub {}

impl BroadcastHub {
    fn prune_dead(&mut self) {
        self.panels.retain(|(_, weak)| weak.upgrade().is_some());
        let live: Vec<usize> = self.panels.iter().map(|(uid, _)| *uid).collect();
        self.state.selected_uids.retain(|uid| live.contains(uid));
        if self.state.mode == BroadcastMode::Selected && self.state.selected_uids.is_empty() {
            self.state.mode = BroadcastMode::Off;
        }
    }

    fn live_uids(&self) -> Vec<usize> {
        self.panels
            .iter()
            .filter(|(_, w)| w.upgrade().is_some())
            .map(|(uid, _)| *uid)
            .collect()
    }
}

fn ensure_hub(cx: &mut App) -> &mut BroadcastHub {
    if !cx.has_global::<BroadcastHub>() {
        cx.set_global(BroadcastHub::default());
    }
    cx.global_mut::<BroadcastHub>()
}

/// Reset broadcast state and panel registry (used by headless GPUI tests).
#[cfg(test)]
pub fn reset_for_test(cx: &mut App) {
    cx.set_global(BroadcastHub::default());
}

/// Register a newly constructed [`SessionPanel`] so it appears in Broadcast TX target lists.
pub fn register_panel(uid: usize, weak: WeakEntity<SessionPanel>, cx: &mut App) {
    let hub = ensure_hub(cx);
    hub.prune_dead();
    if !hub.panels.iter().any(|(existing, _)| *existing == uid) {
        hub.panels.push((uid, weak));
    }
}

/// Unregister a released [`SessionPanel`] and clean up any selection pointing to it.
pub fn unregister_panel(uid: usize, cx: &mut App) {
    if !cx.has_global::<BroadcastHub>() {
        return;
    }
    let hub = cx.global_mut::<BroadcastHub>();
    hub.panels.retain(|(existing, _)| *existing != uid);
    hub.state.remove_panel(uid);
}

#[inline]
pub fn mode(cx: &App) -> BroadcastMode {
    cx.try_global::<BroadcastHub>()
        .map_or(BroadcastMode::Off, |h| h.state.mode)
}

#[inline]
pub fn is_active(cx: &App) -> bool {
    mode(cx) != BroadcastMode::Off
}

pub fn set_mode(next: BroadcastMode, cx: &mut App) {
    let hub = ensure_hub(cx);
    hub.prune_dead();
    hub.state.set_mode(next);
    cx.refresh_windows();
}

/// Quick-toggle Broadcast TX (`Off <-> AllConnected / Selected`) and refresh all windows.
pub fn toggle_quick(cx: &mut App) -> BroadcastMode {
    let hub = ensure_hub(cx);
    hub.prune_dead();
    let live = hub.live_uids();
    let next = hub.state.toggle_quick(&live);
    cx.refresh_windows();
    next
}

/// Toggle whether a specific session tab `uid` is included in Broadcast TX targets.
pub fn toggle_panel_selected(uid: usize, cx: &mut App) {
    let hub = ensure_hub(cx);
    hub.prune_dead();
    let live = hub.live_uids();
    hub.state.toggle_panel(uid, &live);
    cx.refresh_windows();
}

/// Returns `true` when Broadcast TX is active and panel `uid` is currently selected as a target
/// (regardless of whether it is presently connected).
pub fn is_panel_selected(uid: usize, cx: &App) -> bool {
    cx.try_global::<BroadcastHub>()
        .is_some_and(|h| h.state.is_uid_selected(uid))
}

/// Returns `true` when Broadcast TX is active and this panel is ready to receive broadcasts
/// (`selected && connected && !transferring`).
pub fn is_panel_live_target(uid: usize, connected: bool, transferring: bool, cx: &App) -> bool {
    connected && !transferring && is_panel_selected(uid, cx)
}

/// Snapshot all currently alive session tabs for the Broadcast target dropdown menu.
pub fn panel_snapshots(cx: &App) -> Vec<BroadcastPanelInfo> {
    let Some(hub) = cx.try_global::<BroadcastHub>() else {
        return Vec::new();
    };
    let entries: Vec<(usize, Entity<SessionPanel>, bool)> = hub
        .panels
        .iter()
        .filter_map(|(uid, weak)| {
            weak.upgrade()
                .map(|entity| (*uid, entity, hub.state.is_uid_selected(*uid)))
        })
        .collect();

    entries
        .into_iter()
        .map(|(uid, entity, selected)| {
            let panel = entity.read(cx);
            BroadcastPanelInfo {
                uid,
                label: panel.display_tab_label(cx),
                connected: matches!(panel.session.status(), SessionStatus::Connected),
                transferring: panel.session.is_transferring(),
                selected,
            }
        })
        .collect()
}

/// Count how many tabs are currently ready to receive a broadcast (`selected && connected && !transferring`).
///
/// Only call from outside a `SessionPanel::update` / `Render::render` borrow (e.g. `BaudWorkspace`).
/// Inside `SessionPanel`, call [`ready_target_count_for`] to avoid reading `self` through GPUI.
pub fn ready_target_count(cx: &App) -> usize {
    if !is_active(cx) {
        return 0;
    }
    panel_snapshots(cx)
        .into_iter()
        .filter(|p| p.selected && p.connected && !p.transferring)
        .count()
}

/// Safe variant of [`ready_target_count`] callable while `origin_uid` is mutably borrowed
/// (e.g. inside `SessionPanel::render` or `SessionPanel` event handlers).
pub fn ready_target_count_for(
    origin_uid: usize,
    origin_connected: bool,
    origin_transferring: bool,
    cx: &App,
) -> usize {
    if !is_active(cx) {
        return 0;
    }
    let plan = resolve_targets(origin_uid, cx);
    let self_ready = usize::from(plan.origin_selected && origin_connected && !origin_transferring);
    self_ready + plan.ready_peers.len()
}

/// Resolved broadcast delivery plan for an originating panel (`origin_uid`).
///
/// Separating `include_origin` from `ready_peers` guarantees `origin` is mutated directly via
/// `&mut self` while peers are updated via `Entity::update`, preventing GPUI double-borrow panics.
pub struct BroadcastPlan {
    /// Whether the originating panel itself is selected as a broadcast target (caller checks its own
    /// connected/transferring status).
    pub origin_selected: bool,
    /// All OTHER panels that are selected, currently `Connected`, and not running a file transfer.
    pub ready_peers: Vec<Entity<SessionPanel>>,
    /// Number of selected peer panels skipped because they are disconnected or transferring a file.
    pub skipped_peers: usize,
}

/// Resolve all broadcast targets for a transmission initiated by `origin_uid`.
///
/// Safe to call while `origin_uid`'s [`SessionPanel`] is mutably borrowed (`&mut self`): never
/// reads `origin_uid` through GPUI's entity lease.
pub fn resolve_targets(origin_uid: usize, cx: &App) -> BroadcastPlan {
    let Some(hub) = cx.try_global::<BroadcastHub>() else {
        return BroadcastPlan {
            origin_selected: false,
            ready_peers: Vec::new(),
            skipped_peers: 0,
        };
    };

    let origin_selected = hub.state.is_uid_selected(origin_uid);
    let peer_candidates: Vec<Entity<SessionPanel>> = hub
        .panels
        .iter()
        .filter(|(uid, _)| *uid != origin_uid && hub.state.is_uid_selected(*uid))
        .filter_map(|(_, weak)| weak.upgrade())
        .collect();

    let mut ready_peers = Vec::with_capacity(peer_candidates.len());
    let mut skipped_peers = 0usize;
    for peer in peer_candidates {
        let p = peer.read(cx);
        let connected = matches!(p.session.status(), SessionStatus::Connected);
        let transferring = p.session.is_transferring();
        if connected && !transferring {
            ready_peers.push(peer);
        } else if hub.state.mode == BroadcastMode::Selected || transferring {
            // In `AllConnected` mode, disconnected tabs are naturally not part of "All Connected",
            // whereas transferring tabs ARE connected and explicitly skipped for safety.
            skipped_peers += 1;
        }
    }

    BroadcastPlan {
        origin_selected,
        ready_peers,
        skipped_peers,
    }
}

/// Populate the shared Broadcast TX target selector dropdown menu (reused in TitleBar and TX bar).
pub fn populate_broadcast_menu(mut menu: PopupMenu, cx: &App) -> PopupMenu {
    let t = i18n::t(cx);
    let current_mode = mode(cx);
    let panels = panel_snapshots(cx);
    let connected_ready_count = panels
        .iter()
        .filter(|p| p.connected && !p.transferring)
        .count();

    let all_label = format!("{} ({connected_ready_count})", t.bcast_mode_all_connected);

    menu = menu
        .item(
            PopupMenuItem::new(t.bcast_mode_off)
                .checked(current_mode == BroadcastMode::Off)
                .on_click(|_, _, cx| {
                    set_mode(BroadcastMode::Off, cx);
                }),
        )
        .item(
            PopupMenuItem::new(all_label)
                .checked(current_mode == BroadcastMode::AllConnected)
                .on_click(|_, _, cx| {
                    set_mode(BroadcastMode::AllConnected, cx);
                }),
        );

    if !panels.is_empty() {
        menu = menu.separator();
        for info in panels {
            let status_dot = if info.transferring {
                "⇅"
            } else if info.connected {
                "●"
            } else {
                "○"
            };
            let suffix = if info.transferring {
                format!(" ({})", t.bcast_transferring_tag)
            } else if !info.connected {
                format!(" ({})", t.badge_idle)
            } else {
                String::new()
            };
            let label = format!("{status_dot} {}{suffix}", info.label);
            let uid = info.uid;
            menu = menu.item(
                PopupMenuItem::new(label)
                    .checked(info.selected)
                    .on_click(move |_, _, cx| {
                        toggle_panel_selected(uid, cx);
                    }),
            );
        }
    }

    menu
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broadcast_state_starts_off_and_supports_one_click_exclude_from_all() {
        let mut state = BroadcastState::default();
        assert_eq!(state.mode, BroadcastMode::Off);
        assert!(!state.is_uid_selected(1));

        // Quick-toggle from Off enters AllConnected.
        assert_eq!(state.toggle_quick(&[1, 2, 3]), BroadcastMode::AllConnected);
        assert!(state.is_uid_selected(1));
        assert!(state.is_uid_selected(2));
        assert!(state.is_uid_selected(3));

        // Unchecking tab 2 while in AllConnected switches cleanly to Selected {1, 3}.
        state.toggle_panel(2, &[1, 2, 3]);
        assert_eq!(state.mode, BroadcastMode::Selected);
        assert!(state.is_uid_selected(1));
        assert!(!state.is_uid_selected(2));
        assert!(state.is_uid_selected(3));

        // Quick-toggle remembers Selected {1, 3} across Off -> On!
        assert_eq!(state.toggle_quick(&[1, 2, 3]), BroadcastMode::Off);
        assert!(!state.is_uid_selected(1));
        assert_eq!(state.toggle_quick(&[1, 2, 3]), BroadcastMode::Selected);
        assert!(state.is_uid_selected(1));
        assert!(!state.is_uid_selected(2));
        assert!(state.is_uid_selected(3));

        // Closing selected tabs until empty automatically returns to Off.
        state.remove_panel(1);
        assert_eq!(state.mode, BroadcastMode::Selected);
        state.remove_panel(3);
        assert_eq!(state.mode, BroadcastMode::Off);

        // Next quick-toggle falls back cleanly to AllConnected because Selected is empty.
        assert_eq!(state.toggle_quick(&[2]), BroadcastMode::AllConnected);
    }

    #[test]
    fn broadcast_state_toggling_single_panel_from_off_selects_and_unselects_cleanly() {
        let mut state = BroadcastState::default();
        state.toggle_panel(10, &[10, 20]);
        assert_eq!(state.mode, BroadcastMode::Selected);
        assert!(state.is_uid_selected(10));
        assert!(!state.is_uid_selected(20));

        // Unchecking the only selected tab returns to Off.
        state.toggle_panel(10, &[10, 20]);
        assert_eq!(state.mode, BroadcastMode::Off);
    }
}
