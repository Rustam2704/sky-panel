//! Every screen KWin knows, switched-off ones included: `kde_output_device_registry_v2`.
//!
//! `wl_output` lists the enabled outputs only. KWin publishes every connected output (enabled or not) through the output device
//! registry, and that is the owner of the state "which screens exist": nothing is parsed from sysfs or `kscreen-doctor`. The
//! protocol is only listened to (no `kde_output_management_v2`).
//!
//! Wiring: the host (`App`, the settings window's `Win`) owns an [`OutputDevices`] and implements [`OutputDevicesHost`]; its
//! `Dispatch2` blanket (`smithay_client_toolkit::delegate_dispatch2!`) routes the registry, the devices and the modes through
//! the `Dispatch2` impls below, so no separate delegate macro is needed.
//!
//! Folding: the events of a device are folded into a pending copy and committed on the device's `done` (the protocol's atomic
//! update). The folding lives in the pure [`Table`], tested without a compositor.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use smithay_client_toolkit::dispatch2::Dispatch2;
use wayland_client::backend::ObjectData;
use wayland_client::globals::GlobalList;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};

use super::protocols::output_device::client::kde_output_device_mode_v2::{self, KdeOutputDeviceModeV2};
use super::protocols::output_device::client::kde_output_device_registry_v2::{self, KdeOutputDeviceRegistryV2};
use super::protocols::output_device::client::kde_output_device_v2::{self, KdeOutputDeviceV2};

/// First version with the registry; the global is advertised at 26.
const VERSIONS: std::ops::RangeInclusive<u32> = 21..=26;
/// `kde_output_device_mode_v2.release` exists since this version.
const MODE_RELEASE_SINCE: u32 = 26;

/// One screen as KWin describes it, after the device's last `done`.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct OutputDevice {
    /// the connector name (`eDP-1`, `DP-1`)
    pub name: String,
    pub enabled: bool,
    pub make: String,
    pub model: String,
    /// physical size in millimetres
    pub physical_mm: (i32, i32),
    /// position in the compositor space
    pub position: (i32, i32),
    /// size in logical pixels: the current mode divided by the scale, swapped for 90/270 degrees; (0, 0) while the device has no
    /// current mode (KWin sends `current_mode` for enabled outputs only)
    pub logical_size: (i32, i32),
}

/// The registry binding and what the devices said.
pub struct OutputDevices {
    _registry: KdeOutputDeviceRegistryV2,
    table: Table,
}

/// The host of an [`OutputDevices`]: its state type gets the `Dispatch2` impls below.
pub trait OutputDevicesHost:
    Dispatch<KdeOutputDeviceRegistryV2, RegistryData>
    + Dispatch<KdeOutputDeviceV2, DeviceData>
    + Dispatch<KdeOutputDeviceModeV2, ModeData>
    + Sized
    + 'static
{
    /// `None` while the global is not bound (no event can arrive then)
    fn output_devices(&mut self) -> Option<&mut OutputDevices>;
}

impl OutputDevices {
    /// Binds the registry (versions 21 to 26); `None` when KWin does not advertise it.
    pub fn bind<D: OutputDevicesHost>(globals: &GlobalList, qh: &QueueHandle<D>) -> Option<Self> {
        let registry = globals.bind::<KdeOutputDeviceRegistryV2, D, _>(qh, VERSIONS, RegistryData).ok()?;
        Some(OutputDevices { _registry: registry, table: Table::default() })
    }

    /// The committed devices (after their `done`), sorted by name.
    pub fn devices(&self) -> Vec<OutputDevice> {
        self.table.list()
    }
}

// ---------------------------------------------------------------------------------------------------- pure folding

/// What a device's events say, in the form the table folds.
#[derive(Clone, Debug, PartialEq)]
pub enum Fold {
    Geometry { position: (i32, i32), physical_mm: (i32, i32), make: String, model: String, transform: u32 },
    CurrentMode(u32),
    Scale(f64),
    Enabled(bool),
    Name(String),
}

#[derive(Clone, Debug, PartialEq)]
struct Raw {
    name: Option<String>,
    enabled: bool,
    make: String,
    model: String,
    physical_mm: (i32, i32),
    position: (i32, i32),
    transform: u32,
    /// "if it is not sent, the client should assume a scale of 1"
    scale: f64,
    current_mode: Option<u32>,
}

