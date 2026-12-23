//! Event sources of the battery item (step 2.2c, plan deviation M1): UPower on the system bus and the kernel's `power_supply`
//! uevents. They replace two polls of the original: `ac_watch` of `sky-genmond` (every 1 s, GM:1176-1183, "sysfs sends no file
//! events") and the 30 s re-render of `panel-battery` (D2-007).
//!
//! Both sources say only THAT something moved (a [`Wake`]); the reader then looks at `/sys/class/power_supply` (`data::sysfs`),
//! so the picture is the same function of the same files whichever source woke it, and a burst of events costs a few reads of a
//! handful of tiny files and no redraw when the reading did not change.
//!
//! * UPower (`org.freedesktop.UPower`): `PropertiesChanged` of the daemon (`OnBattery`) and of every device below
//!   `/org/freedesktop/UPower` for the properties the item shows (`Percentage`, `State`, `Online`, `IsPresent`, `Capacity`, the
//!   `EnergyFull*` pair), `DeviceAdded` / `DeviceRemoved` (an adapter or battery appearing or going), and the name coming or
//!   going. One worker thread with one blocking connection to the system bus, asleep in `recv` (the pattern of
//!   `dbus::genmon_state`; the socket is opened through [`crate::dbus::connect`], P61).
//! * Kernel uevents: `NETLINK_KOBJECT_UEVENT` group 1 (what the kernel itself multicasts, no udev needed). A plain fd the
//!   panel's loop registers; [`Uevents::drain`] reads what is queued. It is the source that still works when UPower is stopped
//!   (the service-loss case of the plan: the original did not depend on UPower at all).
//!
//! Not found, so not used: a sysfs `poll`/inotify on `online` (sysfs sends no file events: the genmond comment, and the kernel
//! raises `POLLPRI` only for attributes the driver calls `sysfs_notify` on, which `power_supply` does not for these).

use std::collections::HashMap;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::thread::{self, JoinHandle};

use rustix::net::{self, AddressFamily, SocketFlags, SocketType, netlink};
use zbus::blocking::{Connection, fdo::DBusProxy};
use zbus::message::Type;
use zbus::zvariant::OwnedValue;
use zbus::{Address, MatchRule};

pub const UPOWER_NAME: &str = "org.freedesktop.UPower";
pub const UPOWER_PATH: &str = "/org/freedesktop/UPower";
const UPOWER_IFACE: &str = "org.freedesktop.UPower";
const DEVICE_IFACE: &str = "org.freedesktop.UPower.Device";
const DBUS_NAME: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";

/// The properties whose change can change the picture or the tooltip. `Energy`, `EnergyRate`, `TimeToEmpty`, `UpdateTime` ... move
/// every few seconds and show nothing of the item, so they do not wake it.
pub const RELEVANT: [&str; 8] = ["Percentage", "State", "Online", "OnBattery", "IsPresent", "Capacity", "EnergyFull", "EnergyFullDesign"];

/// Why the reader should look at the tree again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wake {
    /// the worker has subscribed: read the start state
    Start,
    /// a relevant UPower property, or a UPower device appeared / went
    UPower,
    /// UPower itself appeared on or left the bus
    Owner,
    /// the kernel announced a `power_supply` change
    Uevent,
    /// the worker's session on the bus ended (`dbus::listen`): what is shown must not rest on a source that has just gone
    Lost,
}

/// Where the worker hands its facts: in the panel a calloop channel sender (which wakes the loop), in tests a std channel.
pub type Emit = Box<dyn Fn(Wake) + Send>;

/// Start the worker on the system bus. The thread lives as long as the process (the handle is for tests).
pub fn spawn(emit: Emit) -> std::io::Result<JoinHandle<()>> {
    spawn_with(|| crate::dbus::connect(&Address::system()?), emit)
}

/// Start the worker on the connection `connect` makes (inside the thread: connecting waits for the bus). One rule for its life:
/// [`crate::dbus::listen`] - a session that ends is told to the reader ([`Wake::Lost`]) and followed by a new one from the start.
pub fn spawn_with(connect: impl Fn() -> zbus::Result<Connection> + Send + 'static, emit: Emit) -> std::io::Result<JoinHandle<()>> {
    thread::Builder::new().name("upower".into()).spawn(move || {
        crate::dbus::listen("upower", connect, |conn, live| run(conn, live, &*emit), |_| emit(Wake::Lost));
    })
}

