//! Step 5.4 / 05.12: the script plasmashell evaluates for the launcher host (`dbus::plasmashell::ENSURE_KICKOFF_JS`), run by `node` against a
//! model of plasmashell's scripting objects (`screenForConnector`, `screenGeometry`, `desktops()`, `panels()`, `new Panel`,
//! `Containment.widgets/addWidget/screen`, `Widget.readConfig/remove`). The model records every write: the promises are idempotence,
//! "the kickoff lives in the TOP `org.sky.svc` panel of its screen", "only the host's own desktop copy (its blank icon) is retired",
//! "a kickoff of another screen or another panel does not count". The service applets (`ENSURE_SERVICE_JS`) follow below. Skipped (with a
//! line) when `node` is not installed.
use std::io::Write;
use std::process::{Command, Stdio};

use sky_panel::dbus::plasmashell::{ENSURE_KICKOFF_JS, ensure_kickoff_script};
use sky_panel::geometry::EXCLUSIVE_ZONE;

const ICON: &str = "/share/plasma/blank.svg";

const MODEL: &str = r#"
var writes = [];
function mk(kind, id, screen, widgets) {
    return { kind: kind, id: id, screen: screen, w: widgets.slice(),
        widgets: function (t) { var self = this; return self.w.filter(function (x) { return x === t; }); },
        addWidget: function (t, x, y, w, h) {
            writes.push(kind + id + ".addWidget(" + [t, x, y, w, h].join(",") + ")"); this.w.push(t);
            return { currentConfigGroup: null, writeConfig: function (k, v) { writes.push("config " + this.currentConfigGroup.join("/") + " " + k + "=" + v); }, reloadConfig: function () { writes.push("reload"); } };
        },
        remove: function () { writes.push("REMOVE"); } };
}
var screens = { "Virtual-0": 0, "Virtual-1": 1, "Virtual-2": 2 };
var geoms = [{x:0,y:0,width:2880,height:1800},{x:2880,y:0,width:2057,height:1286},{x:5000,y:0,width:100,height:100}];
function screenForConnector(n) { return n in screens ? screens[n] : -1; }
function screenGeometry(i) { return geoms[i]; }
var D = [], P = [];
function desktops() { return D.slice(); }
function panels() { return P.slice(); }
var lines = [];
function print(s) { lines.push(s); }
"#;

/// A desktop containment whose kickoff applets carry these `General/icon` values (readable, removable).
const DESKTOP_MODEL: &str = r#"
function dk(id, screen, icons) {
    var d = { id: id, screen: screen, ks: [] };
    icons.forEach(function (icon) {
        var w = { icon: icon, group: null, gone: false };
        Object.defineProperty(w, "currentConfigGroup", { get: function () { return this.group; }, set: function (v) { this.group = v; } });
        w.readConfig = function (k) { return this.group && this.group.join("/") === "General" && k === "icon" ? this.icon : ""; };
        w.remove = function () { writes.push("REMOVE d" + id + " icon=" + this.icon); this.gone = true; };
        d.ks.push(w);
    });
    d.widgets = function (t) { return t === "org.kde.plasma.kickoff" ? d.ks.filter(function (w) { return !w.gone; }) : []; };
    d.addWidget = function () { writes.push("DESKTOP ADD d" + id); return null; };
    return d;
}
"#;

/// Run `body` after the models, `setup` and `fragment`; `None` when node is missing. The writes end with one `PANEL` row per panel.
fn run_js(setup: &str, fragment: &str, body: &str) -> Option<(Vec<String>, Vec<String>)> {
    let mut script = String::from(MODEL);
    script.push_str(SERVICE_MODEL);
    script.push_str(DESKTOP_MODEL);
    script.push_str(setup);
    script.push_str(&format!("\n{fragment}\n{body}\n"));
    script.push_str("console.log(JSON.stringify({lines: lines, writes: writes, panel: P.map(function (p) { return [p.type, p.screen, p.location, p.alignment, p.hiding, p.floating, p.lengthMode, p.minimumLength, p.maximumLength, p.height, p.w.join('+')].join(' '); })}));\n");
    let mut child = match Command::new("node").arg("-").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("SKIP: node not available ({e})");
            return None;
        }
    };
    let mut stdin = child.stdin.take()?;
    stdin.write_all(script.as_bytes()).ok()?;
    drop(stdin);
    let out = child.wait_with_output().ok()?;
    assert!(out.status.success(), "node failed: {}", String::from_utf8_lossy(&out.stderr));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let list = |k: &str| v[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect::<Vec<_>>()).unwrap_or_default();
    let mut writes = list("writes");
    writes.extend(list("panel").into_iter().map(|p| format!("PANEL {p}")));
    Some((list("lines"), writes))
}

