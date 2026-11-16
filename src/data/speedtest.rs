//! The ping menu's speed test. All blocking work happens on a detached worker thread.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::data::{clock, netq, strings::Strings};
use crate::log;

const APP: &str = "Network";
const ICON: &str = "network-wireless";

fn download_argv() -> [&'static str; 8] {
    ["curl", "-s", "-o", "/dev/null", "--max-time", "40", "-w", "%{speed_download}"]
}

fn upload_argv() -> [&'static str; 11] {
    ["curl", "-s", "-o", "/dev/null", "--max-time", "40", "-w", "%{speed_upload}", "-X", "POST", "--data-binary"]
}

const DOWNLOAD_URL: &str = "https://speed.cloudflare.com/__down?bytes=25000000";
const UPLOAD_URL: &str = "https://speed.cloudflare.com/__up";

fn download_command() -> Vec<&'static str> { download_argv().into_iter().chain([DOWNLOAD_URL]).collect() }
fn upload_command() -> Vec<&'static str> { upload_argv().into_iter().chain(["@-", UPLOAD_URL]).collect() }

fn mbit(stdout: &str) -> f64 {
    stdout.trim().parse::<f64>().ok().filter(|n| n.is_finite()).unwrap_or(0.0) * 8.0 / 1_000_000.0
}

fn json_text(when: &str, down: f64, up: f64) -> String {
    serde_json::json!({ "down": down, "up": up, "when": when }).to_string()
}

fn closing(down: f64, up: f64, strings: &Strings) -> (String, String) {
    if down == 0.0 && up == 0.0 {
        (strings.t("net.speed_failed").into(), strings.t("net.speed_no_connection").into())
    } else {
        (strings.t("net.speed_title").into(), format!("↓ {down:.1} Mbit/s    ↑ {up:.1} Mbit/s"))
    }
}

fn notify(title: &str, body: &str) {
    match crate::dbus::connect_session() {
        Ok(bus) => if let Err(e) = crate::dbus::notify_person::send_as(&bus, APP, ICON, title, body) {
            log::warn("speedtest-notify-failed", &[("error", &e.to_string())]);
        },
        Err(e) => log::warn("speedtest-bus-failed", &[("error", &e.to_string())]),
    }
}

fn command(argv: &[&str], upload: bool) -> f64 {
    let mut cmd = Command::new(argv[0]);
    cmd.args(&argv[1..]).stdin(if upload { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::null());
    // SAFETY: the child calls only the async-signal-safe setsid syscall before exec.
    unsafe { cmd.pre_exec(|| rustix::process::setsid().map(|_| ()).map_err(Into::into)); }
    let Ok(mut child) = cmd.spawn() else { return 0.0 };
    if upload && let Some(mut input) = child.stdin.take() {
            let zeros = [0u8; 8192];
            let mut left = 10_000_000;
            while left > 0 {
                let amount = left.min(zeros.len());
                if input.write_all(&zeros[..amount]).is_err() { break; }
                left -= amount;
            }
    }
    child.wait_with_output().ok().map_or(0.0, |output| mbit(&String::from_utf8_lossy(&output.stdout)))
}

fn write_result(when: &str, down: f64, up: f64) -> std::io::Result<()> {
    let path = netq::speed_path(&|key| std::env::var(key).ok());
    let temp = path.with_extension("json.tmp");
    let result = (|| {
        if let Some(parent) = path.parent() { fs::create_dir_all(parent)?; }
        fs::write(&temp, json_text(when, down, up))?;
        fs::rename(&temp, &path)
    })();
    if result.is_err() { let _ = fs::remove_file(&temp); }
    result
}

fn execute() {
    let strings = Strings::load(&|key| std::env::var(key).ok());
    let run = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    let lock_path = std::path::Path::new(&run).join("netq-speedtest.lock");
    let lock = match OpenOptions::new().append(true).create(true).open(&lock_path) {
        Ok(file) => file,
        Err(e) => { log::warn("speedtest-lock-open-failed", &[("error", &e.to_string())]); return; }
    };
    if let Err(e) = rustix::fs::flock(&lock, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
        if e == rustix::io::Errno::WOULDBLOCK { notify(strings.t("net.speed_running"), ""); }
        else { log::warn("speedtest-lock-failed", &[("error", &e.to_string())]); }
        return;
    }
    notify(strings.t("net.speed_started"), strings.t("net.speed_about"));
    let down = command(&download_command(), false);
    let up = command(&upload_command(), true);
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    // a clock that cannot be read is shown as unknown, not as midnight
    let when = clock::strftime_local(secs, "%H:%M").unwrap_or_else(|| "--:--".into());
    if let Err(e) = write_result(&when, down, up) { log::warn("speedtest-write-failed", &[("error", &e.to_string())]); }
    let (title, body) = closing(down, up, &strings);
    notify(&title, &body);
    // The lock is released when `lock` is dropped.
}

/// Start the speed test without blocking the panel.
pub fn run() {
    if let Err(e) = std::thread::Builder::new().name("speedtest".into()).spawn(execute) {
        log::warn("speedtest-thread-failed", &[("error", &e.to_string())]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_commands() {
        assert_eq!(download_command(), ["curl", "-s", "-o", "/dev/null", "--max-time", "40", "-w", "%{speed_download}", DOWNLOAD_URL]);
        assert_eq!(upload_command(), ["curl", "-s", "-o", "/dev/null", "--max-time", "40", "-w", "%{speed_upload}", "-X", "POST", "--data-binary", "@-", UPLOAD_URL]);
    }

    #[test]
    fn conversion_json_and_notification() {
        assert_eq!(mbit(""), 0.0);
        assert_eq!(mbit("3125000"), 25.0);
        assert_eq!(mbit("abc"), 0.0);
        let json: serde_json::Value = serde_json::from_str(&json_text("21:40", 93.44, 41.0)).expect("valid JSON");
        assert_eq!(json["when"], "21:40");
        assert_eq!(json["down"], 93.44);
        assert_eq!(json["up"], 41.0);
        let strings = Strings::english();
        assert_eq!(closing(0.0, 0.0, &strings), (strings.t("net.speed_failed").into(), strings.t("net.speed_no_connection").into()));
        assert_eq!(closing(93.44, 41.0, &strings), ("Speed test".into(), "↓ 93.4 Mbit/s    ↑ 41.0 Mbit/s".into()));
    }
}
