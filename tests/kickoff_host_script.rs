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
function plugin_of(x) { return typeof x === "string" ? x : x.plugin; }
function newWidget(plugin, owner) {
    var w = { plugin: plugin, id: 500 + writes.length, cfg: {}, group: null, toString: function () { return plugin; } };
    Object.defineProperty(w, "currentConfigGroup", { get: function () { return this.group; }, set: function (v) { this.group = v; } });
    w.readConfig = function (k, d) { return k in this.cfg ? this.cfg[k] : (d === undefined ? "" : d); };
    w.writeConfig = function (k, v) { this.cfg[k] = v; writes.push("config " + this.group.join("/") + " " + k + "=" + v); };
    w.reloadConfig = function () { writes.push("reload"); };
    w.remove = function () { writes.push("REMOVE " + plugin + "@" + this.id); owner.w = owner.w.filter(function (x) { return x !== w; }); };
    return w;
}
function mk(kind, id, screen, widgets) {
    return { kind: kind, id: id, screen: screen, w: widgets.slice(),
        widgets: function (t) { return this.w.filter(function (x) { return plugin_of(x) === t; }); },
        addWidget: function (t, x, y, w, h) {
            writes.push(kind + id + ".addWidget(" + [t, x, y, w, h].join(",") + ")");
            var nw = newWidget(t, this); this.w.push(nw); return nw;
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

/// A stock kickoff widget of a panel with this id and `General` config (`favoritesClientId` among it or not): readable, copyable, removable.
const STOCK_MODEL: &str = r#"
function stock(id, cfg, owner) {
    var w = newWidget("org.kde.plasma.kickoff", owner);
    w.id = id;
    w.cfg = JSON.parse(JSON.stringify(cfg));
    Object.defineProperty(w, "configKeys", { get: function () { return Object.keys(this.cfg); } });
    return w;
}
function withStock(panel, id, cfg) { panel.w.push(stock(id, cfg, panel)); return panel; }
"#;

/// A desktop containment whose kickoff applets carry these `General/icon` values (readable, removable); `dkApplet` gives one
/// applet its id, its `General` group and its own group (`popupWidth`…), as the old desktop host's copies have them.
const DESKTOP_MODEL: &str = r#"
function dk(id, screen, icons) {
    var d = { id: id, screen: screen, ks: [] };
    icons.forEach(function (icon, n) {
        var w = { id: 1700 + 10 * id + n, icon: icon, cfgs: { "General": { icon: icon }, "": {} }, group: null, gone: false };
        Object.defineProperty(w, "currentConfigGroup", { get: function () { return this.group; }, set: function (v) { this.group = v; } });
        Object.defineProperty(w, "configKeys", { get: function () { return Object.keys(this.cfgs[this.group.join("/")] || {}); } });
        w.readConfig = function (k, dflt) { var g = this.cfgs[this.group.join("/")] || {}; return k in g ? g[k] : (dflt === undefined ? "" : dflt); };
        w.remove = function () { writes.push("REMOVE d" + id + " icon=" + this.icon); this.gone = true; };
        d.ks.push(w);
    });
    d.widgets = function (t) { return t === "org.kde.plasma.kickoff" ? d.ks.filter(function (w) { return !w.gone; }) : []; };
    d.addWidget = function () { writes.push("DESKTOP ADD d" + id); return null; };
    return d;
}
function dkApplet(d, n, wid, general, own) { var w = d.ks[n]; w.id = wid; Object.assign(w.cfgs["General"], general); Object.assign(w.cfgs[""], own); return d; }
"#;

/// Run `body` after the models, `setup` and `fragment`; `None` when node is missing. The writes end with one `PANEL` row per panel.
fn run_js(setup: &str, fragment: &str, body: &str) -> Option<(Vec<String>, Vec<String>)> {
    let mut script = String::from(MODEL);
    script.push_str(SERVICE_MODEL);
    script.push_str(DESKTOP_MODEL);
    script.push_str(STOCK_MODEL);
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
            "p101.addWidget(org.sky.kickoff,,,,)".to_string(),
            format!("config General icon={ICON}"),
            "reload".to_string(),
            "PANEL  0         org.kde.plasma.panelspacer".to_string(),
            format!("PANEL org.sky.svc 1 top left windowsgobelow false custom 10 10 {EXCLUSIVE_ZONE} org.sky.kickoff"),
        ]
    );
}

#[test]
fn a_kickoff_in_another_panel_does_not_count() {
    // a stock panel's kickoff and a kickoff in the bottom service panel are not the launcher host: the top panel is made
    let setup = "D.push(dk(1, 0, [])); P.push(mk('p', 9, 0, ['org.sky.kickoff'])); P.push(svc(8, 0, ['org.sky.kickoff'])); P[1].location = 'bottom';";
    let Some((lines, writes)) = run(setup, &["\"Virtual-0\""]) else { return };
    assert_eq!(lines, ["added 0,0,2880,1800"]);
    assert_eq!(writes[0], "new Panel(org.sky.svc)");
    assert!(!writes.iter().any(|w| w.starts_with("REMOVE")), "{writes:?}");
}

#[test]
fn a_present_top_host_writes_nothing_and_a_kickoff_of_another_screen_does_not_count() {
    let setup = "D.push(dk(1, 0, [])); D.push(dk(2, 1, [])); P.push(svc(7, 0, ['org.sky.kickoff'])); P[0].location = 'top';";
    let Some((lines, writes)) = run(setup, &["\"Virtual-0\"", "\"Virtual-1\""]) else { return };
    assert_eq!(lines, ["present 0,0,2880,1800", "added 2880,0,2057,1286"]);
    assert_eq!(writes[0], "new Panel(org.sky.svc)");
    assert_eq!(writes.iter().filter(|w| w.contains("addWidget")).count(), 1);
    assert!(!writes.iter().any(|w| w.starts_with("REMOVE")), "{writes:?}");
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
    let added = writes.iter().position(|w| w.contains("addWidget(org.sky.kickoff"));
    let gone = writes.iter().position(|w| w.starts_with("REMOVE"));
    assert!(added < gone, "{writes:?}");
    // with the top host present (a later start), a copy still on the desktop is retired too; absent + add=false retires nothing
    let setup = &format!("D.push(dk(1, 0, ['{ICON}'])); P.push(svc(7, 0, ['org.sky.kickoff'])); P[0].location = 'top'; D.push(dk(2, 1, ['{ICON}']));");
    let body = format!("skyEnsureKickoff(\"Virtual-0\", \"{ICON}\", {EXCLUSIVE_ZONE});\nskyEnsureKickoff(\"Virtual-1\", \"{ICON}\", {EXCLUSIVE_ZONE}, false);\n");
    let Some((lines, writes)) = run_js(setup, ENSURE_KICKOFF_JS, &body) else { return };
    assert_eq!(lines, ["present 0,0,2880,1800", "absent 2880,0,2057,1286"]);
    assert_eq!(writes.iter().filter(|w| w.starts_with("REMOVE")).collect::<Vec<_>>(), [&format!("REMOVE d1 icon={ICON}")]);
}

// owner 16.12 (greenbook): the panel went from the desktop host straight to the own package, so the screen's launcher panel has no
// stock kickoff; the old host's desktop copy of that screen is the source: popup size, General keys, the stock favorites client
#[test]
fn the_desktop_copy_is_the_source_when_the_launcher_panel_has_no_stock_kickoff() {
    let setup = format!("D.push(dkApplet(dk(1, 0, ['{ICON}', 'start-here-kde']), 0, 1798, {{favoritesPortedToKAstats: 'true'}}, {{popupWidth: 637, popupHeight: 506}})); D.push(dk(2, 1, ['{ICON}']));");
    let Some((lines, writes)) = run(&setup, &["\"Virtual-0\""]) else { return };
    assert_eq!(lines, ["added 0,0,2880,1800"]);
    let config: Vec<&str> = writes.iter().filter(|w| w.starts_with("config")).map(String::as_str).collect();
    let icon = format!("config General icon={ICON}");
    assert_eq!(config, ["config  popupWidth=637", "config  popupHeight=506", icon.as_str(), "config General favoritesPortedToKAstats=true",
        "config General favoritesClientId=org.kde.plasma.kickoff.favorites.instance-1798", icon.as_str()]);
    let copied = writes.iter().position(|w| w.contains("favoritesClientId"));
    let gone = writes.iter().position(|w| w.starts_with("REMOVE"));
    assert!(copied < gone, "the source is read before it is retired: {writes:?}");
    assert_eq!(writes.iter().filter(|w| w.starts_with("REMOVE")).collect::<Vec<_>>(), [&format!("REMOVE d1 icon={ICON}")]);
    // a user's own desktop kickoff (another icon) is no source: the new applet starts empty
    let Some((_, writes)) = run("D.push(dk(1, 0, ['start-here-kde']));", &["\"Virtual-0\""]) else { return };
    assert!(!writes.iter().any(|w| w.contains("favoritesClientId") || w.contains("popupWidth")), "{writes:?}");
}

#[test]
fn present_panel_finishes_desktop_copy_before_retiring_it() {
    let setup = format!("{TOP_PANEL} var own = top.addWidget('org.sky.kickoff'); writes.length = 0; D[0] = dkApplet(dk(1, 0, ['{ICON}']), 0, 1798, {{favorites: ['first', 'second']}}, {{popupWidth: 637, popupHeight: 506}});");
    let body = format!("skyEnsureKickoff(\"Virtual-0\", \"{ICON}\", {EXCLUSIVE_ZONE}, false); skyEnsureKickoff(\"Virtual-0\", \"{ICON}\", {EXCLUSIVE_ZONE});");
    let Some((lines, writes)) = run_js(&setup, ENSURE_KICKOFF_JS, &body) else { return };
    assert_eq!(lines, ["present 0,0,2880,1800", "present 0,0,2880,1800"]);
    let config: Vec<&str> = writes.iter().filter(|w| w.starts_with("config")).map(String::as_str).collect();
    let icon = format!("config General icon={ICON}");
    assert_eq!(config, ["config  popupWidth=637", "config  popupHeight=506", icon.as_str(),
        "config General favorites=first,second", "config General favoritesClientId=org.kde.plasma.kickoff.favorites.instance-1798", icon.as_str()]);
    assert!(writes.iter().position(|w| w == "reload") < writes.iter().position(|w| w.starts_with("REMOVE")), "{writes:?}");
    assert_eq!(writes.iter().filter(|w| w.starts_with("REMOVE")).collect::<Vec<_>>(), [&format!("REMOVE d1 icon={ICON}")]);

    let setup = format!("{TOP_PANEL} var own = top.addWidget('org.sky.kickoff'); own.currentConfigGroup = ['General']; own.writeConfig('favoritesClientId', 'kept'); writes.length = 0; D[0] = dkApplet(dk(1, 0, ['{ICON}']), 0, 1798, {{favorites: ['old']}}, {{popupWidth: 637}});");
    let Some((lines, writes)) = run_js(&setup, ENSURE_KICKOFF_JS, &body) else { return };
    assert_eq!(lines, ["present 0,0,2880,1800", "present 0,0,2880,1800"]);
    assert!(!writes.iter().any(|w| w.starts_with("config") || w == "reload"), "{writes:?}");
    assert_eq!(writes.iter().filter(|w| w.starts_with("REMOVE")).collect::<Vec<_>>(), [&format!("REMOVE d1 icon={ICON}")]);
}

#[test]
fn present_probe_keeps_an_uncopied_desktop_kickoff() {
    let setup = format!("{TOP_PANEL} top.addWidget('org.sky.kickoff'); writes.length = 0; D[0] = dkApplet(dk(1, 0, ['{ICON}']), 0, 1798, {{favorites: ['old']}}, {{popupWidth: 637}});");
    let Some((lines, writes)) = run_js(&setup, ENSURE_KICKOFF_JS, &format!("skyEnsureKickoff(\"Virtual-0\", \"{ICON}\", {EXCLUSIVE_ZONE}, false);")) else { return };
    assert_eq!(lines, ["present 0,0,2880,1800"]);
    assert!(writes.iter().all(|w| w.starts_with("PANEL")), "{writes:?}");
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
    assert!(script.contains("org.sky.kickoff"));
}

/// The line, the writes and the panel rows of ONE call per name, with a stock kickoff (`id`, config as a JS object) added to panel 7 first.
const TOP_PANEL: &str = "var top = svc(7, 0, []); top.location = 'top'; P.push(top); D.push(dk(1, 0, []));";

#[test]
fn a_stock_only_panel_is_migrated_in_place_with_its_favorites_client() {
    // stock Kickoff without a client id of its own (its default, empty): the id it used is derived from the widget id
    let setup = format!("{TOP_PANEL} withStock(top, 41, {{icon: 'x.svg', favorites: ['a.desktop'], paneSwap: true}});");
    let Some((lines, writes)) = run_js(&setup, ENSURE_KICKOFF_JS, &format!("skyEnsureKickoff(\"Virtual-0\", \"{ICON}\", {EXCLUSIVE_ZONE}, false);\nskyEnsureKickoff(\"Virtual-0\", \"{ICON}\", {EXCLUSIVE_ZONE});\nskyEnsureKickoff(\"Virtual-0\", \"{ICON}\", {EXCLUSIVE_ZONE});")) else { return };
    assert_eq!(lines, ["absent 0,0,2880,1800", "added 0,0,2880,1800", "present 0,0,2880,1800"]);
    let keys = |prefix: &str| writes.iter().filter(|w| w.starts_with(prefix)).cloned().collect::<Vec<_>>();
    assert_eq!(writes.iter().filter(|w| w.contains("addWidget")).count(), 1, "{writes:?}");
    assert_eq!(
        keys("config"),
        [
            "config General icon=x.svg".to_string(),
            "config General favorites=a.desktop".to_string(),
            "config General paneSwap=true".to_string(),
            "config General favoritesClientId=org.kde.plasma.kickoff.favorites.instance-41".to_string(),
            format!("config General icon={ICON}"),
        ]
    );
    // the old widget goes after the new one is written and reloaded, and is the only thing removed; one widget stays
    let reload = writes.iter().position(|w| w == "reload");
    let removed = writes.iter().position(|w| w.starts_with("REMOVE"));
    assert!(reload < removed && reload.is_some(), "{writes:?}");
    assert_eq!(keys("REMOVE"), ["REMOVE org.kde.plasma.kickoff@41"]);
    assert!(writes.last().is_some_and(|row| row.ends_with(" org.sky.kickoff")), "{writes:?}");
}

#[test]
fn a_stock_client_id_is_kept_and_the_probe_writes_nothing() {
    let setup = format!("{TOP_PANEL} withStock(top, 41, {{favoritesClientId: 'mine'}}); withStock(top, 42, {{}});");
    let Some((lines, writes)) = run_js(&setup, ENSURE_KICKOFF_JS, &format!("skyEnsureKickoff(\"Virtual-0\", \"{ICON}\", {EXCLUSIVE_ZONE}, false);")) else { return };
    assert_eq!(lines, ["absent 0,0,2880,1800"]);
    assert!(writes.iter().all(|w| w.starts_with("PANEL")), "a probe changes nothing: {writes:?}");
    let Some((lines, writes)) = run_js(&setup, ENSURE_KICKOFF_JS, &format!("skyEnsureKickoff(\"Virtual-0\", \"{ICON}\", {EXCLUSIVE_ZONE});")) else { return };
    assert_eq!(lines, ["added 0,0,2880,1800"]);
    assert!(writes.contains(&"config General favoritesClientId=mine".to_string()), "{writes:?}");
    // two stock widgets: the first one's config is copied, both go, one own widget stays
    assert_eq!(writes.iter().filter(|w| w.starts_with("REMOVE")).count(), 2, "{writes:?}");
    assert!(writes.last().is_some_and(|row| row.ends_with(" org.sky.kickoff")), "{writes:?}");
}

#[test]
fn both_present_after_a_crash_finishes_the_job_without_a_second_widget() {
    // the new widget already carries the marker: nothing is copied again, the old one is removed, nothing is added
    let setup = format!("{TOP_PANEL} var n = top.addWidget('org.sky.kickoff'); n.currentConfigGroup = ['General']; n.writeConfig('favoritesClientId', 'kept'); writes.length = 0; withStock(top, 41, {{favorites: ['old']}});");
    let Some((lines, writes)) = run_js(&setup, ENSURE_KICKOFF_JS, &format!("skyEnsureKickoff(\"Virtual-0\", \"{ICON}\", {EXCLUSIVE_ZONE}, false);\nskyEnsureKickoff(\"Virtual-0\", \"{ICON}\", {EXCLUSIVE_ZONE});\nskyEnsureKickoff(\"Virtual-0\", \"{ICON}\", {EXCLUSIVE_ZONE});")) else { return };
    assert_eq!(lines, ["absent 0,0,2880,1800", "added 0,0,2880,1800", "present 0,0,2880,1800"]);
    assert!(!writes.iter().any(|w| w.contains("addWidget") || w.contains("favorites=") || w.contains("favoritesClientId")), "{writes:?}");
    assert_eq!(writes.iter().filter(|w| w.starts_with("REMOVE")).collect::<Vec<_>>(), ["REMOVE org.kde.plasma.kickoff@41"]);
    // the new widget lacks the marker (the crash came while copying): the copy is done again, then the old one goes
    let setup = format!("{TOP_PANEL} var n = top.addWidget('org.sky.kickoff'); n.currentConfigGroup = ['General']; n.writeConfig('favorites', ['half']); writes.length = 0; withStock(top, 41, {{favorites: ['old']}});");
    let Some((lines, writes)) = run_js(&setup, ENSURE_KICKOFF_JS, &format!("skyEnsureKickoff(\"Virtual-0\", \"{ICON}\", {EXCLUSIVE_ZONE});")) else { return };
    assert_eq!(lines, ["added 0,0,2880,1800"]);
    assert!(!writes.iter().any(|w| w.contains("addWidget")), "{writes:?}");
    assert!(writes.contains(&"config General favoritesClientId=org.kde.plasma.kickoff.favorites.instance-41".to_string()), "{writes:?}");
    assert_eq!(writes.iter().filter(|w| w.starts_with("REMOVE")).count(), 1);
}

#[test]
fn a_panel_with_only_the_own_kickoff_is_left_alone() {
    let setup = format!("{TOP_PANEL} top.addWidget('org.sky.kickoff'); writes.length = 0;");
    let Some((lines, writes)) = run_js(&setup, ENSURE_KICKOFF_JS, &format!("skyEnsureKickoff(\"Virtual-0\", \"{ICON}\", {EXCLUSIVE_ZONE}, false);\nskyEnsureKickoff(\"Virtual-0\", \"{ICON}\", {EXCLUSIVE_ZONE});")) else { return };
    assert_eq!(lines, ["present 0,0,2880,1800", "present 0,0,2880,1800"]);
    assert!(writes.iter().all(|w| w.starts_with("PANEL")), "{writes:?}");
}

#[test]
fn an_unknown_own_package_changes_nothing_and_the_stock_applet_stays() {
    // a panel with a stock kickoff: nothing is added, copied or removed
    let setup = format!("knownWidgetTypes = ['org.kde.plasma.kickoff']; {TOP_PANEL} withStock(top, 41, {{favorites: ['a']}});");
    let Some((lines, writes)) = run_js(&setup, ENSURE_KICKOFF_JS, &format!("skyEnsureKickoff(\"Virtual-0\", \"{ICON}\", {EXCLUSIVE_ZONE});")) else { return };
    assert_eq!(lines, ["no-package 0,0,2880,1800"]);
    assert!(writes.iter().all(|w| w.starts_with("PANEL")), "{writes:?}");
    // a screen without a launcher panel: no panel is created for an applet that cannot be put in it
    let setup = "knownWidgetTypes = []; D.push(dk(1, 0, []));";
    let Some((lines, writes)) = run_js(setup, ENSURE_KICKOFF_JS, &format!("skyEnsureKickoff(\"Virtual-0\", \"{ICON}\", {EXCLUSIVE_ZONE});")) else { return };
    assert_eq!(lines, ["no-package 0,0,2880,1800"]);
    assert!(writes.is_empty(), "{writes:?}");
}

// ---------------------------------------------------------------------------------------------------------------------
// the service applets (notifications, clipboard): `ENSURE_SERVICE_JS` against the same model, plus panels of a type and `new Panel`
// ---------------------------------------------------------------------------------------------------------------------

const SERVICE_MODEL: &str = r#"
var knownPanelTypes = ["org.kde.panel", "org.sky.svc"];
var knownWidgetTypes = ["org.kde.plasma.kickoff", "org.sky.kickoff", "org.kde.plasma.notifications"];
function Panel(type) {
    var p = mk('p', 100 + P.length, -1, []);
    p.type = type;
    writes.push("new Panel(" + type + ")");
    P.push(p);
    return p;
}
// a widget given by its plugin name is a real model widget; an own kickoff of this model is one whose copy is whole (it has the marker)
function svc(id, screen, widgets) {
    var p = mk('p', id, screen, []); p.type = "org.sky.svc";
    widgets.forEach(function (plugin) {
        var w = newWidget(plugin, p);
        if (plugin === "org.sky.kickoff") { w.cfg.favoritesClientId = "kept"; }
        p.w.push(w);
    });
    return p;
}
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
