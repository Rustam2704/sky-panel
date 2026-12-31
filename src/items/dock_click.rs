//! The click state machine of `DockInteractions.qml` (step 3.3), pure: what a click on a slot asks for, and what the right-click menu offers.
//! One instance of the QML object serves a task model: the dock's (one per panel) or the Telegram indicator's (`allowPin: false`,
//! `startWithoutWindow = sky-telegram-toggle`). Here the instance is a [`TargetId`] plus the rows of its model; the decision functions read
//! rows and answer with a [`Request`] that the application executes against the window model, the launcher store or a process.
//!
//! Translated: `clickSlot` (`DockInteractions.qml:134-153`), `click` (`:171-175`), the entries of `menu` (`:313-337`), the targets of
//! `requestWindow` (`:84-90`) as the uuids a close / minimise / activate reaches.
//!
//! `Qt.callLater` in `clickSlot` (`:135-139`) re-calls the click once the group's children are ready (the `DelegateModel`'s `rootIndex`
//! follows `selectedSlot`). A row here carries its children, so the same call runs at once with `selected` already set.

use super::dock::{is_application, launcher_url_of, windows_of};
use crate::data::launchers::without_query;
use crate::data::tasks::{Key, TopRow};
use crate::tray::LiveItem;

/// Which `DockInteractions` instance: the dock of one panel (by output name) or the Telegram indicator.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TargetId {
    Dock(String),
    Telegram,
    Application(String),
}

/// What stands behind a slot or an indicator of a program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Occupant {
    /// no window and no tray item: the program does not run as far as the panel knows
    Absent,
    /// it runs in the tray without a window: the key of its item on the bus (`ItemData::key`)
    InTray(String),
    /// its row in the model (a window or a group; in the dock also a launcher or a startup row)
    Row(Key),
}

impl Occupant {
    pub fn row(&self) -> Option<&Key> {
        match self {
            Occupant::Row(key) => Some(key),
            Occupant::Absent | Occupant::InTray(_) => None,
        }
    }

    pub fn into_row(self) -> Option<Key> {
        match self {
            Occupant::Row(key) => Some(key),
            Occupant::Absent | Occupant::InTray(_) => None,
        }
    }
}

/// What the interaction asks the rest of the panel to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// `tasks.requestActivate(idx)` of a window (`requestWindow("activate")`, `:84-90`).
    Activate { uuid: String },
    /// `tasks.requestToggleMinimized(idx)`.
    Minimize { uuid: String },
    /// `tasks.requestClose(idx)`: the windows it reaches (a group closes every child, `taskgroupingproxymodel.cpp:967-985`).
    Close { uuids: Vec<String> },
    /// Not of the original (owner 24.12.2026): the programs of these windows are ended at once, without being asked (`SIGKILL`). For a
    /// program that does not answer "Close". What it has not saved is lost, and its other windows go with it.
    ForceClose { uuids: Vec<String> },
    /// `tasks.requestNewInstance(idx)`: run the application of the row (`runApp(appData)`, `tasktools.cpp:553-577`).
    NewInstance { url: String },
    /// `startWithoutWindow()` (`:136`): the Telegram indicator shows or hides Telegram's main window (`dbus::telegram_toggle`).
    StartWithoutWindow,
    /// `tasks.requestAddLauncher(url)` (`:327-329`).
    Pin { url: String },
    /// `tasks.requestRemoveLauncher(url)`.
    Unpin { url: String },
    /// A click on a tray item (its `Activate`). `item` is the item's key on the bus; `from` and `slot` say where it was asked, which is
    /// the place given to the item: a dock launcher ([`tray_item_of_launcher`]) or an application indicator, which has no slot
    /// ([`application_click`]).
    TrayItem { item: String, from: TargetId, slot: Option<Key> },
}

