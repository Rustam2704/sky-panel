//! Step 2.2c, plan deviation M1 and negative scenario 2.2c (`battery-remove`: fake power_supply removed / AC unplugged), as an
//! integration test: a fake `/sys/class/power_supply` tree, a stand-in for `org.freedesktop.UPower` on a PRIVATE `dbus-daemon`
//! (not the system bus, no KDE binary), the real worker of `data::upower`, the real reader of `data::sysfs` and the real
//! `BatteryItem`. The test plays the part of the panel's loop: wake -> `read_reading` -> `set_reading`, and the item's own timer
//! as explicit `tick(now_ms)` calls (the wall clock is a parameter).
//!
//! The sequence is the fixture case `transition-plug-unplug-low` of 0.7 (plug at 50 %, unplug, 10 %, plug, 100 % Full, unplug at
//! 62 %): the original's mode word and tooltip per step are read from the fixture and compared with what the item shows.
//! Skipped with a message when `dbus-daemon` is not installed.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use serde_json::Value as J;
use sky_panel::data::sysfs::{NoBattery, read_reading};
use sky_panel::data::upower::{self, Wake};
use sky_panel::items::Item;
use sky_panel::items::battery::{BatteryItem, BatteryTheme, Mode, Pick, render};
use sky_panel::layout::Rect;
use sky_panel::render::frame::IRect;
use sky_panel::render::glyphs::Glyphs;
use zbus::blocking::Connection;
use zbus::blocking::connection::Builder;
use zbus::zvariant::{ObjectPath, Value};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
const THEME: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../desktop/share/sky-desktop/theme.json");
const DIABLO: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../desktop/share/fonts/Diablo.ttf");
const CYR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../desktop/share/fonts/DiabloCyr.ttf");
const TARGET_TMP: &str = env!("CARGO_TARGET_TMPDIR");

/// 2025-... an even second: the blink is on at T0, off at T0 + 1000.
const T0: i64 = 1_700_000_000_000;
const BAT_PATH: &str = "/org/freedesktop/UPower/devices/battery_BAT0";
const AC_PATH: &str = "/org/freedesktop/UPower/devices/line_power_ADP1";
const DEVICE: &str = "org.freedesktop.UPower.Device";

struct Daemon {
    child: Child,
    address: String,
}

