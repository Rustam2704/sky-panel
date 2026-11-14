//! Single-instance guard for the panel process.
//!
//! Translation of `KDBusService::Unique` as plasmashell uses it for `org.kde.plasmashell`, requesting
//! the well-known bus name `org.sky.Panel`.

use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::names::BusName;

pub const NAME: &str = "org.sky.Panel";

#[derive(Debug)]
pub struct Guard {
    _conn: zbus::blocking::Connection,
}

#[derive(Debug)]
pub enum Claim {
    Ours(Guard),
    Taken { pid: Option<u32> },
}

/// `KDBusService::Unique`: ask for the name without queueing. zbus 5 turns `Exists` into `Err(Error::NameTaken)` under `DoNotQueue`, so
/// that error is the "another panel runs" answer, not a failure; its pid comes from the bus, if it tells.
pub fn claim() -> zbus::Result<Claim> {
    let conn = crate::dbus::connect_session()?;
    conn.object_server();
    match conn.request_name_with_flags(NAME, RequestNameFlags::DoNotQueue.into()) {
        Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => Ok(Claim::Ours(Guard { _conn: conn })),
        Ok(RequestNameReply::Exists | RequestNameReply::InQueue) | Err(zbus::Error::NameTaken) => {
            let pid = BusName::try_from(NAME).ok().and_then(|name| zbus::blocking::fdo::DBusProxy::new(&conn).ok()?.get_connection_unix_process_id(name).ok());
            Ok(Claim::Taken { pid })
        }
        Err(e) => Err(e),
    }
}