/// A launcher whose application already runs without a window and sits in the tray: the click is a click on its tray item, not a second
/// start. Not in `DockInteractions.qml`: there a second start is all a launcher can do, and Zoom answers it with "Exit zoom as another zoom
/// instance is running!" and shows nothing (measured 15.11.2026: no window in 20 s; `Activate` on its item maps the window in 37 ms).
/// The item belongs to the launcher's application when the process that owns it is that application (`program_of` gives the launcher URL
/// of a process, empty when unknown), else when its `Id` is the name of the desktop file, compared without case (the item's `Id` is "the
/// application name": `zoom` and `Zoom.desktop`). The `Id` alone is not enough: many programs choose another one. Ctrl/Shift (`force_new`)
/// still starts a new instance. `items` are the live tray items; `from` is the dock the slot is in. `program_of` reads `/proc`: it is
/// called only for a launcher without a window.
pub fn tray_item_of_launcher(
    rows: &[TopRow],
    desktop_ids: &[String],
    from: &TargetId,
    slot: Option<&Key>,
    force_new: bool,
    items: &[LiveItem<'_>],
    program_of: impl Fn(u32) -> String,
) -> Option<Request> {
    let key = slot?;
    let row = rows.iter().find(|r| &r.key == key)?;
    if force_new || !row.is_launcher || !windows_of(rows, row.index, Some(row.index), desktop_ids).is_empty() {
        return None;
    }
    let url = without_query(&row.launcher_url);
    let by_process = || {
        items.iter().find(|i| {
            let program = if i.pid == 0 { String::new() } else { program_of(i.pid) };
            !program.is_empty() && without_query(&program) == url
        })
    };
    let by_id = || {
        let file = row.launcher_url.rsplit(['/', ':']).next()?;
        let name = file.strip_suffix(".desktop").unwrap_or(file);
        items.iter().find(|i| !name.is_empty() && i.id.eq_ignore_ascii_case(name))
    };
    let item = by_process().or_else(by_id)?;
    Some(Request::TrayItem { item: item.key.to_string(), from: from.clone(), slot: Some(key.clone()) })
}

/// `clickSlot(slot, forceNew)` (`DockInteractions.qml:134-153`). `slot` is the row's key (`None` = an indicator without a window).
/// `start_without_window` = the instance has a `startWithoutWindow` (the Telegram indicator).
///
/// No slot, or a slot whose row is gone: the instance's `startWithoutWindow`, else nothing, with or without Ctrl/Shift (`force_new`), and
/// `selected` (`selectedSlot`) stays as it was. A slot with a row is selected (`:140`), whatever the click then asks for. Ctrl/Shift asks
/// for a new instance of the row's application, on the Telegram indicator too. Unlike the original, a plain click on the Telegram
/// indicator never goes to its row: where the KWin script `sky-windows` of the owner's desktop runs, Telegram's main window is kept
/// out of the task list, so the rows are only its other windows (a call, the media viewer), and with a call open the click reached the
/// call and never the chats (28.12.2026). On any other desktop the main window is a row too, and the plain click is right in both
/// cases: it goes to the toggle, which chooses by title. The other windows are in the indicator's hover list. On any other instance a
/// plain click goes to the windows of the row.
pub fn click_slot(rows: &[TopRow], desktop_ids: &[String], selected: &mut Option<Key>, slot: Option<&Key>, force_new: bool, start_without_window: bool) -> Option<Request> {
    // `if (!slot) return` (:135); the original's last revision starts the instance's `startWithoutWindow` on that same line
    // first: `if (!slot) { if (startWithoutWindow) startWithoutWindow(); return }`
    let Some(row) = slot.and_then(|key| rows.iter().find(|r| &r.key == key)) else {
        return start_without_window.then_some(Request::StartWithoutWindow);
    };
    // `selectedSlot = slot` (:140); a group parent that was not selected is the callLater branch (:136-139), run at once
    *selected = Some(row.key.clone());
    let new_instance = || Some(Request::NewInstance { url: row.launcher_url.clone() });
    // `if (forceNew || (slot.isLauncher && !wins.length)) requestNewInstance` (:142-144), in two steps: the Telegram indicator's plain
    // click stands between them
    if force_new {
        return new_instance();
    }
    if start_without_window {
        return Some(Request::StartWithoutWindow);
    }
    let wins = windows_of(rows, row.index, Some(row.index), desktop_ids);
    if row.is_launcher && wins.is_empty() {
        return new_instance();
    }
    // `else if (!wins.length) return` (:145)
    if wins.is_empty() {
        return None;
    }
    // `else if (!wins.some(w => w.active)) activate(wins.find(w => !w.minimized) || wins[0])` (:146-147)
    if !wins.iter().any(|w| w.active) {
        let w = wins.iter().find(|w| !w.minimized).unwrap_or(&wins[0]);
        return Some(Request::Activate { uuid: w.uuid.clone() });
    }
    // `else if (wins.length > 1 && wins.some(w => !w.active && !w.minimized))` activate the next one after the active one (:148-150)
    if wins.len() > 1 && wins.iter().any(|w| !w.active && !w.minimized) {
        let at = wins.iter().position(|w| w.active).unwrap_or(0);
        return Some(Request::Activate { uuid: wins[(at + 1) % wins.len()].uuid.clone() });
    }
    // `else requestWindow("minimize", slot, wins.find(w => w.active) || wins[0])` (:151)
    let w = wins.iter().find(|w| w.active).unwrap_or(&wins[0]);
    Some(Request::Minimize { uuid: w.uuid.clone() })
}

/// What stands behind an application indicator: its window before its tray item. A startup or launcher row is no window. A window whose
/// program has no tray item (yet) counts too: the program runs, a click must not start it a second time.
pub fn application_occupant(rows: &[TopRow], desktop_id: &str, tray_item: Option<&str>) -> Occupant {
    match choose_row(rows.iter().filter(|r| r.is_window || r.is_group_parent), desktop_id) {
        Some(row) => Occupant::Row(row.key.clone()),
        None => tray_item.map_or(Occupant::Absent, |item| Occupant::InTray(item.to_string())),
    }
}

/// A click on an application indicator: the dock's decision for a window, a click on the tray item for a program that sits in the tray
/// (many answer a second start with nothing), the dock launcher's start for a program that does not run (`installed`: is there an
/// application with this `.desktop` file name).
pub fn application_click(
    rows: &[TopRow], desktop_ids: &[String], selected: &mut Option<Key>, desktop_id: &str, occupant: &Occupant, installed: impl Fn(&str) -> bool,
) -> Option<Request> {
    match occupant {
        Occupant::Row(key) => click_slot(rows, desktop_ids, selected, Some(key), false, false),
        Occupant::InTray(item) => Some(Request::TrayItem { item: item.clone(), from: TargetId::Application(desktop_id.to_string()), slot: None }),
        Occupant::Absent => Some(Request::NewInstance { url: launcher_url_of(desktop_id, installed) }),
    }
}

/// The windows `requestClose(indexOf(slot))` reaches: a window row closes itself; a group closes its children from the last to the second,
/// then the first one's window (`taskgroupingproxymodel.cpp:973-984`); a launcher or a startup row has no window.
pub fn close_targets(row: &TopRow) -> Vec<String> {
    if row.is_group_parent {
        let mut out: Vec<String> = row.children.iter().skip(1).rev().map(|c| c.uuid.clone()).collect();
        out.extend(row.children.first().map(|c| c.uuid.clone()));
        out
    } else if row.is_window && !row.uuid.is_empty() {
        vec![row.uuid.clone()]
    } else {
        Vec::new()
    }
}

/// One line of the menu of a slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuId {
    NewWindow,
    Pin,
    Unpin,
    Separator,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MenuEntry {
    pub id: MenuId,
    pub label: &'static str,
    pub icon: &'static str,
}

/// The buttons of a slot's action bar, in their left-to-right order.
pub fn menu_entries(row: &TopRow, allow_pin: bool) -> Vec<MenuEntry> {
    let mut out = Vec::new();
    // a window that belongs to no installed program (`window_url_from_metadata` found none) has nothing to start or to pin
    if crate::data::launchers::valid_url(&row.launcher_url) {
        out.push(MenuEntry { id: MenuId::NewWindow, label: "New", icon: "list-add" });
        if allow_pin {
            if row.pinned {
                out.push(MenuEntry { id: MenuId::Unpin, label: "Unpin", icon: "window-pin" });
            } else {
                out.push(MenuEntry { id: MenuId::Pin, label: "Pin", icon: "window-pin" });
            }
        }
    }
    if !row.is_launcher {
        out.push(MenuEntry { id: MenuId::Close, label: "Close ALL", icon: "window-close" });
    }
    out
}

#[cfg(test)]
mod bar_tests {
    use super::*;

    fn row() -> TopRow {
        TopRow {
            index: 0, key: "slot".into(), app_id: "kitty".into(), app_name: "kitty".into(),
            launcher_url: "applications:kitty.desktop".into(), is_window: true, is_launcher: false,
            is_startup: false, is_group_parent: false, demanding: false, active: false,
            minimized: false, title: "Window".into(), icon: None, desktops: Vec::new(),
            child_count: 0, children: Vec::new(), uuid: "window".into(), pinned: false,
        }
    }

    #[test]
    fn menu_entries_use_bar_labels_and_no_separator() {
        let row = row();
        let entries = menu_entries(&row, true);
        assert_eq!(entries.iter().map(|e| (e.id, e.label, e.icon)).collect::<Vec<_>>(), [
            (MenuId::NewWindow, "New", "list-add"),
            (MenuId::Pin, "Pin", "window-pin"),
            (MenuId::Close, "Close ALL", "window-close"),
        ]);
        let pinned = menu_entries(&TopRow { pinned: true, ..row }, true);
        assert_eq!((pinned[1].id, pinned[1].label, pinned[1].icon), (MenuId::Unpin, "Unpin", "window-pin"));
        assert!(!pinned.iter().any(|e| e.id == MenuId::Separator));
    }

    #[test]
    fn launcher_without_windows_and_unknown_program_have_their_own_buttons() {
        let launcher = TopRow { is_launcher: true, is_window: false, ..row() };
        assert_eq!(menu_entries(&launcher, true).iter().map(|e| e.id).collect::<Vec<_>>(), [MenuId::NewWindow, MenuId::Pin]);
        let unknown = TopRow { launcher_url: String::new(), ..row() };
        assert_eq!(menu_entries(&unknown, true).iter().map(|e| e.id).collect::<Vec<_>>(), [MenuId::Close]);
    }
}

/// The processes to end for windows whose processes are `pids` (0: the compositor does not know it): each once, never this
/// program itself, never the first process of the system.
pub fn kill_targets(pids: impl Iterator<Item = u32>, own: u32) -> Vec<u32> {
    let mut out = Vec::new();
    for pid in pids.filter(|pid| *pid > 1 && *pid != own) {
        if !out.contains(&pid) {
            out.push(pid);
        }
    }
    out
}

/// What an entry of the slot's menu does (`onClicked` of the items, `:318-336`).
pub fn menu_request(id: MenuId, row: &TopRow) -> Option<Request> {
    match id {
        MenuId::NewWindow => Some(Request::NewInstance { url: row.launcher_url.clone() }),
        MenuId::Pin => Some(Request::Pin { url: row.launcher_url.clone() }),
        MenuId::Unpin => Some(Request::Unpin { url: row.launcher_url.clone() }),
        MenuId::Close => Some(Request::Close { uuids: close_targets(row) }),
        MenuId::Separator => None,
    }
}

/// `chooseSlot` of the Telegram indicator (`indicator main.qml:143-149`): the first row whose `appId + " " + launcherUrl` contains
/// "telegram" (any case), a later one replacing it only when the chosen one demands attention and the later one does not.
pub fn telegram_slot(rows: &[TopRow]) -> Option<&TopRow> {
    application_slot(rows, "telegram")
}

/// Choose an application's window using the same attention preference as the Telegram indicator.
pub fn application_slot<'a>(rows: &'a [TopRow], desktop_id: &str) -> Option<&'a TopRow> {
    choose_row(rows.iter(), desktop_id)
}

