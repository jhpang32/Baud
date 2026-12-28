use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::{App, AppContext as _, Entity, Global, Task};

use crate::core::config::{
    AppConfig, SavedWindowBounds, SavedWorkspaceNode, default_config_path, load_config,
    save_config_atomic,
};

const SAVE_DEBOUNCE: Duration = Duration::from_millis(300);

/// Zero-sized observable GPUI entity notified on every [`update`] so live tabs (including
/// inactive background tabs that are not currently rendered) immediately sync runtime settings
/// such as Auto-Triggers, log rotation, and quick commands.
pub struct ConfigChangeSignal;

struct GlobalConfigStore {
    path: PathBuf,
    config: AppConfig,
    dirty: bool,
    generation: u64,
    signal: Entity<ConfigChangeSignal>,
    _save_task: Option<Task<()>>,
}

impl Global for GlobalConfigStore {}

/// Load `config.toml` from disk, install the global config store, and register an
/// `on_app_quit` flush so pending debounced edits are never lost when closing Baud.
pub fn init(cx: &mut App) -> AppConfig {
    let path = default_config_path();
    let config = load_config(&path);
    let snapshot = config.clone();
    let signal = cx.new(|_| ConfigChangeSignal);

    cx.set_global(GlobalConfigStore {
        path,
        config,
        dirty: false,
        generation: 0,
        signal,
        _save_task: None,
    });

    cx.on_app_quit(|cx| {
        let pending = take_dirty_snapshot(cx);
        async move {
            if let Some((path, config)) = pending
                && let Err(err) = save_config_atomic(&path, &config)
            {
                eprintln!("Failed to flush Baud config on quit: {err:#}");
            }
        }
    })
    .detach();

    snapshot
}

/// Initialize an isolated [`GlobalConfigStore`] backed by a temporary path for headless UI tests
/// so tests never read or modify the developer's real `config.toml`.
#[cfg(test)]
pub(crate) fn init_for_test(path: PathBuf, config: AppConfig, cx: &mut App) {
    let signal = cx.new(|_| ConfigChangeSignal);
    cx.set_global(GlobalConfigStore {
        path,
        config,
        dirty: false,
        generation: 0,
        signal,
        _save_task: None,
    });
}

/// Observable GPUI entity notified whenever [`update`] mutates shared configuration.
pub fn signal(cx: &App) -> Option<Entity<ConfigChangeSignal>> {
    cx.try_global::<GlobalConfigStore>()
        .map(|store| store.signal.clone())
}

/// Read a cloned snapshot of the current in-memory configuration.
pub fn read(cx: &App) -> AppConfig {
    cx.try_global::<GlobalConfigStore>()
        .map(|store| store.config.clone())
        .unwrap_or_default()
}

/// Return the resolved on-disk path of the active `config.toml`.
pub fn config_path(cx: &App) -> PathBuf {
    cx.try_global::<GlobalConfigStore>()
        .map(|store| store.path.clone())
        .unwrap_or_else(default_config_path)
}

/// Monotonic revision counter bumped on every `update`, so sibling tabs can sync shared state.
pub fn revision(cx: &App) -> u64 {
    cx.try_global::<GlobalConfigStore>()
        .map(|store| store.generation)
        .unwrap_or(0)
}

/// Read the currently persisted window geometry snapshot without cloning the full `AppConfig`.
pub fn window_bounds(cx: &App) -> Option<SavedWindowBounds> {
    cx.try_global::<GlobalConfigStore>()
        .and_then(|store| store.config.window)
}

/// Read the currently persisted center-dock split/tab layout without cloning the full `AppConfig`.
pub fn workspace_layout(cx: &App) -> Option<SavedWorkspaceNode> {
    cx.try_global::<GlobalConfigStore>()
        .and_then(|store| store.config.workspace.clone())
}

