//! `org.sky.KickoffHost` (review R-13, step F3b): the receiver of "plasmashell's desktop window appeared on output X".
//!
//! Why it exists: the launcher host (`dbus::plasmashell`) asks plasmashell to put a kickoff into the desktop containment of an output. A
//! cold login, or a monitor plasmashell has never seen, makes plasmashell answer `no-screen` / `no-desktop` (it has no containment for
//! that output yet), and no D-Bus signal of plasmashell says when it gets one (50-done-RV-F3.md, "R-13 research"). The event that does
//! exist is on the compositor side: `ShellCorona::addOutput` (plasma-workspace `shell/shellcorona.cpp`, v6.8.2) creates the screen's
//! containment first and shows its desktop view after it, so a desktop window of plasmashell appearing on an output means the containment
//! is there. The KWin script `sky-desktop-ready` (desktop-hosts/spectre/share/kwin/scripts/) reports that window's output name here.
//!
//! The object lives on the connection of the launcher host's own worker (the one that talks to plasmashell), not on the popup-state
//! connection: its report goes straight into the host's event queue, no second connection and no shared state, and `popupstate.rs` stays
//! the owner of `org.sky.PopupState` only. KWin's `callDBus` needs a well-known name, hence the name of its own. The name is requested
//! without flags (queued behind an owner that is still shutting down, never stealing it, as `popupstate` does for its name).
//!
//! The method is a report, not a command: the host decides (an output that already has its host is not asked again).

use zbus::blocking::Connection;

use super::plasmashell::Handle;
use crate::log;

pub const NAME: &str = "org.sky.KickoffHost";
pub const PATH: &str = "/KickoffHost";

struct Service {
    host: Handle,
}

#[zbus::interface(name = "org.sky.KickoffHost")]
impl Service {
    /// `DesktopReady(s output)`: plasmashell's desktop window appeared on the output with this connector name.
    fn desktop_ready(&self, output: String) {
        self.host.desktop_ready(&output);
    }
}

/// Flags with nothing set (`RequestNameFlags`' own `Default` is `AllowReplacement | ReplaceExisting | DoNotQueue`): `d ^ d`.
#[allow(clippy::eq_op)]
fn empty_of<F: Default + Copy + std::ops::BitXor<Output = F>>() -> F {
    let d = F::default();
    d ^ d
}

/// Serve the object, then take the name (objects first: a call that arrives the moment the name is ours finds its object).
pub fn serve(conn: &Connection, host: Handle) -> zbus::Result<()> {
    conn.object_server().at(PATH, Service { host })?;
    let reply = conn.request_name_with_flags(NAME, empty_of())?;
    log::info("kickoff-host-ready-name", &[("name", NAME), ("reply", &format!("{reply:?}"))]);
    // the desktop windows that appeared before this name existed were reported to nobody
    super::ask_kwin_script(conn, "Sky Report Desktops");
    Ok(())
}
