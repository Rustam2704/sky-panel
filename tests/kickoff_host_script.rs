//! Step 5.4: the script plasmashell evaluates for the launcher host (`dbus::plasmashell::ENSURE_KICKOFF_JS`), run by `node` against a model of
//! plasmashell's scripting objects (`screenForConnector`, `screenGeometry`, `desktops()`, `panels()`, `Containment.widgets/addWidget/screen`).
//! The model records every write: the promises are idempotence, "any kickoff of the screen counts, panel or desktop", "only desktops are
//! written", "a kickoff of another screen does not count". Skipped (with a line) when `node` is not installed.
use std::io::Write;
use std::process::{Command, Stdio};

use sky_panel::dbus::plasmashell::{ENSURE_KICKOFF_JS, LEVER_H, LEVER_W, LEVER_X, LEVER_Y, ensure_kickoff_script};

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

/// Run the fragment against `setup` and the given call arguments (JS literals); `None` when node is missing.
fn run(setup: &str, names: &[&str]) -> Option<(Vec<String>, Vec<String>)> {
    let mut script = String::from(MODEL);
    script.push_str(setup);
    script.push_str(&format!("\n{ENSURE_KICKOFF_JS}\n"));
    for n in names {
        script.push_str(&format!("skyEnsureKickoff({n}, {LEVER_X}, {LEVER_Y}, {LEVER_W}, {LEVER_H}, \"{ICON}\");\n"));
    }
    script.push_str("console.log(JSON.stringify({lines: lines, writes: writes}));\n");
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
    Some((list("lines"), list("writes")))
}

#[test]
fn first_call_adds_to_the_desktop_second_finds_it() {
    let setup = "D.push(mk('d', 1, 0, [])); D.push(mk('d', 2, 1, [])); P.push(mk('p', 9, 0, ['org.kde.plasma.panelspacer']));";
    let Some((lines, writes)) = run(setup, &["\"Virtual-1\"", "\"Virtual-1\""]) else { return };
    assert_eq!(lines, ["added 2880,0,2057,1286", "present 2880,0,2057,1286"]);
    // the only writes: the new applet on the desktop of Virtual-1 and its blank icon
    assert_eq!(
        writes,
        [format!("d2.addWidget(org.kde.plasma.kickoff,{LEVER_X},{LEVER_Y},{LEVER_W},{LEVER_H})"), format!("config General icon={ICON}"), "reload".to_string()]
    );
}

#[test]
fn a_kickoff_in_a_panel_of_the_screen_counts_and_nothing_is_written() {
    let Some((lines, writes)) = run("D.push(mk('d', 1, 0, [])); P.push(mk('p', 9, 0, ['org.kde.plasma.kickoff']));", &["\"Virtual-0\""]) else { return };
    assert_eq!(lines, ["present 0,0,2880,1800"]);
    assert!(writes.is_empty(), "{writes:?}");
}

#[test]
fn a_kickoff_of_another_screen_does_not_count() {
    let Some((lines, writes)) = run("D.push(mk('d', 1, 0, ['org.kde.plasma.kickoff'])); D.push(mk('d', 2, 1, []));", &["\"Virtual-1\"", "\"Virtual-0\""]) else { return };
    assert_eq!(lines, ["added 2880,0,2057,1286", "present 0,0,2880,1800"]);
    assert_eq!(writes.len(), 3);
    assert!(writes[0].starts_with("d2.addWidget("));
}

#[test]
fn unknown_screen_and_screen_without_desktop_do_nothing() {
    let Some((lines, writes)) = run("D.push(mk('d', 1, 0, [])); P.push(mk('p', 9, 2, []));", &["\"Virtual-7\"", "\"Virtual-2\"", "\"x\\\"y\""]) else { return };
    assert_eq!(lines, ["no-screen 0,0,0,0", "no-desktop 5000,0,100,100", "no-screen 0,0,0,0"]);
    assert!(writes.is_empty(), "{writes:?}");
}

#[test]
fn the_generated_call_has_the_shape_the_model_runs() {
    // the exact text the worker sends (fragment + call), run against the model
    let script = ensure_kickoff_script("Virtual-0", ICON, true);
    let call = script.lines().rev().find(|l| l.starts_with("skyEnsureKickoff(")).unwrap_or("");
    assert!(call.contains("\"Virtual-0\"") && call.contains(ICON), "{call}");
    let mut full = String::from(MODEL);
    full.push_str("D.push(mk('d', 1, 0, []));\n");
    full.push_str(&script);
    full.push_str("console.log(JSON.stringify({lines: lines, writes: writes}));\n");
    let Ok(mut child) = Command::new("node").arg("-").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn() else { return };
    let Some(mut stdin) = child.stdin.take() else { return };
    assert!(stdin.write_all(full.as_bytes()).is_ok());
    drop(stdin);
    let Ok(out) = child.wait_with_output() else { return };
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
    assert_eq!(v["lines"][0], "added 0,0,2880,1800");
    assert_eq!(v["writes"].as_array().map(Vec::len), Some(3));
}