impl Default for Raw {
    fn default() -> Raw {
        Raw {
            name: None,
            enabled: false,
            make: String::new(),
            model: String::new(),
            physical_mm: (0, 0),
            position: (0, 0),
            transform: 0,
            scale: 1.0,
            current_mode: None,
        }
    }
}

impl Raw {
    fn apply(&mut self, fold: Fold) {
        match fold {
            Fold::Geometry { position, physical_mm, make, model, transform } => {
                self.position = position;
                self.physical_mm = physical_mm;
                self.make = make;
                self.model = model;
                self.transform = transform;
            }
            Fold::CurrentMode(mode) => self.current_mode = Some(mode),
            Fold::Scale(scale) => self.scale = scale,
            Fold::Enabled(enabled) => self.enabled = enabled,
            Fold::Name(name) => self.name = Some(name),
        }
    }
}

struct Slot {
    pending: Raw,
    committed: Option<OutputDevice>,
}

struct ModeInfo {
    device: u32,
    size: Option<(i32, i32)>,
}

/// The devices by protocol id (a device's pending copy and its committed state) and the mode sizes by mode id.
#[derive(Default)]
pub struct Table {
    devices: BTreeMap<u32, Slot>,
    modes: HashMap<u32, ModeInfo>,
}

impl Table {
    pub fn device_born(&mut self, id: u32) {
        self.devices.insert(id, Slot { pending: Raw::default(), committed: None });
    }

    pub fn fold(&mut self, id: u32, fold: Fold) {
        if let Some(slot) = self.devices.get_mut(&id) {
            slot.pending.apply(fold);
        }
    }

    /// The device's `done`: the pending copy becomes the committed state. A device without a name is not listed (none is
    /// committed).
    pub fn done(&mut self, id: u32) {
        let modes = &self.modes;
        let Some(slot) = self.devices.get_mut(&id) else { return };
        let raw = &slot.pending;
        let Some(name) = raw.name.clone() else { return };
        let size = raw.current_mode.and_then(|m| modes.get(&m)).and_then(|m| m.size).unwrap_or((0, 0));
        slot.committed = Some(OutputDevice {
            name,
            enabled: raw.enabled,
            make: raw.make.clone(),
            model: raw.model.clone(),
            physical_mm: raw.physical_mm,
            position: raw.position,
            logical_size: logical_size(size, raw.scale, raw.transform),
        });
    }

    /// The device's `removed`: it and its modes go.
    pub fn removed(&mut self, id: u32) {
        self.devices.remove(&id);
        self.modes.retain(|_, m| m.device != id);
    }

    pub fn mode_born(&mut self, device: u32, mode: u32) {
        self.modes.insert(mode, ModeInfo { device, size: None });
    }

    pub fn mode_size(&mut self, mode: u32, width: i32, height: i32) {
        if let Some(m) = self.modes.get_mut(&mode) {
            m.size = Some((width, height));
        }
    }

    pub fn mode_removed(&mut self, mode: u32) {
        self.modes.remove(&mode);
    }

    /// The committed devices, sorted by name.
    pub fn list(&self) -> Vec<OutputDevice> {
        let mut all: Vec<OutputDevice> = self.devices.values().filter_map(|s| s.committed.clone()).collect();
        all.sort_by(|a, b| a.name.cmp(&b.name));
        all
    }
}

/// The mode's pixel size over the scale, width and height swapped for the 90 and 270 degree transforms (also the flipped
/// ones: the enum's low two bits), rounded. A zero or broken scale counts as 1.
fn logical_size(mode: (i32, i32), scale: f64, transform: u32) -> (i32, i32) {
    let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    let (w, h) = if transform & 1 == 1 { (mode.1, mode.0) } else { mode };
    ((f64::from(w) / scale).round() as i32, (f64::from(h) / scale).round() as i32)
}

// ------------------------------------------------------------------------------------------------------- dispatch

/// User data of the registry.
pub struct RegistryData;
/// User data of a device.
pub struct DeviceData;
/// User data of a mode.
pub struct ModeData;