fn choose_row<'a>(rows: impl Iterator<Item = &'a TopRow>, desktop_id: &str) -> Option<&'a TopRow> {
    let mut chosen: Option<&TopRow> = None;
    let telegram = desktop_id.strip_suffix(".desktop").unwrap_or(desktop_id).eq_ignore_ascii_case("telegram");
    for row in rows {
        // the rule by which the dock leaves out an application that stands on the bar; Telegram's is the original's substring
        let matches = is_application(&row.app_id, &row.launcher_url, desktop_id) || (telegram && format!("{} {}", row.app_id, row.launcher_url).to_ascii_lowercase().contains("telegram"));
        if matches && chosen.is_none_or(|c| c.demanding && !row.demanding) {
            chosen = Some(row);
        }
    }
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::tasks::Child;
    use crate::wayland::seat::SeatDevices;
    use smithay_client_toolkit::seat::keyboard::Modifiers;

    fn win(i: usize, app: &str, active: bool, minimized: bool) -> TopRow {
        TopRow {
            index: i,
            key: format!("w:{i}"),
            app_id: app.into(),
            app_name: app.into(),
            launcher_url: format!("applications:{app}.desktop"),
            is_window: true,
            is_launcher: false,
            is_startup: false,
            is_group_parent: false,
            demanding: false,
            active,
            minimized,
            title: format!("{app} {i}"),
            icon: None,
            desktops: Vec::new(),
            child_count: 0,
            children: Vec::new(),
            uuid: format!("{{{i}}}"),
            pinned: false,
        }
    }

    fn launcher(i: usize, app: &str) -> TopRow {
        TopRow { key: format!("l:{i}"), is_window: false, is_launcher: true, uuid: String::new(), ..win(i, app, false, false) }
    }

    fn group(i: usize, app: &str, members: &[(bool, bool)]) -> TopRow {
        let children = members
            .iter()
            .enumerate()
            .map(|(c, (active, minimized))| Child { key: format!("c{i}.{c}"), uuid: format!("{{{i}.{c}}}"), title: format!("t{c}"), icon: None, active: *active, minimized: *minimized, demanding: false, desktops: vec![] })
            .collect();
        TopRow { is_group_parent: true, child_count: members.len(), children, uuid: String::new(), active: members.iter().any(|m| m.0), minimized: members.iter().all(|m| m.1), ..win(i, app, false, false) }
    }

    fn click(rows: &[TopRow], at: usize, force: bool) -> Option<Request> {
        let mut selected = None;
        click_slot(rows, &[], &mut selected, Some(&rows[at].key), force, false)
    }

    #[test]
    fn an_application_indicator_tells_absent_from_in_the_tray_and_from_a_window() {
        let id = "org.example.Item";
        let item = ":1.64/StatusNotifierItem";
        assert_eq!(application_occupant(&[], id, None), Occupant::Absent);
        assert_eq!(application_occupant(&[win(0, "kitty", false, false)], id, None), Occupant::Absent);
        assert_eq!(application_occupant(&[], id, Some(item)), Occupant::InTray(item.into()));
        assert_eq!(application_occupant(&[win(0, id, false, false)], id, Some(item)), Occupant::Row("w:0".into()));
        assert_eq!(application_occupant(&[group(0, id, &[(false, false), (false, false)])], id, Some(item)), Occupant::Row("w:0".into()));
        // the program runs although its tray item is not there (yet)
        assert_eq!(application_occupant(&[win(0, id, false, false)], id, None), Occupant::Row("w:0".into()));
        // a startup row or a launcher is no window, and does not stand in front of a window further on
        let starting = TopRow { is_window: false, is_startup: true, ..win(0, id, false, false) };
        for row in [starting.clone(), launcher(0, id)] {
            assert_eq!(application_occupant(std::slice::from_ref(&row), id, None), Occupant::Absent);
            assert_eq!(application_occupant(&[row], id, Some(item)), Occupant::InTray(item.into()));
        }
        assert_eq!(application_occupant(&[starting, win(1, id, false, false)], id, Some(item)), Occupant::Row("w:1".into()));
    }

    #[test]
    fn an_application_indicator_starts_an_absent_program_clicks_the_tray_item_of_one_in_the_tray_and_toggles_a_window() {
        let id = "org.example.Item";
        let item = ":1.64/StatusNotifierItem";
        let mut selected = None;
        let mut ask = |rows: &[TopRow], occupant: Occupant| application_click(rows, &[], &mut selected, id, &occupant, |_| true);
        assert_eq!(ask(&[], Occupant::Absent), Some(Request::NewInstance { url: format!("applications:{id}.desktop") }));
        assert_eq!(ask(&[], Occupant::InTray(item.into())), Some(Request::TrayItem { item: item.into(), from: TargetId::Application(id.into()), slot: None }));
        assert_eq!(ask(&[win(0, id, false, false)], Occupant::Row("w:0".into())), Some(Request::Activate { uuid: "{0}".into() }));
        assert_eq!(ask(&[win(0, id, true, false)], Occupant::Row("w:0".into())), Some(Request::Minimize { uuid: "{0}".into() }));
    }

    // the id of Telegram ends in `.desktop` itself, its file is `org.telegram.desktop.desktop`
    #[test]
    fn an_absent_program_is_started_by_the_file_its_id_stands_for() {
        let installed = |file: &str| ["org.telegram.desktop.desktop", "org.kde.dolphin.desktop"].contains(&file);
        for (id, file) in [
            ("org.telegram.desktop", "org.telegram.desktop.desktop"),
            ("org.telegram.desktop.desktop", "org.telegram.desktop.desktop"),
            ("org.kde.dolphin", "org.kde.dolphin.desktop"),
            ("org.kde.dolphin.desktop", "org.kde.dolphin.desktop"),
            ("not.there", "not.there.desktop"),
        ] {
            let asked = application_click(&[], &[], &mut None, id, &Occupant::Absent, installed);
            assert_eq!(asked, Some(Request::NewInstance { url: format!("applications:{file}") }), "{id}");
        }
        // and its window is found by the same id
        let rows = [win(0, "org.telegram.desktop", false, false)];
        assert_eq!(application_occupant(&rows, "org.telegram.desktop", None), Occupant::Row("w:0".into()));
    }

    // a launcher whose application sits in the tray without a window: the click goes to its tray item (Zoom ignores a second start)
    #[test]
    fn a_launcher_of_an_app_in_the_tray_clicks_its_tray_item() {
        let rows = vec![launcher(0, "Zoom"), launcher(1, "kitty")];
        let tray = [LiveItem { key: ":1.4/StatusNotifierItem", id: "TelegramDesktop", pid: 0 }, LiveItem { key: ":1.5/StatusNotifierItem", id: "zoom", pid: 0 }];
        let dock = TargetId::Dock("DP-1".into());
        let ask = |at: usize, force: bool| tray_item_of_launcher(&rows, &[], &dock, Some(&rows[at].key), force, &tray, |_| String::new());
        assert_eq!(ask(0, false), Some(Request::TrayItem { item: ":1.5/StatusNotifierItem".into(), from: dock.clone(), slot: Some("l:0".into()) }));
        // no tray item of that application: the launcher starts it as before
        assert_eq!(ask(1, false), None);
        assert_eq!(click(&rows, 1, false), Some(Request::NewInstance { url: "applications:kitty.desktop".into() }));
        // Ctrl/Shift asks for a new instance whatever the tray holds
        assert_eq!(ask(0, true), None);
        // a window of the application is there: the window decisions of clickSlot apply
        let with_window = vec![win(0, "Zoom", false, false)];
        assert_eq!(tray_item_of_launcher(&with_window, &[], &dock, Some(&with_window[0].key), false, &tray, |_| String::new()), None);
    }

    // a program whose item carries another `Id` than its desktop file is found by the process of the item
    #[test]
    fn a_launcher_finds_its_tray_item_by_the_process_first_and_by_the_id_else() {
        let rows = vec![launcher(0, "kdeconnect")];
        let dock = TargetId::Dock("DP-1".into());
        let program_of = |pid: u32| match pid {
            10 => "applications:kdeconnect.desktop".to_string(),
            20 => "applications:other.desktop".to_string(),
            _ => String::new(),
        };
        let found = |items: &[LiveItem<'_>]| match tray_item_of_launcher(&rows, &[], &dock, Some(&rows[0].key), false, items, program_of) {
            Some(Request::TrayItem { item, .. }) => Some(item),
            _ => None,
        };
        let item = |key, id, pid| LiveItem { key, id, pid };
        let named = item("a", "KDE Connect Indicator", 10);
        assert_eq!(found(&[named]).as_deref(), Some("a"));
        // the process decides over the `Id`, whatever the order
        let by_id = item("b", "kdeconnect", 20);
        assert_eq!(found(&[by_id, named]).as_deref(), Some("a"));
        assert_eq!(found(&[named, by_id]).as_deref(), Some("a"));
        // no process, or one of no known program: the `Id`
        for pid in [0, 30] {
            assert_eq!(found(&[item("c", "KDEConnect", pid)]).as_deref(), Some("c"));
        }
        // another program's process under a foreign `Id`
        assert_eq!(found(&[item("d", "slint-tray", 20)]), None);
        assert_eq!(found(&[]), None);
    }

    #[test]
    fn processes_are_not_looked_up_when_the_click_is_not_for_the_tray() {
        let asked = std::cell::Cell::new(0);
        let program_of = |_: u32| {
            asked.set(asked.get() + 1);
            "applications:kitty.desktop".to_string()
        };
        let tray = [LiveItem { key: "a", id: "kitty", pid: 10 }];
        let dock = TargetId::Dock("DP-1".into());
        let launch = vec![launcher(0, "kitty")];
        assert_eq!(tray_item_of_launcher(&launch, &[], &dock, Some(&launch[0].key), true, &tray, program_of), None);
        let window = vec![win(0, "kitty", false, false)];
        assert_eq!(tray_item_of_launcher(&window, &[], &dock, Some(&window[0].key), false, &tray, program_of), None);
        assert_eq!(asked.get(), 0);
    }

    // DIX clickSlot: a launcher without windows starts the application
    #[test]
    fn a_launcher_without_windows_starts_the_app() {
        let rows = vec![launcher(0, "kitty")];
        assert_eq!(click(&rows, 0, false), Some(Request::NewInstance { url: "applications:kitty.desktop".into() }));
    }

    #[test]
    fn force_new_starts_another_instance_whatever_the_row_is() {
        let rows = vec![win(0, "kitty", true, false)];
        assert_eq!(click(&rows, 0, true), Some(Request::NewInstance { url: "applications:kitty.desktop".into() }));
    }

    #[test]
    fn ctrl_or_shift_left_click_on_a_running_slot_starts_new_instance() {
        let rows = vec![win(0, "kitty", false, false)];
        for (ctrl, shift) in [(true, false), (false, true)] {
            assert_eq!(click(&rows, 0, ctrl || shift), Some(Request::NewInstance { url: "applications:kitty.desktop".into() }));
        }
        assert_eq!(click(&rows, 0, false), Some(Request::Activate { uuid: "{0}".into() }));
    }

    #[test]
    fn modifiers_before_pointer_enter_still_launch_on_click() {
        let rows = vec![win(0, "kitty", false, false)];
        let mut seat = SeatDevices::default(); // No pointer has entered yet.
        seat.set_modifiers(Modifiers { ctrl: true, ..Modifiers::default() });
        // Pointer enter leaves the modifier state alone; the later click reads it.
        assert_eq!(click(&rows, 0, seat.force_new()), Some(Request::NewInstance { url: "applications:kitty.desktop".into() }));
    }

    #[test]
    fn a_window_that_is_not_active_is_activated_and_the_active_one_is_minimised() {
        let rows = vec![win(0, "kitty", false, false)];
        assert_eq!(click(&rows, 0, false), Some(Request::Activate { uuid: "{0}".into() }));
        let rows = vec![win(0, "kitty", true, false)];
        assert_eq!(click(&rows, 0, false), Some(Request::Minimize { uuid: "{0}".into() }));
    }

    #[test]
    fn a_minimised_window_is_activated_too() {
        let rows = vec![win(0, "kitty", false, true)];
        assert_eq!(click(&rows, 0, false), Some(Request::Activate { uuid: "{0}".into() }));
    }

    #[test]
    fn a_group_activates_the_first_unminimised_window_when_none_is_active() {
        let rows = vec![group(0, "kitty", &[(false, true), (false, false), (false, false)])];
        assert_eq!(click(&rows, 0, false), Some(Request::Activate { uuid: "{0.1}".into() }));
        // all minimised: the first one
        let rows = vec![group(0, "kitty", &[(false, true), (false, true)])];
        assert_eq!(click(&rows, 0, false), Some(Request::Activate { uuid: "{0.0}".into() }));
    }

    #[test]
    fn a_group_cycles_to_the_next_window_after_the_active_one_and_minimises_when_no_other_is_unminimised() {
        let rows = vec![group(0, "kitty", &[(false, false), (true, false), (false, false)])];
        assert_eq!(click(&rows, 0, false), Some(Request::Activate { uuid: "{0.2}".into() }));
        // the active one is the last: wraps to the first
        let rows = vec![group(0, "kitty", &[(false, false), (false, false), (true, false)])];
        assert_eq!(click(&rows, 0, false), Some(Request::Activate { uuid: "{0.0}".into() }));
        // the others are minimised: the active one is minimised
        let rows = vec![group(0, "kitty", &[(true, false), (false, true)])];
        assert_eq!(click(&rows, 0, false), Some(Request::Minimize { uuid: "{0.0}".into() }));
    }

    #[test]
    fn a_click_selects_its_slot_and_a_click_without_a_slot_asks_for_nothing_and_keeps_the_selection() {
        let rows = vec![group(0, "kitty", &[(false, false), (false, false)])];
        let mut selected = None;
        click_slot(&rows, &[], &mut selected, Some(&rows[0].key), false, false);
        assert_eq!(selected.as_deref(), Some("w:0"));
        assert_eq!(click_slot(&rows, &[], &mut selected, None, false, false), None);
        assert_eq!(selected.as_deref(), Some("w:0"));
    }

    /// A click on Telegram's icon: what it asks for, and the slot that is selected afterwards.
    fn telegram_click(rows: &[TopRow], slot: Option<&str>, selected: Option<&str>, force_new: bool) -> (Option<Request>, Option<Key>) {
        let mut selected = selected.map(Key::from);
        let asked = click_slot(rows, &[], &mut selected, slot.map(Key::from).as_ref(), force_new, true);
        (asked, selected)
    }

    // Telegram's rows are its other windows, here two calls: the click is still the chats', whichever row it stands on
    #[test]
    fn a_click_on_telegrams_icon_with_a_row_selects_the_row_and_asks_for_the_toggle() {
        let rows = [win(0, "org.telegram.desktop", false, false), win(1, "org.telegram.desktop", true, false)];
        for row in &rows {
            for before in [None, Some("x")] {
                assert_eq!(telegram_click(&rows, Some(&row.key), before, false), (Some(Request::StartWithoutWindow), Some(row.key.clone())), "active: {}, selected before: {before:?}", row.active);
            }
        }
    }

    #[test]
    fn ctrl_or_shift_on_telegrams_icon_with_a_row_selects_the_row_and_starts_a_new_instance() {
        let rows = [win(0, "kitty", false, false), win(1, "org.telegram.desktop", true, false)];
        let new_instance = Request::NewInstance { url: "applications:org.telegram.desktop.desktop".into() };
        for before in [None, Some("x")] {
            assert_eq!(telegram_click(&rows, Some("w:1"), before, true), (Some(new_instance.clone()), Some("w:1".into())), "selected before: {before:?}");
        }
    }

    #[test]
    fn a_click_on_telegrams_icon_without_a_row_asks_for_the_toggle_with_ctrl_or_shift_too_and_keeps_the_selection() {
        let rows = [win(0, "org.telegram.desktop", false, false)];
        for slot in [None, Some("gone")] {
            for force_new in [false, true] {
                for before in [None, Some("x")] {
                    let wanted = (Some(Request::StartWithoutWindow), before.map(Key::from));
                    assert_eq!(telegram_click(&rows, slot, before, force_new), wanted, "slot: {slot:?}, force_new: {force_new}");
                }
            }
        }
    }

    #[test]
    fn a_startup_row_and_a_gone_slot_do_nothing() {
        let mut s = win(0, "kitty", false, false);
        s.is_window = false;
        s.is_startup = true;
        assert_eq!(click(&[s], 0, false), None);
        let rows = vec![win(0, "kitty", false, false)];
        let mut selected = None;
        assert_eq!(click_slot(&rows, &[], &mut selected, Some(&"gone".to_string()), false, false), None);
    }

    #[test]
    fn the_windows_are_ordered_by_desktop_then_index() {
        let g = TopRow {
            is_group_parent: true,
            is_window: true,
            child_count: 2,
            children: vec![
                Child { key: "a".into(), uuid: "{a}".into(), title: "a".into(), icon: None, active: false, minimized: false, demanding: false, desktops: vec!["d2".into()] },
                Child { key: "b".into(), uuid: "{b}".into(), title: "b".into(), icon: None, active: false, minimized: false, demanding: false, desktops: vec!["d1".into()] },
            ],
            uuid: String::new(),
            ..win(0, "kitty", false, false)
        };
        let ids = vec!["d1".to_string(), "d2".to_string()];
        let mut selected = None;
        let req = click_slot(std::slice::from_ref(&g), &ids, &mut selected, Some(&g.key), false, false);
        assert_eq!(req, Some(Request::Activate { uuid: "{b}".into() }), "the window on the first desktop comes first");
    }

    #[test]
    fn the_menu_lists_new_window_pin_and_close_by_what_the_slot_is() {
        let mut running = win(0, "kitty", false, false);
        let ids = |r: &TopRow, pin| menu_entries(r, pin).iter().map(|e| e.id).collect::<Vec<_>>();
        assert_eq!(ids(&running, true), [MenuId::NewWindow, MenuId::Pin, MenuId::Close]);
        running.pinned = true;
        assert_eq!(ids(&running, true), [MenuId::NewWindow, MenuId::Unpin, MenuId::Close]);
        assert_eq!(ids(&running, false), [MenuId::NewWindow, MenuId::Close], "Telegram: no pin");
        let mut foreign = running.clone();
        (foreign.pinned, foreign.launcher_url) = (false, String::new());
        assert_eq!(ids(&foreign, true), [MenuId::Close], "a window of no installed program: nothing to start, nothing to pin");
        let mut l = launcher(1, "gimp");
        l.pinned = true;
        assert_eq!(ids(&l, true), [MenuId::NewWindow, MenuId::Unpin], "a launcher has no Close and no separator");
        let labels: Vec<_> = menu_entries(&running, true).iter().map(|e| (e.label, e.icon)).collect();
        assert_eq!(labels, [("New", "list-add"), ("Unpin", "window-pin"), ("Close ALL", "window-close")]);
    }

    #[test]
    fn a_menu_entry_asks_for_what_the_qml_item_does() {
        let g = group(2, "kitty", &[(false, false), (false, false), (false, false)]);
        assert_eq!(menu_request(MenuId::NewWindow, &g), Some(Request::NewInstance { url: "applications:kitty.desktop".into() }));
        assert_eq!(menu_request(MenuId::Pin, &g), Some(Request::Pin { url: "applications:kitty.desktop".into() }));
        assert_eq!(menu_request(MenuId::Unpin, &g), Some(Request::Unpin { url: "applications:kitty.desktop".into() }));
        assert_eq!(menu_request(MenuId::Close, &g), Some(Request::Close { uuids: vec!["{2.2}".into(), "{2.1}".into(), "{2.0}".into()] }), "children from the last to the second, then the first");
        assert_eq!(menu_request(MenuId::Separator, &g), None);
    }

    #[test]
    fn the_programs_of_the_windows_are_ended_once_each_and_never_the_panel_itself() {
        assert_eq!(kill_targets([40, 0, 41, 40, 7, 1].into_iter(), 7), [40, 41]);
        assert!(kill_targets([0, 1, 7].into_iter(), 7).is_empty());
    }

    #[test]
    fn telegram_picks_the_first_matching_row_and_prefers_a_calm_one_over_an_urgent_one() {
        let rows = vec![win(0, "kitty", false, false), win(1, "org.telegram.desktop", false, false), win(2, "telegram", false, false)];
        assert_eq!(telegram_slot(&rows).map(|r| r.index), Some(1));
        let mut urgent = win(1, "org.telegram.desktop", false, false);
        urgent.demanding = true;
        let rows = vec![urgent, win(2, "telegram", false, false)];
        assert_eq!(telegram_slot(&rows).map(|r| r.index), Some(2), "a later calm row replaces an urgent chosen one");
        assert!(telegram_slot(&[win(0, "kitty", false, false)]).is_none());
        // the launcher URL counts too, case-insensitively
        let mut by_url = win(0, "x", false, false);
        by_url.launcher_url = "applications:Telegram.desktop".into();
        assert_eq!(telegram_slot(&[by_url]).map(|r| r.index), Some(0));
    }
}