impl Daemon {
    fn start() -> Option<Daemon> {
        let mut child = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address"])
            .arg(format!("--address=unix:tmpdir={TARGET_TMP}"))
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut line = String::new();
        BufReader::new(child.stdout.take()?).read_line(&mut line).ok()?;
        Some(Daemon { child, address: line.trim().to_string() })
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

macro_rules! daemon_or_skip {
    () => {
        match Daemon::start() {
            Some(d) => d,
            None => {
                eprintln!("SKIP: dbus-daemon is not available");
                return;
            }
        }
    };
}

/// A stand-in for UPower: owns the name and announces what the real daemon announces.
struct FakeUPower {
    conn: Connection,
}

impl FakeUPower {
    fn start(d: &Daemon) -> FakeUPower {
        let conn = Builder::address(d.address.as_str()).unwrap().name(upower::UPOWER_NAME).unwrap().build().expect("fake upower");
        FakeUPower { conn }
    }

    fn changed(&self, path: &str, iface: &str, keys: &[&str]) {
        let mut changed: HashMap<&str, Value<'_>> = HashMap::new();
        for k in keys {
            changed.insert(k, Value::from(1.0f64));
        }
        self.conn.emit_signal(None::<&str>, path, "org.freedesktop.DBus.Properties", "PropertiesChanged", &(iface, changed, Vec::<&str>::new())).unwrap();
    }

    fn device(&self, member: &str, path: &str) {
        self.conn.emit_signal(None::<&str>, upower::UPOWER_PATH, "org.freedesktop.UPower", member, &(ObjectPath::try_from(path).unwrap(),)).unwrap();
    }
}

fn write_tree(root: &Path, spec: &J) {
    let _ = std::fs::remove_dir_all(root);
    std::fs::create_dir_all(root).unwrap();
    for (dir, files) in spec.as_object().unwrap() {
        std::fs::create_dir_all(root.join(dir)).unwrap();
        for (name, text) in files.as_object().unwrap() {
            std::fs::write(root.join(dir).join(name), text.as_str().unwrap()).unwrap();
        }
    }
}

/// The panel's loop as far as the battery is concerned.
struct Panel {
    item: BatteryItem,
    root: PathBuf,
    rx: Receiver<Wake>,
    theme: BatteryTheme,
    glyphs: Glyphs,
}

fn new_glyphs() -> Glyphs {
    Glyphs::diablo(Path::new(DIABLO), Path::new(CYR)).unwrap()
}

impl Panel {
    fn start(d: &Daemon, root: &Path) -> Panel {
        let theme = BatteryTheme::from_json(&std::fs::read_to_string(THEME).unwrap()).unwrap();
        // the layout rectangle of the picture at scale 1.4: 86 x 44 device px
        let picture = Rect { x: 1700.0, y: 8.0, w: 86.0 / 1.4, h: 44.0 / 1.4 };
        let mut item = BatteryItem::new(picture, 1.4, theme.clone(), new_glyphs(), 144.0);
        item.set_lit(true); // opacity 1.0, comparable with the plain raster
        let (tx, rx) = mpsc::channel();
        let address = d.address.clone();
        upower::spawn_with(
            move || sky_panel::dbus::connect(&address.parse()?),
            Box::new(move |w| {
                let _ = tx.send(w);
            }),
        )
        .unwrap();
        Panel { item, root: root.to_path_buf(), rx, theme, glyphs: new_glyphs() }
    }

    fn wake(&self, within: Duration) -> Option<Wake> {
        self.rx.recv_timeout(within).ok()
    }

    /// What the loop does on a wake: look at the tree, hand it to the item. Returns the damage and how long the wake took.
    fn on_wake(&mut self, now_ms: i64) -> Option<IRect> {
        self.item.set_reading(read_reading(&self.root), now_ms)
    }

    /// The pixels the original would show for `svg` at the item's size.
    fn raster(&self, svg: &str) -> tiny_skia::Pixmap {
        sky_panel::render::vector::item_picture_at(svg, (86.0 / 1.4, 44.0 / 1.4), (1700.0, 8.0), 1.4, &sky_panel::render::vector::gpu::View::Uniform(1.4)).unwrap()
    }

    fn rendered_now(&mut self) -> Option<sky_panel::items::battery::Rendered> {
        read_reading(&self.root).ok().map(|r| render(&r, &self.theme, &mut self.glyphs, 144.0))
    }
}

fn same(a: &tiny_skia::Pixmap, b: &tiny_skia::Pixmap) -> bool {
    a.data() == b.data()
}

// parity: ITM-013 M1 G1-056 D2-060 (plug / unplug visible within the original's 1 s bound; frames and blink as the original)
#[test]
fn plug_unplug_and_low_charge_follow_the_events_with_the_originals_pictures() {
    let d = daemon_or_skip!();
    let fx: J = serde_json::from_str(&std::fs::read_to_string(format!("{FIXTURES}/battery.json")).unwrap()).unwrap();
    let case = fx["cases"].as_array().unwrap().iter().find(|c| c["name"] == "transition-plug-unplug-low").unwrap();
    let steps = case["input"]["steps"].as_array().unwrap();
    let want = case["expected"]["steps"].as_array().unwrap();
    let root = PathBuf::from(TARGET_TMP).join(format!("battery-events-{}", std::process::id()));

    // start state: the first step's tree is there before the panel starts
    write_tree(&root, &steps[0]["sysfs"]);
    let up = FakeUPower::start(&d);
    let mut panel = Panel::start(&d, &root);
    assert_eq!(panel.wake(Duration::from_secs(5)), Some(Wake::Start), "the worker announces itself once subscribed");
    assert!(panel.on_wake(T0).is_some(), "first reading draws the picture");

    let mut worst = Duration::ZERO;
    for (i, (step, exp)) in steps.iter().zip(want).enumerate() {
        if i > 0 {
            // what the original's `ac_watch` saw within a second: the adapter / battery change; here UPower pushes it
            write_tree(&root, &step["sysfs"]);
            let t = Instant::now();
            up.changed(AC_PATH, DEVICE, &["Online"]);
            up.changed(BAT_PATH, DEVICE, &["Percentage", "State", "UpdateTime"]);
            assert_eq!(panel.wake(Duration::from_secs(1)), Some(Wake::UPower), "step {i}: woken by the push");
            worst = worst.max(t.elapsed());
            // the second signal of the same change: a second wake, the item has nothing new to draw
            assert_eq!(panel.wake(Duration::from_secs(1)), Some(Wake::UPower));
            panel.on_wake(T0);
        }
        let mode_word = match &exp["files"]["panel-battery.state"] {
            J::String(s) => s.lines().next().unwrap().to_string(),
            _ => String::new(),
        };
        let rendered = panel.rendered_now().expect("battery present");
        if !mode_word.is_empty() {
            assert_eq!(rendered.mode.word(), mode_word, "step {i}: the original's mode");
        }
        assert_eq!(panel.item.mode(), Some(rendered.mode));
        assert_eq!(panel.item.tooltip(), rendered.tooltip);
        // what is on screen at the displayed second, over one blink / bolt period
        match rendered.mode {
            Mode::Fill => {
                assert_eq!(panel.item.tick_period_ms(), Some(500));
                let frames = rendered.bolt.as_ref().unwrap();
                let mut seen = Vec::new();
                for k in 0..10 {
                    let now = T0 + 500 * k;
                    panel.item.tick(now);
                    let Pick::Bolt(f) = panel.item.current_pick() else { panic!("step {i}: bolt expected at {now}") };
                    assert_eq!(f as i64, (now / 500) % 5, "step {i}: the wrapper's formula now_ms / 500 % 5");
                    assert!(same(panel.item.shown().unwrap(), &panel.raster(&frames[f])), "step {i}: frame {f} pixels");
                    seen.push(f);
                }
                assert_eq!(seen.len(), 10);
                assert_eq!(seen[..5].iter().collect::<std::collections::BTreeSet<_>>().len(), 5, "five different frames in 2.5 s");
            }
            Mode::Blink => {
                assert_eq!(panel.item.tick_period_ms(), Some(1000));
                let off = rendered.off.as_ref().unwrap();
                panel.item.tick(T0);
                assert!(same(panel.item.shown().unwrap(), &panel.raster(&rendered.steady)), "step {i}: even second shows the digits");
                assert!(panel.item.tick(T0 + 1000).is_some());
                assert!(same(panel.item.shown().unwrap(), &panel.raster(off)), "step {i}: odd second hides them");
                assert!(panel.item.tick(T0 + 1500).is_none(), "no change inside a second");
            }
            Mode::Steady => {
                assert_eq!(panel.item.tick_period_ms(), None, "no timer while the picture is fixed");
                assert!(panel.item.tick(T0 + 1000).is_none(), "a steady picture never changes by itself");
                assert!(same(panel.item.shown().unwrap(), &panel.raster(&rendered.steady)), "step {i}: steady pixels");
            }
        }
    }
    println!("battery-events: every push seen within {worst:?} (original bound: 1 s)");
    assert!(worst < Duration::from_secs(1));
    let _ = std::fs::remove_dir_all(&root);
}

// parity: M1 (properties that show nothing of the item do not wake it)
#[test]
fn energy_and_time_properties_do_not_wake_the_item() {
    let d = daemon_or_skip!();
    let root = PathBuf::from(TARGET_TMP).join(format!("battery-quiet-{}", std::process::id()));
    write_tree(&root, &serde_json::json!({"ADP1": {"online": "0\n"}, "BAT0": {"capacity": "70\n", "status": "Discharging\n"}}));
    let up = FakeUPower::start(&d);
    let panel = Panel::start(&d, &root);
    assert_eq!(panel.wake(Duration::from_secs(5)), Some(Wake::Start));
    up.changed(BAT_PATH, DEVICE, &["Energy", "EnergyRate", "TimeToEmpty", "UpdateTime"]);
    up.changed(BAT_PATH, "org.freedesktop.UPower.Other", &["Percentage"]);
    assert_eq!(panel.wake(Duration::from_millis(400)), None, "nothing to read again");
    up.changed(BAT_PATH, DEVICE, &["Percentage"]);
    assert_eq!(panel.wake(Duration::from_secs(1)), Some(Wake::UPower));
    let _ = std::fs::remove_dir_all(&root);
}

// parity: DR (device removal) 2.2c negative scenario `battery-remove`, SL (service loss): the battery is removed, comes back, UPower dies and returns
#[test]
fn battery_remove_and_upower_loss_and_recovery() {
    let d = daemon_or_skip!();
    let root = PathBuf::from(TARGET_TMP).join(format!("battery-remove-{}", std::process::id()));
    let full = serde_json::json!({"ADP1": {"online": "0\n"}, "BAT0": {"capacity": "50\n", "status": "Discharging\n", "energy_full": "90000\n", "energy_full_design": "100000\n"}});
    write_tree(&root, &full);
    let up = FakeUPower::start(&d);
    let mut panel = Panel::start(&d, &root);
    assert_eq!(panel.wake(Duration::from_secs(5)), Some(Wake::Start));
    assert!(panel.on_wake(T0).is_some());
    let before = panel.item.shown().expect("picture").data().to_vec();
    assert_eq!(panel.item.tooltip(), "Battery: 50% (Discharging)\nHealth: 90% of design capacity");

    // the battery is pulled: UPower announces DeviceRemoved; the original's renderer exits 1 and the indicator is empty
    std::fs::remove_dir_all(root.join("BAT0")).unwrap();
    up.device("DeviceRemoved", BAT_PATH);
    assert_eq!(panel.wake(Duration::from_secs(1)), Some(Wake::UPower));
    assert_eq!(read_reading(&root), Err(NoBattery));
    let damage = panel.on_wake(T0);
    assert_eq!(damage, Some(panel.item.bounds()), "the whole picture rectangle repaints");
    assert!(panel.item.shown().is_none(), "nothing is drawn without a battery");
    assert_eq!(panel.item.tooltip(), "");
    assert_eq!(panel.item.tick_period_ms(), None, "no timer without a picture");
    assert_eq!(panel.item.natural_size(), None);
    // a repeated look at the same absence changes nothing
    assert_eq!(panel.on_wake(T0), None);

    // it comes back: same picture as before the removal
    write_tree(&root, &full);
    up.device("DeviceAdded", BAT_PATH);
    assert_eq!(panel.wake(Duration::from_secs(1)), Some(Wake::UPower));
    assert!(panel.on_wake(T0 + 10).is_some());
    assert_eq!(panel.item.shown().expect("picture back").data(), &before[..], "pixel for pixel the picture of before");

    // UPower dies (its connection closes): the item keeps what it shows (the battery did not change)
    drop(up);
    assert_eq!(panel.wake(Duration::from_secs(2)), Some(Wake::Owner), "the owner going is a fact");
    assert_eq!(panel.on_wake(T0 + 20), None, "same tree, same picture");
    // ... and while it is gone the tree changes (AC plugged): nothing arrives, the picture is stale until UPower or a uevent says so
    write_tree(&root, &serde_json::json!({"ADP1": {"online": "1\n"}, "BAT0": {"capacity": "50\n", "status": "Charging\n"}}));
    assert_eq!(panel.wake(Duration::from_millis(300)), None);
    // UPower returns: its name appearing is a wake, the reader catches up at once
    let up = FakeUPower::start(&d);
    assert_eq!(panel.wake(Duration::from_secs(2)), Some(Wake::Owner));
    assert!(panel.on_wake(T0 + 30).is_some(), "the missed plug shows up");
    assert_eq!(panel.item.mode(), Some(Mode::Fill));
    assert_eq!(panel.item.tick_period_ms(), Some(500));
    // and the push path works again
    write_tree(&root, &serde_json::json!({"ADP1": {"online": "0\n"}, "BAT0": {"capacity": "13\n", "status": "Discharging\n"}}));
    up.changed(AC_PATH, DEVICE, &["Online"]);
    assert_eq!(panel.wake(Duration::from_secs(1)), Some(Wake::UPower));
    assert!(panel.on_wake(T0 + 40).is_some());
    assert_eq!(panel.item.mode(), Some(Mode::Blink));
    let _ = std::fs::remove_dir_all(&root);
}

// parity: M1 (no UPower on the bus at all: the worker does not take the panel down; the uevent socket is the other source)
#[test]
fn without_upower_the_worker_waits_and_the_name_arriving_is_a_wake() {
    let d = daemon_or_skip!();
    let root = PathBuf::from(TARGET_TMP).join(format!("battery-late-{}", std::process::id()));
    write_tree(&root, &serde_json::json!({"BAT0": {"capacity": "80\n", "status": "Discharging\n"}}));
    let panel = Panel::start(&d, &root);
    assert_eq!(panel.wake(Duration::from_secs(5)), Some(Wake::Start), "the start state is read whether or not UPower runs");
    assert_eq!(panel.wake(Duration::from_millis(300)), None);
    let _up = FakeUPower::start(&d);
    assert_eq!(panel.wake(Duration::from_secs(2)), Some(Wake::Owner));
    let _ = std::fs::remove_dir_all(&root);
}
