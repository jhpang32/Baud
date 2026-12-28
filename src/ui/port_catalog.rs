use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::{App, AppContext as _, Context, Entity, Global, SharedString};

use crate::core::serial::{PortDescriptor, enumerate_serial_ports};

/// Background hot-plug polling interval (runs strictly off the GPUI UI thread).
const PORT_POLL_INTERVAL: Duration = Duration::from_millis(1500);

/// Summary of the most recent hot-plug port list change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PortDiff {
    pub added: Vec<SharedString>,
    pub removed: Vec<SharedString>,
}

/// Normalize OS port names for exclusive ownership checks (`COM4` == `com4` on Windows).
fn normalize_port_key(port_name: &str) -> String {
    #[cfg(windows)]
    {
        port_name.trim().to_ascii_uppercase()
    }
    #[cfg(not(windows))]
    {
        port_name.trim().to_owned()
    }
}

/// RAII lease representing exclusive in-app ownership of a physical serial port by one session tab.
///
/// Automatically releases the port when dropped (on disconnect, open error, or closing the tab).
#[derive(Debug)]
pub struct PortLease {
    registry: Arc<Mutex<HashMap<String, usize>>>,
    key: String,
    panel_uid: usize,
}

impl Drop for PortLease {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.registry.lock()
            && guard.get(&self.key).copied() == Some(self.panel_uid)
        {
            guard.remove(&self.key);
        }
    }
}

/// Shared reactive catalog of available physical serial ports plus exclusive in-app port leases,
/// updated automatically off-thread when USB-UART devices are plugged or unplugged.
pub struct PortCatalog {
    ports: Vec<PortDescriptor>,
    last_diff: PortDiff,
    revision: u64,
    initial_scan_done: bool,
    active_ports: Arc<Mutex<HashMap<String, usize>>>,
}