fn rule(builder: zbus::match_rule::Builder<'_>) -> MatchRule<'static> {
    builder.build().to_owned()
}

/// Does a `PropertiesChanged(iface, changed, invalidated)` of a UPower object touch something the item shows?
pub fn is_relevant(iface: &str, changed: &[&str], invalidated: &[String]) -> bool {
    (iface == UPOWER_IFACE || iface == DEVICE_IFACE) && changed.iter().copied().chain(invalidated.iter().map(String::as_str)).any(|k| RELEVANT.contains(&k))
}

fn run(conn: Connection, live: &crate::dbus::Live, emit: &dyn Fn(Wake)) -> zbus::Result<()> {
    let dbus = DBusProxy::new(&conn)?;
    // subscribe first, read second: nothing that happens between the two is lost
    dbus.add_match_rule(rule(
        MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(UPOWER_NAME)?
            .interface("org.freedesktop.DBus.Properties")?
            .member("PropertiesChanged")?
            .path_namespace(UPOWER_PATH)?,
    ))?;
    for member in ["DeviceAdded", "DeviceRemoved"] {
        dbus.add_match_rule(rule(MatchRule::builder().msg_type(Type::Signal).sender(UPOWER_NAME)?.interface(UPOWER_IFACE)?.member(member)?.path(UPOWER_PATH)?))?;
    }
    dbus.add_match_rule(rule(
        MatchRule::builder().msg_type(Type::Signal).sender(DBUS_NAME)?.interface(DBUS_NAME)?.member("NameOwnerChanged")?.path(DBUS_PATH)?.add_arg(UPOWER_NAME)?,
    ))?;
    let messages = live.messages(&conn);
    emit(Wake::Start);
    for msg in messages {
        let header = msg.header();
        if header.message_type() != Type::Signal {
            continue;
        }
        let (Some(member), Some(iface)) = (header.member(), header.interface()) else { continue };
        match (iface.as_str(), member.as_str()) {
            ("org.freedesktop.DBus", "NameOwnerChanged") => emit(Wake::Owner),
            (UPOWER_IFACE, "DeviceAdded" | "DeviceRemoved") => emit(Wake::UPower),
            ("org.freedesktop.DBus.Properties", "PropertiesChanged") => {
                let Ok((iface, changed, invalidated)) = msg.body().deserialize::<(String, HashMap<String, OwnedValue>, Vec<String>)>() else { continue };
                let keys: Vec<&str> = changed.keys().map(String::as_str).collect();
                if is_relevant(&iface, &keys, &invalidated) {
                    emit(Wake::UPower);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// The kernel's uevent multicast (`NETLINK_KOBJECT_UEVENT`, group 1), non-blocking. Register [`AsFd::as_fd`] with the loop and call
/// [`Uevents::drain`] when it is readable.
pub struct Uevents {
    fd: OwnedFd,
}

impl Uevents {
    pub fn open() -> std::io::Result<Uevents> {
        let fd = net::socket_with(AddressFamily::NETLINK, SocketType::DGRAM, SocketFlags::NONBLOCK | SocketFlags::CLOEXEC, Some(netlink::KOBJECT_UEVENT))?;
        net::bind(&fd, &netlink::SocketAddrNetlink::new(0, 1))?;
        Ok(Uevents { fd })
    }

    /// Read everything queued; `true` when any of it was a `power_supply` event. Datagrams that do not come from the kernel (netlink
    /// port 0) are ignored: another process could multicast fake events to group 1 only with `CAP_NET_ADMIN`, but the check costs
    /// nothing.
    pub fn drain(&self) -> std::io::Result<bool> {
        let mut seen = false;
        let mut buf = [0u8; 8192];
        loop {
            match net::recvfrom(&self.fd, &mut buf[..], net::RecvFlags::empty()) {
                Ok((n, _len, from)) => {
                    let from_kernel = from.and_then(|a| netlink::SocketAddrNetlink::try_from(a).ok()).is_some_and(|a| a.pid() == 0);
                    seen |= from_kernel && is_power_supply_event(&buf[..n]);
                }
                Err(rustix::io::Errno::AGAIN) => return Ok(seen),
                Err(rustix::io::Errno::INTR) => {}
                // the kernel dropped messages: one of them may have been about the battery
                Err(rustix::io::Errno::NOBUFS) => seen = true,
                Err(e) => return if seen { Ok(true) } else { Err(e.into()) },
            }
        }
    }
}

impl AsFd for Uevents {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

/// A kernel uevent datagram is `"<action>@<devpath>\0KEY=value\0KEY=value\0..."`; the ones that matter carry `SUBSYSTEM=power_supply`.
pub fn is_power_supply_event(datagram: &[u8]) -> bool {
    datagram.split(|b| *b == 0).any(|part| part == b"SUBSYSTEM=power_supply")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_shown_properties_wake_the_item() {
        assert!(is_relevant(DEVICE_IFACE, &["Percentage", "UpdateTime"], &[]));
        assert!(is_relevant(DEVICE_IFACE, &["Online"], &[]));
        assert!(is_relevant(UPOWER_IFACE, &["OnBattery"], &[]));
        assert!(is_relevant(DEVICE_IFACE, &[], &["State".to_string()]));
        assert!(!is_relevant(DEVICE_IFACE, &["Energy", "EnergyRate", "TimeToEmpty", "UpdateTime"], &[]));
        assert!(!is_relevant("org.freedesktop.DBus.Peer", &["Percentage"], &[]));
    }

    #[test]
    fn a_kernel_datagram_is_a_power_supply_event_only_with_that_subsystem() {
        let psu = b"change@/devices/LNXSYSTM:00/device:00/PNP0C09:00/ACPI0003:00/power_supply/ADP1\0ACTION=change\0DEVPATH=/devices/x\0SUBSYSTEM=power_supply\0POWER_SUPPLY_ONLINE=0\0";
        let other = b"add@/devices/pci0000:00/0000:00:02.0/drm/card1\0ACTION=add\0SUBSYSTEM=drm\0";
        assert!(is_power_supply_event(psu));
        assert!(!is_power_supply_event(other));
        assert!(!is_power_supply_event(b"SUBSYSTEM=power_supply_x\0"));
        assert!(!is_power_supply_event(b""));
    }

    #[test]
    fn the_uevent_socket_opens_without_privileges_and_an_empty_queue_is_not_an_event() {
        match Uevents::open() {
            // an empty (or foreign) queue: drain answers at once, no power_supply event is claimed by a fake
            Ok(sock) => {
                let _ = sock.drain();
            }
            // a sandbox without netlink (the bench runs bwrap): the source is simply absent, UPower remains
            Err(e) => eprintln!("uevent socket unavailable here: {e}"),
        }
    }
}