impl<D: OutputDevicesHost> Dispatch2<KdeOutputDeviceRegistryV2, D> for RegistryData {
    fn event(&self, host: &mut D, _: &KdeOutputDeviceRegistryV2, event: kde_output_device_registry_v2::Event, _: &Connection, _: &QueueHandle<D>) {
        if let kde_output_device_registry_v2::Event::Output { output } = event
            && let Some(devices) = host.output_devices()
        {
            devices.table.device_born(output.id().protocol_id());
        }
    }

    fn event_created_child(_opcode: u16, qh: &QueueHandle<D>) -> Arc<dyn ObjectData> {
        // `output(new_id)` is the only event of the registry that creates an object
        qh.make_data::<KdeOutputDeviceV2, _>(DeviceData)
    }
}

impl<D: OutputDevicesHost> Dispatch2<KdeOutputDeviceV2, D> for DeviceData {
    fn event(&self, host: &mut D, device: &KdeOutputDeviceV2, event: kde_output_device_v2::Event, _: &Connection, _: &QueueHandle<D>) {
        use kde_output_device_v2::Event;
        let Some(devices) = host.output_devices() else { return };
        let id = device.id().protocol_id();
        match event {
            Event::Geometry { x, y, physical_width, physical_height, make, model, transform, .. } => {
                let transform = transform as u32;
                devices.table.fold(
                    id,
                    Fold::Geometry { position: (x, y), physical_mm: (physical_width, physical_height), make, model, transform },
                );
            }
            Event::Mode { mode } => devices.table.mode_born(id, mode.id().protocol_id()),
            Event::CurrentMode { mode } => devices.table.fold(id, Fold::CurrentMode(mode.id().protocol_id())),
            Event::Scale { factor } => devices.table.fold(id, Fold::Scale(factor)),
            Event::Enabled { enabled } => devices.table.fold(id, Fold::Enabled(enabled != 0)),
            Event::Name { name } => devices.table.fold(id, Fold::Name(name)),
            Event::Done => devices.table.done(id),
            Event::Removed => {
                devices.table.removed(id);
                device.release();
            }
            _ => {}
        }
    }

    fn event_created_child(_opcode: u16, qh: &QueueHandle<D>) -> Arc<dyn ObjectData> {
        // `mode(new_id)` is the only event of the device that creates an object
        qh.make_data::<KdeOutputDeviceModeV2, _>(ModeData)
    }
}