impl PortCatalog {
    fn new(initial_ports: Vec<PortDescriptor>, initial_scan_done: bool) -> Self {
        Self {
            ports: initial_ports,
            last_diff: PortDiff::default(),
            revision: 0,
            initial_scan_done,
            active_ports: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    #[inline]
    pub fn ports(&self) -> &[PortDescriptor] {
        &self.ports
    }

    #[inline]
    pub fn last_diff(&self) -> &PortDiff {
        &self.last_diff
    }

    #[inline]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Try to exclusively claim `port_name` for `panel_uid`.
    /// Returns `Err(owner_panel_uid)` if another session tab currently holds this port.
    pub fn try_claim(
        &self,
        port_name: &str,
        panel_uid: usize,
    ) -> Result<PortLease, usize> {
        let key = normalize_port_key(port_name);
        let mut guard = self.active_ports.lock().expect("active ports lock poisoned");
        if let Some(&owner) = guard.get(&key)
            && owner != panel_uid
        {
            return Err(owner);
        }
        guard.insert(key.clone(), panel_uid);
        Ok(PortLease {
            registry: Arc::clone(&self.active_ports),
            key,
            panel_uid,
        })
    }

    /// Returns the owning `panel_uid` if `port_name` is currently held by any open session tab.
    pub fn owner_of(&self, port_name: &str) -> Option<usize> {
        let key = normalize_port_key(port_name);
        self.active_ports
            .lock()
            .expect("active ports lock poisoned")
            .get(&key)
            .copied()
    }

    /// Apply a freshly enumerated port snapshot; returns `true` only if the list changed.
    fn apply_snapshot(&mut self, next_ports: Vec<PortDescriptor>, cx: &mut Context<Self>) -> bool {
        let first_scan = !self.initial_scan_done;
        self.initial_scan_done = true;
        if self.ports == next_ports {
            return false;
        }
        self.last_diff = if first_scan {
            PortDiff::default()
        } else {
            compute_port_diff(&self.ports, &next_ports)
        };
        self.ports = next_ports;
        self.revision = self.revision.wrapping_add(1);
        cx.notify();
        true
    }
}

struct GlobalPortCatalog(Entity<PortCatalog>);

impl Global for GlobalPortCatalog {}

/// Initialize the shared [`PortCatalog`] and start a single background hot-plug watcher.
///
/// The initial serial port enumeration runs immediately off the GPUI main thread so startup
/// never stalls on slow USB-Serial / Bluetooth / SetupAPI enumeration.
pub fn init(cx: &mut App) {
    let entity = cx.new(|_| PortCatalog::new(Vec::new(), false));
    cx.set_global(GlobalPortCatalog(entity.clone()));

    let weak = entity.downgrade();
    cx.spawn(async move |cx| {
        let mut first = true;
        loop {
            if !first {
                cx.background_executor().timer(PORT_POLL_INTERVAL).await;
            }
            first = false;
            let scanned = cx
                .background_executor()
                .spawn(async move { enumerate_serial_ports() })
                .await;

            let updated = weak.update(cx, |catalog, cx| {
                catalog.apply_snapshot(scanned, cx);
            });
            if updated.is_err() {
                break;
            }
        }
    })
    .detach();
}

/// Initialize a deterministic [`PortCatalog`] for headless UI tests without spawning the
/// background OS serial-port hot-plug poller.
#[cfg(test)]
pub(crate) fn init_for_test(initial_ports: Vec<PortDescriptor>, cx: &mut App) -> Entity<PortCatalog> {
    let entity = cx.new(|_| PortCatalog::new(initial_ports, true));
    cx.set_global(GlobalPortCatalog(entity.clone()));
    entity
}

/// Obtain a handle to the global [`PortCatalog`] entity.
pub fn global(cx: &App) -> Entity<PortCatalog> {
    cx.global::<GlobalPortCatalog>().0.clone()
}

/// Check if `port_name` is currently claimed by any session tab.
pub fn is_port_in_use(port_name: &str, cx: &App) -> bool {
    cx.try_global::<GlobalPortCatalog>()
        .and_then(|g| g.0.read(cx).owner_of(port_name))
        .is_some()
}

/// Check if `port_name` is currently claimed by a *different* session tab.
pub fn is_port_in_use_by_other(port_name: &str, panel_uid: usize, cx: &App) -> bool {
    cx.try_global::<GlobalPortCatalog>()
        .and_then(|g| g.0.read(cx).owner_of(port_name))
        .is_some_and(|owner| owner != panel_uid)
}

/// Notify all observing session panels that port ownership leases changed.
pub fn notify_leases_changed(cx: &mut App) {
    if let Some(catalog) = cx.try_global::<GlobalPortCatalog>().map(|g| g.0.clone()) {
        catalog.update(cx, |_, cx| cx.notify());
    }
}

/// Trigger an immediate off-thread rescan (used by the manual Refresh button).
pub fn refresh_now(cx: &mut App) {
    let weak = global(cx).downgrade();
    cx.spawn(async move |cx| {
        let scanned = cx
            .background_executor()
            .spawn(async move { enumerate_serial_ports() })
            .await;
        let _ = weak.update(cx, |catalog, cx| {
            catalog.apply_snapshot(scanned, cx);
        });
    })
    .detach();
}

fn compute_port_diff(old: &[PortDescriptor], new: &[PortDescriptor]) -> PortDiff {
    let old_names: HashSet<&str> = old.iter().map(|p| p.port_name.as_ref()).collect();
    let new_names: HashSet<&str> = new.iter().map(|p| p.port_name.as_ref()).collect();

    let added = new
        .iter()
        .filter(|p| !old_names.contains(p.port_name.as_ref()))
        .map(|p| p.port_name.clone())
        .collect();

    let removed = old
        .iter()
        .filter(|p| !new_names.contains(p.port_name.as_ref()))
        .map(|p| p.port_name.clone())
        .collect();

    PortDiff { added, removed }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_added_and_removed_physical_ports() {
        let old = vec![PortDescriptor::from_physical(String::from("COM3"), None)];
        let new = vec![
            PortDescriptor::from_physical(
                String::from("COM4"),
                Some(String::from("USB-Enhanced-SERIAL-A CH344 (COM4)")),
            ),
            PortDescriptor::from_physical(
                String::from("COM5"),
                Some(String::from("USB-Enhanced-SERIAL-B CH344 (COM5)")),
            ),
        ];

        let diff = compute_port_diff(&old, &new);
        assert_eq!(
            diff.added,
            vec![SharedString::from("COM4"), SharedString::from("COM5")]
        );
        assert_eq!(diff.removed, vec![SharedString::from("COM3")]);
    }

    #[test]
    fn port_lease_enforces_exclusive_ownership_and_releases_on_drop() {
        let catalog = PortCatalog::new(
            vec![PortDescriptor::from_physical(String::from("COM4"), None)],
            true,
        );

        let lease1 = catalog.try_claim("COM4", 1).expect("panel 1 claims COM4");
        assert_eq!(catalog.owner_of("COM4"), Some(1));

        // Another panel cannot claim the same port while lease1 is held.
        assert_eq!(catalog.try_claim("COM4", 2).unwrap_err(), 1);

        // Dropping lease1 releases the port cleanly for panel 2.
        drop(lease1);
        assert_eq!(catalog.owner_of("COM4"), None);

        let _lease2 = catalog.try_claim("COM4", 2).expect("panel 2 claims COM4");
        assert_eq!(catalog.owner_of("COM4"), Some(2));
    }
}
