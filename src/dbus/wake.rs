//! The moments a network-bound worker should look again: the machine woke up (logind `PrepareForSleep(false)`) or the
//! network came back (NetworkManager `StateChanged(70)` = connected, global). Telegram: grammers 0.12 notices a dead
//! connection by its own ping and drops it, but opens a new one only on the next request (`grammers-mtsender`
//! `sender_pool.rs` `process_request`); an idle update stream makes none, these signals are the event that makes that
//! request. The weather place: where the machine is may have changed while it slept or was offline.

use std::thread::{self, JoinHandle};

use zbus::blocking::{Connection, fdo::DBusProxy};
use zbus::message::Type;
use zbus::MatchRule;

const LOGIND: &str = "org.freedesktop.login1";
const LOGIND_IFACE: &str = "org.freedesktop.login1.Manager";
const NM: &str = "org.freedesktop.NetworkManager";
/// `NM_STATE_CONNECTED_GLOBAL`.
const NM_CONNECTED_GLOBAL: u32 = 70;

/// What a signal means for the connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cue { Woke, Online }

/// Is this signal (interface, member, first argument) a moment to check the connection?
pub fn cue(iface: &str, member: &str, sleeping: Option<bool>, state: Option<u32>) -> Option<Cue> {
    match (iface, member) {
        (LOGIND_IFACE, "PrepareForSleep") if sleeping == Some(false) => Some(Cue::Woke),
        (NM, "StateChanged") if state == Some(NM_CONNECTED_GLOBAL) => Some(Cue::Online),
        _ => None,
    }
}

fn rule(builder: zbus::match_rule::Builder<'_>) -> MatchRule<'static> { builder.build().to_owned() }

fn run(conn: Connection, live: &crate::dbus::Live, on_cue: &dyn Fn(Cue) -> bool) -> zbus::Result<()> {
    let dbus = DBusProxy::new(&conn)?;
    dbus.add_match_rule(rule(MatchRule::builder().msg_type(Type::Signal).sender(LOGIND)?.interface(LOGIND_IFACE)?.member("PrepareForSleep")?))?;
    dbus.add_match_rule(rule(MatchRule::builder().msg_type(Type::Signal).sender(NM)?.interface(NM)?.member("StateChanged")?))?;
    for msg in live.messages(&conn) {
        let header = msg.header();
        let (Some(iface), Some(member)) = (header.interface(), header.member()) else { continue };
        let (iface, member) = (iface.as_str(), member.as_str());
        let body = msg.body();
        let found = cue(iface, member, body.deserialize::<bool>().ok(), body.deserialize::<u32>().ok());
        if let Some(found) = found && !on_cue(found) {
            live.owner_gone();
            return Ok(());
        }
    }
    Ok(())
}

/// One thread `name` on the system bus under [`crate::dbus::listen`]; each cue goes to `on_cue`, which answers whether
/// anyone still wants cues (`false`: the receiver is gone, the thread ends quietly). A lost bus only means no cues.
pub fn spawn(name: &'static str, on_cue: impl Fn(Cue) -> bool + Send + 'static) -> std::io::Result<JoinHandle<()>> {
    thread::Builder::new().name(name.into()).spawn(move || {
        crate::dbus::listen(name, crate::dbus::connect_system, |conn, live| run(conn, live, &on_cue), |_| {});
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wake_and_global_connectivity_are_cues_and_nothing_else() {
        assert_eq!(cue(LOGIND_IFACE, "PrepareForSleep", Some(false), None), Some(Cue::Woke));
        assert_eq!(cue(LOGIND_IFACE, "PrepareForSleep", Some(true), None), None);
        assert_eq!(cue(NM, "StateChanged", None, Some(70)), Some(Cue::Online));
        assert_eq!(cue(NM, "StateChanged", None, Some(60)), None);
        assert_eq!(cue(NM, "StateChanged", None, Some(20)), None);
        assert_eq!(cue("org.example", "StateChanged", None, Some(70)), None);
    }
}