/// The launcher fragment, one call per name (JS literals).
fn run(setup: &str, names: &[&str]) -> Option<(Vec<String>, Vec<String>)> {
    let body: String = names.iter().map(|n| format!("skyEnsureKickoff({n}, \"{ICON}\", {EXCLUSIVE_ZONE});\n")).collect();
    run_js(setup, ENSURE_KICKOFF_JS, &body)
}

#[test]
fn first_call_creates_the_top_launcher_panel_second_finds_it() {
    let setup = "D.push(dk(1, 0, [])); D.push(dk(2, 1, [])); P.push(mk('p', 9, 0, ['org.kde.plasma.panelspacer']));";
    let Some((lines, writes)) = run(setup, &["\"Virtual-1\"", "\"Virtual-1\""]) else { return };
    assert_eq!(lines, ["added 2880,0,2057,1286", "present 2880,0,2057,1286"]);
    // the only writes: the panel, the applet in it and its blank icon; nothing on a desktop
    assert_eq!(
        writes,
        [
            "new Panel(org.sky.svc)".to_string(),
            "p101.addWidget(org.kde.plasma.kickoff,,,,)".to_string(),
            format!("config General icon={ICON}"),
            "reload".to_string(),
            "PANEL  0         org.kde.plasma.panelspacer".to_string(),
            format!("PANEL org.sky.svc 1 top left windowsgobelow false custom 10 10 {EXCLUSIVE_ZONE} org.kde.plasma.kickoff"),
        ]
    );
}

#[test]
fn a_kickoff_in_another_panel_does_not_count() {
    // a stock panel's kickoff and a kickoff in the bottom service panel are not the launcher host: the top panel is made
    let setup = "D.push(dk(1, 0, [])); P.push(mk('p', 9, 0, ['org.kde.plasma.kickoff'])); P.push(svc(8, 0, ['org.kde.plasma.kickoff'])); P[1].location = 'bottom';";
    let Some((lines, writes)) = run(setup, &["\"Virtual-0\""]) else { return };
    assert_eq!(lines, ["added 0,0,2880,1800"]);
    assert_eq!(writes[0], "new Panel(org.sky.svc)");
    assert!(!writes.iter().any(|w| w.starts_with("REMOVE")), "{writes:?}");
}

#[test]
fn a_present_top_host_writes_nothing_and_a_kickoff_of_another_screen_does_not_count() {
    let setup = "D.push(dk(1, 0, [])); D.push(dk(2, 1, [])); P.push(svc(7, 0, ['org.kde.plasma.kickoff'])); P[0].location = 'top';";
    let Some((lines, writes)) = run(setup, &["\"Virtual-0\"", "\"Virtual-1\""]) else { return };
    assert_eq!(lines, ["present 0,0,2880,1800", "added 2880,0,2057,1286"]);
    assert_eq!(writes[0], "new Panel(org.sky.svc)");
    assert_eq!(writes.iter().filter(|w| w.contains("addWidget")).count(), 1);
}

#[test]
fn only_the_hosts_own_desktop_copy_is_retired_and_only_on_its_screen() {
    // desktop 1 (Virtual-0): the old host's copy (exact blank icon) and a user's kickoff; desktop 2 (Virtual-1): the old host's copy
    let setup = &format!("D.push(dk(1, 0, ['{ICON}', 'start-here-kde'])); D.push(dk(2, 1, ['{ICON}']));");
    let Some((lines, writes)) = run(setup, &["\"Virtual-0\""]) else { return };
    assert_eq!(lines, ["added 0,0,2880,1800"]);
    let removed: Vec<&String> = writes.iter().filter(|w| w.starts_with("REMOVE")).collect();
    assert_eq!(removed, [&format!("REMOVE d1 icon={ICON}")]);
    // the copy goes only after the panel's applet exists
    let added = writes.iter().position(|w| w.contains("addWidget(org.kde.plasma.kickoff"));
    let gone = writes.iter().position(|w| w.starts_with("REMOVE"));
    assert!(added < gone, "{writes:?}");
    // with the top host present (a later start), a copy still on the desktop is retired too; absent + add=false retires nothing
    let setup = &format!("D.push(dk(1, 0, ['{ICON}'])); P.push(svc(7, 0, ['org.kde.plasma.kickoff'])); P[0].location = 'top'; D.push(dk(2, 1, ['{ICON}']));");
    let body = format!("skyEnsureKickoff(\"Virtual-0\", \"{ICON}\", {EXCLUSIVE_ZONE});\nskyEnsureKickoff(\"Virtual-1\", \"{ICON}\", {EXCLUSIVE_ZONE}, false);\n");
    let Some((lines, writes)) = run_js(setup, ENSURE_KICKOFF_JS, &body) else { return };
    assert_eq!(lines, ["present 0,0,2880,1800", "absent 2880,0,2057,1286"]);
    assert_eq!(writes.iter().filter(|w| w.starts_with("REMOVE")).collect::<Vec<_>>(), [&format!("REMOVE d1 icon={ICON}")]);
}