/// Update persisted window bounds with 300ms debounced disk flush without bumping the shared
/// UI config revision (so dragging/resizing the window never forces sibling tabs to rebuild menus).
pub fn update_window_bounds(cx: &mut App, bounds: SavedWindowBounds) {
    let changed = cx
        .try_global::<GlobalConfigStore>()
        .is_some_and(|store| store.config.window != Some(bounds));
    if !changed {
        return;
    }

    {
        let store = cx.global_mut::<GlobalConfigStore>();
        store.config.window = Some(bounds);
        store.dirty = true;
    }
    schedule_quiet_save(cx);
}

/// Update persisted split-pane/tab workspace layout with 300ms debounced disk flush without
/// bumping the shared UI config revision.
pub fn update_workspace_layout(cx: &mut App, layout: SavedWorkspaceNode) {
    let changed = cx
        .try_global::<GlobalConfigStore>()
        .is_some_and(|store| store.config.workspace.as_ref() != Some(&layout));
    if !changed {
        return;
    }

    {
        let store = cx.global_mut::<GlobalConfigStore>();
        store.config.workspace = Some(layout);
        store.dirty = true;
    }
    schedule_quiet_save(cx);
}

fn schedule_quiet_save(cx: &mut App) {
    let task = cx.spawn(async move |cx| {
        cx.background_executor().timer(SAVE_DEBOUNCE).await;
        let to_write = cx.update(|cx| {
            cx.try_global::<GlobalConfigStore>()?;
            let store = cx.global_mut::<GlobalConfigStore>();
            if store.dirty {
                store.dirty = false;
                Some((store.path.clone(), store.config.clone()))
            } else {
                None
            }
        });

        if let Some((path, config)) = to_write {
            cx.background_executor()
                .spawn(async move {
                    if let Err(err) = save_config_atomic(&path, &config) {
                        eprintln!("Failed to save Baud config: {err:#}");
                    }
                })
                .await;
        }
    });

    if cx.try_global::<GlobalConfigStore>().is_some() {
        cx.global_mut::<GlobalConfigStore>()._save_task = Some(task);
    }
}

/// Mutate the global configuration in memory and schedule a 300ms debounced background write.
pub fn update(cx: &mut App, mutate: impl FnOnce(&mut AppConfig)) {
    if cx.try_global::<GlobalConfigStore>().is_none() {
        return;
    }

    let (target_gen, signal) = {
        let store = cx.global_mut::<GlobalConfigStore>();
        mutate(&mut store.config);
        store.dirty = true;
        store.generation = store.generation.wrapping_add(1);
        (store.generation, store.signal.clone())
    };
    signal.update(cx, |_, cx| cx.notify());

    let task = cx.spawn(async move |cx| {
        cx.background_executor().timer(SAVE_DEBOUNCE).await;
        let to_write = cx.update(|cx| {
            cx.try_global::<GlobalConfigStore>()?;
            let store = cx.global_mut::<GlobalConfigStore>();
            if store.dirty && store.generation == target_gen {
                store.dirty = false;
                Some((store.path.clone(), store.config.clone()))
            } else {
                None
            }
        });

        if let Some((path, config)) = to_write {
            cx.background_executor()
                .spawn(async move {
                    if let Err(err) = save_config_atomic(&path, &config) {
                        eprintln!("Failed to save Baud config: {err:#}");
                    }
                })
                .await;
        }
    });

    if cx.try_global::<GlobalConfigStore>().is_some() {
        cx.global_mut::<GlobalConfigStore>()._save_task = Some(task);
    }
}

/// Synchronously flush any pending debounced configuration edits to disk immediately
/// (used right before relaunching an updated binary so the new process never reads stale state).
pub fn flush_now(cx: &mut App) {
    if let Some((path, config)) = take_dirty_snapshot(cx)
        && let Err(err) = save_config_atomic(&path, &config)
    {
        eprintln!("Failed to flush Baud config: {err:#}");
    }
}

fn take_dirty_snapshot(cx: &mut App) -> Option<(PathBuf, AppConfig)> {
    cx.try_global::<GlobalConfigStore>()?;
    let store = cx.global_mut::<GlobalConfigStore>();
    if !store.dirty {
        return None;
    }
    store.dirty = false;
    store._save_task = None;
    Some((store.path.clone(), store.config.clone()))
}
