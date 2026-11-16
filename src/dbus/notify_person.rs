//! The panel's one way to tell the person something in words: a desktop notification (`org.freedesktop.Notifications.Notify`, the
//! server is plasmashell's). Until now a refusal of the panel (a program that did not start) was a journal line and nothing else.
//!
//! The call is sent and forgotten (`NoReplyExpected`): the caller learns neither the id nor whether the server took it, and never waits
//! for the server, which is the point: the sender is a worker thread, and a server that has not started yet (a cold login) must not
//! hold anything. The notification is not replaced later, so no id is needed (`desk-notify` is the one that replaces).

use std::collections::HashMap;

use zbus::blocking::Connection;
use zbus::message::{Flags, Message};
use zbus::zvariant::Value;

const SERVICE: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const APP: &str = "sky-panel";
const ICON: &str = "dialog-warning";
/// `urgency` hint: 0 low, 1 normal, 2 critical.
const NORMAL: u8 = 1;

/// Send one notification of normal urgency; the server's own rule decides how long it stays (`expire_timeout` -1).
pub fn send(conn: &Connection, summary: &str, body: &str) -> zbus::Result<()> {
    send_as(conn, APP, ICON, summary, body)
}

/// Send as a named application with its own icon, retaining the panel's notification defaults.
pub fn send_as(conn: &Connection, app: &str, icon: &str, summary: &str, body: &str) -> zbus::Result<()> {
    let hints: HashMap<&str, Value<'_>> = HashMap::from([("urgency", Value::U8(NORMAL))]);
    let actions: Vec<&str> = Vec::new();
    let message = Message::method_call(PATH, "Notify")?
        .destination(SERVICE)?
        .interface(SERVICE)?
        .with_flags(Flags::NoReplyExpected)?
        .build(&(app, 0u32, icon, summary, body, actions, hints, -1i32))?;
    conn.send(&message)
}