#[test]
fn unknown_screen_and_unknown_package_do_nothing() {
    let Some((lines, writes)) = run("D.push(dk(1, 0, []));", &["\"Virtual-7\"", "\"x\\\"y\""]) else { return };
    assert_eq!(lines, ["no-screen 0,0,0,0", "no-screen 0,0,0,0"]);
    assert!(writes.is_empty(), "{writes:?}");
    let Some((lines, writes)) = run(&format!("knownPanelTypes = ['org.kde.panel']; D.push(dk(1, 0, ['{ICON}']));"), &["\"Virtual-0\""]) else { return };
    assert_eq!(lines, ["no-package 0,0,2880,1800"]);
    assert!(writes.is_empty(), "the desktop copy stays while there is no panel host: {writes:?}");
}

#[test]
fn the_generated_call_has_the_shape_the_model_runs() {
    // the exact text the worker sends (fragment + call), run against the model
    let script = ensure_kickoff_script("Virtual-0", ICON, true);
    let call = script.lines().rev().find(|l| l.starts_with("skyEnsureKickoff(")).unwrap_or("");
    assert!(call.contains("\"Virtual-0\"") && call.contains(ICON), "{call}");
    let Some((lines, writes)) = run_js("D.push(dk(1, 0, []));", "", &script) else { return };
    assert_eq!(lines, ["added 0,0,2880,1800"]);
    assert_eq!(writes.iter().filter(|w| !w.starts_with("PANEL")).count(), 4);
}

// ---------------------------------------------------------------------------------------------------------------------
// the service applets (notifications, clipboard): `ENSURE_SERVICE_JS` against the same model, plus panels of a type and `new Panel`
// ---------------------------------------------------------------------------------------------------------------------

const SERVICE_MODEL: &str = r#"
var knownPanelTypes = ["org.kde.panel", "org.sky.svc"];
function Panel(type) {
    var p = mk('p', 100 + P.length, -1, []);
    p.type = type;
    writes.push("new Panel(" + type + ")");
    P.push(p);
    return p;
}
function svc(id, screen, widgets) { var p = mk('p', id, screen, widgets); p.type = "org.sky.svc"; return p; }
"#;

fn run_service(setup: &str, calls: &[&str]) -> Option<(Vec<String>, Vec<String>)> {
    let mut script = String::from(MODEL);
    script.push_str(SERVICE_MODEL);
    script.push_str(setup);
    script.push_str(&format!("\n{}\n", sky_panel::dbus::plasmashell::ENSURE_SERVICE_JS));
    for c in calls {
        script.push_str(&format!("skyEnsureService({c});\n"));
    }
    script.push_str("console.log(JSON.stringify({lines: lines, writes: writes, panel: P.map(function (p) { return [p.type, p.screen, p.location, p.alignment, p.hiding, p.minimumLength, p.maximumLength, p.height, p.w.join('+')].join(' '); })}));\n");
    let mut child = match Command::new("node").arg("-").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("SKIP: node not available ({e})");
            return None;
        }
    };
    let mut stdin = child.stdin.take()?;
    stdin.write_all(script.as_bytes()).ok()?;
    drop(stdin);
    let out = child.wait_with_output().ok()?;
    assert!(out.status.success(), "node failed: {}", String::from_utf8_lossy(&out.stderr));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let list = |k: &str| v[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect::<Vec<_>>()).unwrap_or_default();
    let mut writes = list("writes");
    writes.extend(list("panel").into_iter().map(|p| format!("PANEL {p}")));
    Some((list("lines"), writes))
}

