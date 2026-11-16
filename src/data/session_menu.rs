//! Session actions and their failure notifications. The panel event loop only starts the worker.

use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

use crate::data::strings::Strings;
use crate::log;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action { Suspend, Logout, Reboot, Shutdown }

impl Action {
    pub const ALL: [Action; 4] = [Action::Suspend, Action::Logout, Action::Reboot, Action::Shutdown];

    pub fn name(self) -> &'static str {
        match self { Self::Suspend => "suspend", Self::Logout => "logout", Self::Reboot => "reboot", Self::Shutdown => "shutdown" }
    }
    pub fn icons(self) -> (&'static str, &'static str) {
        match self {
            Self::Suspend => ("system-suspend-symbolic", "media-playback-pause-symbolic"),
            Self::Logout => ("system-log-out-symbolic", "system-log-out-symbolic"),
            Self::Reboot => ("system-reboot-symbolic", "system-reboot-symbolic"),
            Self::Shutdown => ("system-shutdown-symbolic", "system-shutdown-symbolic"),
        }
    }
    /// The row's command. The three that end the session go through Plasma's session manager (`org.kde.Shutdown`), which closes
    /// the session first: a program with an unsaved document asks about it and may cancel. `--print-reply` makes `dbus-send`
    /// wait for the answer and exit 1 when the call was refused or nobody owns the name.
    pub fn argv(self) -> Vec<String> {
        let shutdown = |method: &str| -> Vec<String> {
            ["dbus-send", "--session", "--type=method_call", "--print-reply", "--dest=org.kde.Shutdown", "/Shutdown"].into_iter().map(String::from)
                .chain([format!("org.kde.Shutdown.{method}")]).collect()
        };
        match self {
            Self::Suspend => vec!["systemctl".into(), "suspend".into()],
            Self::Logout => shutdown("logout"),
            Self::Reboot => shutdown("logoutAndReboot"),
            Self::Shutdown => shutdown("logoutAndShutdown"),
        }
    }
}

fn outcome(action: Action, result: Result<(i32, String), String>, strings: &Strings) -> Option<(String, String)> {
    let body = match result {
        Ok((0, _)) => return None,
        // `detail = stderr.strip()`, then `detail[-300:]`
        Ok((_, stderr)) => {
            let detail: Vec<char> = stderr.trim().chars().collect();
            detail[detail.len().saturating_sub(300)..].iter().collect()
        }
        Err(error) => error,
    };
    let title = format!("{}: {}", strings.t("menu.session.failed"), strings.t(&format!("menu.session.{}", action.name())));
    Some((title, body))
}

fn execute(action: Action) -> Result<(i32, String), String> {
    let argv = action.argv();
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    // SAFETY: the child calls only the async-signal-safe setsid syscall before exec.
    unsafe { command.pre_exec(|| rustix::process::setsid().map(|_| ()).map_err(Into::into)); }
    let output = command.output().map_err(|e| e.to_string())?;
    Ok((output.status.code().unwrap_or(-1), String::from_utf8_lossy(&output.stderr).into_owned()))
}

/// Start the row's command on its own thread and tell the person when it did not work. Returns at once.
pub fn run(action: Action) {
    let started = std::thread::Builder::new().name("session-menu".into()).spawn(move || {
        let result = execute(action);
        let strings = Strings::load(&|key| std::env::var(key).ok());
        let Some((title, body)) = outcome(action, result, &strings) else { return };
        match crate::dbus::connect_session() {
            Ok(bus) => {
                if let Err(e) = crate::dbus::notify_person::send(&bus, &title, &body) {
                    log::warn("session-menu-notify-failed", &[("action", action.name()), ("error", &e.to_string())]);
                }
            }
            Err(e) => log::warn("session-menu-bus-failed", &[("action", action.name()), ("error", &e.to_string())]),
        }
    });
    if let Err(e) = started { log::warn("session-menu-thread-failed", &[("action", action.name()), ("error", &e.to_string())]); }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argv_and_icons() {
        assert_eq!(Action::Suspend.argv(), ["systemctl", "suspend"]);
        for (action, method) in [(Action::Logout, "logout"), (Action::Reboot, "logoutAndReboot"), (Action::Shutdown, "logoutAndShutdown")] {
            assert_eq!(action.argv(), ["dbus-send", "--session", "--type=method_call", "--print-reply", "--dest=org.kde.Shutdown", "/Shutdown", &format!("org.kde.Shutdown.{method}")]);
        }
        assert_eq!(Action::Suspend.icons(), ("system-suspend-symbolic", "media-playback-pause-symbolic"));
        for action in [Action::Logout, Action::Reboot, Action::Shutdown] { assert_eq!(action.icons().0, action.icons().1); }
    }

    #[test]
    fn failure_notification() {
        let strings = Strings::english();
        assert_eq!(outcome(Action::Suspend, Ok((0, "ignored".into())), &strings), None);
        let (title, body) = outcome(Action::Logout, Ok((1, "  broken  \n".into())), &strings).expect("failure");
        assert_eq!(title, format!("{}: {}", strings.t("menu.session.failed"), strings.t("menu.session.logout")));
        assert_eq!(body, "broken");
        assert_eq!(outcome(Action::Reboot, Ok((1, "a".repeat(200) + &"b".repeat(300))), &strings).map(|(_, body)| body), Some("b".repeat(300)));
        assert_eq!(outcome(Action::Shutdown, Err("OS error".into()), &strings).map(|(_, body)| body), Some("OS error".into()));
    }
}