impl<D: OutputDevicesHost> Dispatch2<KdeOutputDeviceModeV2, D> for ModeData {
    fn event(&self, host: &mut D, mode: &KdeOutputDeviceModeV2, event: kde_output_device_mode_v2::Event, _: &Connection, _: &QueueHandle<D>) {
        use kde_output_device_mode_v2::Event;
        let Some(devices) = host.output_devices() else { return };
        match event {
            Event::Size { width, height } => devices.table.mode_size(mode.id().protocol_id(), width, height),
            Event::Removed => {
                devices.table.mode_removed(mode.id().protocol_id());
                if mode.version() >= MODE_RELEASE_SINCE {
                    mode.release();
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geometry(x: i32, y: i32, w: i32, h: i32, transform: u32) -> Fold {
        Fold::Geometry { position: (x, y), physical_mm: (w, h), make: "M".into(), model: "X".into(), transform }
    }

    /// a device announced the way KWin does: geometry, mode, name, enabled, current mode, scale
    fn announce(t: &mut Table, dev: u32, name: &str, mode: u32, size: (i32, i32), scale: f64) {
        t.device_born(dev);
        t.fold(dev, geometry(0, 0, 340, 100, 0));
        t.mode_born(dev, mode);
        t.mode_size(mode, size.0, size.1);
        t.fold(dev, Fold::Name(name.into()));
        t.fold(dev, Fold::Enabled(true));
        t.fold(dev, Fold::CurrentMode(mode));
        t.fold(dev, Fold::Scale(scale));
    }

    #[test]
    fn nothing_is_listed_before_done() {
        let mut t = Table::default();
        announce(&mut t, 1, "eDP-1", 10, (2880, 1800), 1.0);
        assert!(t.list().is_empty());
        t.done(1);
        let list = t.list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "eDP-1");
        assert!(list[0].enabled);
        assert_eq!(list[0].logical_size, (2880, 1800));
        assert_eq!(list[0].physical_mm, (340, 100));
    }

    #[test]
    fn a_change_shows_only_after_the_next_done() {
        let mut t = Table::default();
        announce(&mut t, 1, "DP-2", 10, (1920, 1080), 1.0);
        t.done(1);
        t.fold(1, Fold::Enabled(false));
        t.fold(1, geometry(5, 6, 340, 100, 0));
        assert!(t.list()[0].enabled, "pending changes are invisible");
        assert_eq!(t.list()[0].position, (0, 0));
        t.done(1);
        assert!(!t.list()[0].enabled);
        assert_eq!(t.list()[0].position, (5, 6));
    }

    #[test]
    fn a_mode_switch_changes_the_logical_size() {
        let mut t = Table::default();
        announce(&mut t, 1, "DP-2", 10, (1920, 1080), 1.0);
        t.done(1);
        t.mode_born(1, 11);
        t.mode_size(11, 2560, 1440);
        t.fold(1, Fold::CurrentMode(11));
        t.done(1);
        assert_eq!(t.list()[0].logical_size, (2560, 1440));
        t.mode_removed(10);
        t.done(1);
        assert_eq!(t.list()[0].logical_size, (2560, 1440));
    }

    #[test]
    fn scale_2_25_gives_the_logical_size() {
        let mut t = Table::default();
        announce(&mut t, 1, "eDP-1", 10, (3840, 2400), 2.25);
        t.done(1);
        // 1706.67 x 1066.67
        assert_eq!(t.list()[0].logical_size, (1707, 1067));
    }

    #[test]
    fn a_quarter_turn_swaps_width_and_height() {
        assert_eq!(logical_size((1920, 1080), 1.0, 1), (1080, 1920));
        assert_eq!(logical_size((1920, 1080), 2.0, 3), (540, 960));
        assert_eq!(logical_size((1920, 1080), 1.0, 2), (1920, 1080));
        assert_eq!(logical_size((1920, 1080), 1.0, 5), (1080, 1920), "flipped_90 swaps too");
        assert_eq!(logical_size((1920, 1080), 0.0, 0), (1920, 1080), "a broken scale counts as 1");
    }

    #[test]
    fn a_disabled_device_without_a_mode_is_listed_with_no_size() {
        let mut t = Table::default();
        t.device_born(2);
        t.fold(2, geometry(213, 2040, 340, 100, 0));
        t.fold(2, Fold::Name("DP-1".into()));
        t.fold(2, Fold::Enabled(false));
        t.done(2);
        let list = t.list();
        assert_eq!(list.len(), 1);
        assert!(!list[0].enabled);
        assert_eq!(list[0].position, (213, 2040));
        assert_eq!(list[0].logical_size, (0, 0));
    }

    #[test]
    fn removed_drops_the_device_and_its_modes() {
        let mut t = Table::default();
        announce(&mut t, 1, "DP-2", 10, (1920, 1080), 1.0);
        announce(&mut t, 2, "eDP-1", 20, (2880, 1800), 1.0);
        t.done(1);
        t.done(2);
        assert_eq!(t.list().len(), 2);
        t.removed(1);
        let list = t.list();
        assert_eq!(list.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["eDP-1"]);
        assert!(!t.modes.contains_key(&10));
        assert!(t.modes.contains_key(&20));
        // events of a dropped device are ignored
        t.fold(1, Fold::Enabled(false));
        t.done(1);
        assert_eq!(t.list().len(), 1);
    }

    #[test]
    fn a_nameless_device_stays_hidden_and_the_list_is_sorted() {
        let mut t = Table::default();
        t.device_born(1);
        t.fold(1, Fold::Enabled(true));
        t.done(1);
        assert!(t.list().is_empty());
        announce(&mut t, 2, "eDP-1", 10, (100, 100), 1.0);
        announce(&mut t, 3, "DP-1", 11, (100, 100), 1.0);
        t.done(2);
        t.done(3);
        assert_eq!(t.list().iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["DP-1", "eDP-1"]);
        t.fold(1, Fold::Name("HDMI-A-1".into()));
        t.done(1);
        assert_eq!(t.list().len(), 3);
    }
}