#[test]
fn the_first_service_applet_creates_the_panel_the_second_reuses_it() {
    // the desktop of the screen already shows a notifications applet (the placement of 10-11.11): it does not count
    let setup = "D.push(mk('d', 1, 0, [])); D.push(mk('d', 2, 1, ['org.kde.plasma.notifications']));";
    let n = "\"Virtual-1\", \"org.kde.plasma.notifications\"";
    let c = "\"Virtual-1\", \"org.kde.plasma.clipboard\"";
    let calls = [format!("{n}, false, \"\""), format!("{n}, true, \"\""), format!("{c}, true, \"\""), format!("{n}, true, \"\""), format!("{c}, false, \"\"")];
    let calls: Vec<&str> = calls.iter().map(String::as_str).collect();
    let Some((lines, writes)) = run_service(setup, &calls) else { return };
    let g = "2880,0,2057,1286";
    assert_eq!(lines, [format!("absent {g}"), format!("added {g}"), format!("added {g}"), format!("present {g}"), format!("present {g}")]);
    assert_eq!(
        writes,
        [
            "new Panel(org.sky.svc)",
            "p100.addWidget(org.kde.plasma.notifications,,,,)",
            "p100.addWidget(org.kde.plasma.clipboard,,,,)",
            "PANEL org.sky.svc 1 bottom right windowsgobelow 10 10 1 org.kde.plasma.notifications+org.kde.plasma.clipboard",
        ]
    );
}

#[test]
fn a_service_panel_of_another_screen_does_not_count_and_an_unknown_package_creates_nothing() {
    let setup = "D.push(mk('d', 1, 0, [])); D.push(mk('d', 2, 1, [])); P.push(svc(9, 0, ['org.kde.plasma.notifications']));";
    let Some((lines, writes)) = run_service(setup, &["\"Virtual-1\", \"org.kde.plasma.notifications\", false, \"\"", "\"Virtual-0\", \"org.kde.plasma.notifications\", true, \"\"", "\"HDMI-9\", \"org.kde.plasma.clipboard\", true, \"\""]) else { return };
    assert_eq!(lines, ["absent 2880,0,2057,1286", "present 0,0,2880,1800", "no-screen 0,0,0,0"]);
    assert_eq!(writes, ["PANEL org.sky.svc 0       org.kde.plasma.notifications"]);
    let setup = "knownPanelTypes = ['org.kde.panel']; D.push(mk('d', 1, 0, []));";
    let Some((lines, writes)) = run_service(setup, &["\"Virtual-0\", \"org.kde.plasma.clipboard\", true, \"\""]) else { return };
    assert_eq!(lines, ["no-package 0,0,2880,1800"]);
    assert!(writes.is_empty(), "{writes:?}");
}

/// The key of a service applet (Meta+N of the notification centre) has one owner, the applet of the first screen: it is cleared on
/// the other service panels first, written only when it differs, and never written for an applet without a key.
#[test]
fn the_key_goes_to_the_applet_of_the_first_screen_only() {
    let setup = r#"
function keyed(id, screen, key) {
    var p = svc(id, screen, []);
    var w = { k: key };
    Object.defineProperty(w, "globalShortcut", { get: function () { return this.k; }, set: function (v) { writes.push("key p" + id + "=[" + v + "]"); this.k = v; } });
    p.widgets = function (t) { return t === "org.kde.plasma.notifications" ? [w] : []; };
    return p;
}
D.push(mk('d', 1, 0, [])); D.push(mk('d', 2, 1, []));
P.push(keyed(7, 0, "")); P.push(keyed(8, 1, "Meta+N"));
"#;
    let n = "\"org.kde.plasma.notifications\"";
    let calls = [
        format!("\"Virtual-1\", {n}, false, \"Meta+N\""), // the other screen: its applet loses the key, gets none
        format!("\"Virtual-0\", {n}, false, \"Meta+N\""), // the first screen: its applet gets the key
        format!("\"Virtual-0\", {n}, false, \"Meta+N\""), // again: nothing is written
        format!("\"Virtual-1\", {n}, false, \"\""),       // no key asked: nothing is touched
    ];
    let calls: Vec<&str> = calls.iter().map(String::as_str).collect();
    let Some((lines, writes)) = run_service(setup, &calls) else { return };
    assert_eq!(lines.len(), 4);
    assert!(lines.iter().all(|l| l.starts_with("present ")), "{lines:?}");
    let keys: Vec<&String> = writes.iter().filter(|w| w.starts_with("key ")).collect();
    assert_eq!(keys, ["key p8=[]", "key p7=[Meta+N]"]);
}
