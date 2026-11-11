//! Step 3.6, `launchers.json` single writer, with real files, real inotify and real processes (no mocks of the file system):
//!
//! * the owner's file (8 entries, the live one copied into `fixtures/launchers-owner-live.json`) parses and serialises back to the same
//!   bytes; ten lists written by the ORIGINAL Python writer (`fixtures/launchers-python.json`, made by `launchers-gen.py` running
//!   `sync_shared_launchers` of sky-genmond) are byte-equal to `dumps` and read back to the same lists (non-ASCII, quotes,
//!   control characters, astral characters, activity prefixes);
//! * the import is read-only; the seed creates the file (0700 directory) even when nothing differs and never touches an existing
//!   file; an invalid file is never overwritten; stale `.lock` / temporary files at start are harmless;
//! * two processes pinning at the same time through the lock lose nothing; the real genmond writer (python) landing between the
//!   panel's reads is seen as an external change and the next write goes on top of it; a stale whole-list write is refused;
//! * inotify: an edit by somebody else (rename, in-place write, invalid text, delete) arrives as an update; the panel's own write
//!   and the lock/temporary files do not.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use serde_json::Value;
use sky_panel::data::launchers::{self, Committed, DEFAULT_LAUNCHERS, Origin, Paths, State, Store, Update, WriteError};

const TARGET_TMP: &str = env!("CARGO_TARGET_TMPDIR");
const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
const GENMOND: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../desktop-hosts/spectre/bin/sky-genmond");

fn sandbox(name: &str) -> Paths {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = PathBuf::from(TARGET_TMP).join(format!("launchers-{name}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    Paths::new(dir.join("sky-desktop").join("launchers.json"))
}

fn owner_bytes() -> Vec<u8> {
    std::fs::read(PathBuf::from(FIXTURES).join("launchers-owner-live.json")).expect("owner fixture")
}

fn seed_file(paths: &Paths, bytes: &[u8]) {
    std::fs::create_dir_all(paths.file.parent().unwrap()).unwrap();
    std::fs::write(&paths.file, bytes).unwrap();
}

fn list(items: &[&str]) -> Vec<String> {
    items.iter().map(|i| i.to_string()).collect()
}

/// What genmond's `os.replace` of `launchers.json.tmp` does, as a test helper (the shape of an external writer).
fn external_replace(paths: &Paths, text: &str) {
    let tmp = paths.file.with_extension("json.tmp");
    std::fs::write(&tmp, text).unwrap();
    std::fs::rename(&tmp, &paths.file).unwrap();
}

// ---------------------------------------------------------------------------------------------------------------- format

// parity: DCK-002
// parity: PJS-010
#[test]
fn the_owners_file_round_trips_byte_for_byte() {
    let bytes = owner_bytes();
    let State::List(entries) = launchers::loads(&bytes) else { panic!("owner file must be a list") };
    assert_eq!(entries.len(), 8, "the live file at 04.11 holds 8 launchers (the card said 7)");
    assert_eq!(entries[0], "applications:io.github.fanatic.DemonWatcher.desktop");
    assert_eq!(entries[7], "applications:kitty.desktop");
    assert_eq!(launchers::dumps(&entries).as_bytes(), bytes.as_slice(), "serialise(parse(file)) == file");
    // through the store: import, a no-op change writes nothing, pin + unpin of the same launcher restores the bytes
    let paths = sandbox("owner");
    seed_file(&paths, &bytes);
    let store = Store::new(paths.clone());
    assert_eq!(store.import(), State::List(entries.clone()));
    let c = store.update(|_| false).unwrap();
    assert!(!c.wrote && !c.external && c.list == entries);
    assert_eq!(std::fs::read(&paths.file).unwrap(), bytes);
    let c = store.update(|l| launchers::add(l, "applications:new.desktop", &[launchers::NULL_UUID], &[])).unwrap();
    assert!(c.wrote && !c.external && c.list.len() == 9);
    assert_ne!(std::fs::read(&paths.file).unwrap(), bytes);
    let c = store.update(|l| launchers::remove(l, "applications:new.desktop", &[launchers::NULL_UUID], &[])).unwrap();
    assert!(c.wrote);
    assert_eq!(std::fs::read(&paths.file).unwrap(), bytes, "pin then unpin: the file is the owner's again, byte for byte");
    // reorder: move the last to the front and back
    assert!(store.update(|l| launchers::move_to(l, 7, 0)).unwrap().wrote);
    assert_eq!(store.update(|_| false).unwrap().list[0], "applications:kitty.desktop");
    assert!(store.update(|l| launchers::move_to(l, 0, 7)).unwrap().wrote);
    assert_eq!(std::fs::read(&paths.file).unwrap(), bytes);
}

// parity: DCK-002
#[test]
fn lists_written_by_the_python_original_are_byte_equal() {
    let text = std::fs::read_to_string(PathBuf::from(FIXTURES).join("launchers-python.json")).unwrap();
    let doc: Value = serde_json::from_str(&text).unwrap();
    let cases = doc["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 10);
    let mut via_genmond = 0;
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let expected = case["file"].as_str().unwrap();
        let items: Vec<String> = case["list"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
        assert_eq!(launchers::dumps(&items), expected, "{name}: dumps");
        assert_eq!(launchers::loads(expected.as_bytes()), State::List(items), "{name}: loads");
        if case["via"].as_str().unwrap().starts_with("sky-genmond") {
            via_genmond += 1;
        }
    }
    assert_eq!(via_genmond, 6, "six cases were written by genmond's own function");
}

// parity: DCK-002
#[test]
fn activity_prefixed_launchers_survive_the_file() {
    let paths = sandbox("activities");
    let store = Store::new(paths.clone());
    let (a, b) = ("11111111-2222-3333-4444-555555555555", "66666666-7777-8888-9999-aaaaaaaaaaaa");
    let known = list(&[a, b, "cccccccc-dddd-eeee-ffff-000000000000"]);
    store.update(|l| launchers::add(l, "applications:x.desktop", &[a], &known)).unwrap();
    store.update(|l| launchers::add(l, "applications:y.desktop", &[launchers::NULL_UUID], &known)).unwrap();
    store.update(|l| launchers::add(l, "applications:x.desktop", &[b], &known)).unwrap();
    let text = std::fs::read_to_string(&paths.file).unwrap();
    assert_eq!(text, format!("[\"[{a},{b}]\\napplications:x.desktop\",\"applications:y.desktop\"]\n"));
    let State::List(l) = launchers::loads(text.as_bytes()) else { panic!() };
    let model = launchers::load_list(&l, Some(&known));
    assert_eq!(model[0].activities, list(&[a, b]));
    assert_eq!(model[1].url, "applications:y.desktop");
}

// ---------------------------------------------------------------------------------------------------------------- import / seed

// parity: G1-201
// parity: PJS-010
#[test]
fn the_import_tells_the_states_apart_and_sets_a_broken_file_aside() {
    let paths = sandbox("import");
    let store = Store::new(paths.clone());
    assert_eq!(store.import(), State::Absent);
    assert!(!paths.file.exists() && !paths.file.parent().unwrap().exists(), "importing creates nothing");
    seed_file(&paths, b"[]\n");
    assert_eq!(store.import(), State::List(vec![]), "an empty list is a list (authoritative), not 'absent'");
    // owner 11.11 (P3-7), not the original's rule: a file that is not a list of strings is kept beside as `launchers.json.broken`
    // and the default set takes its place (the original left it alone: an empty dock that could not be mended)
    let defaults: Vec<String> = DEFAULT_LAUNCHERS.iter().map(|s| s.to_string()).collect();
    let kept = paths.file.with_file_name("launchers.json.broken");
    for bad in [&b"{}"[..], b"[1]", b"not json", b""] {
        seed_file(&paths, bad);
        assert_eq!(store.import(), State::List(defaults.clone()), "{:?}", String::from_utf8_lossy(bad));
        assert_eq!(std::fs::read(&kept).unwrap(), bad, "the person's file is kept beside");
        assert_eq!(std::fs::read_to_string(&paths.file).unwrap(), launchers::dumps(&defaults));
    }
    // a write on a broken file works from the default set; the broken bytes are beside it
    seed_file(&paths, b"{\"x\":1}");
    let c = store.update(|l| launchers::add(l, "applications:a.desktop", &[launchers::NULL_UUID], &[])).unwrap();
    assert!(c.wrote && c.list.len() == defaults.len() + 1 && c.list.iter().any(|e| e.contains("applications:a.desktop")), "{:?}", c.list);
    assert_eq!(std::fs::read(&kept).unwrap(), b"{\"x\":1}");
}

// parity: G1-202
// parity: G1-204
// parity: PJS-014
// parity: DCK-003
#[test]
fn the_seed_creates_the_file_even_without_differences_and_never_touches_an_existing_one() {
    let paths = sandbox("seed");
    let store = Store::new(paths.clone());
    let seed: Vec<String> = DEFAULT_LAUNCHERS.iter().map(|s| s.to_string()).collect();
    assert_eq!(seed[0], "applications:kitty.desktop");
    assert_eq!(seed.len(), 4);
    assert!(store.ensure(&seed).unwrap(), "absent -> created");
    assert_eq!(std::fs::read_to_string(&paths.file).unwrap(), launchers::dumps(&seed));
    let dir_mode = std::fs::metadata(paths.file.parent().unwrap()).unwrap().permissions().mode() & 0o777;
    assert_eq!(dir_mode, 0o700, "makedirs(.., 0o700)");
    assert!(!store.ensure(&list(&["applications:other.desktop"])).unwrap(), "present -> not touched");
    assert_eq!(std::fs::read_to_string(&paths.file).unwrap(), launchers::dumps(&seed));
    // an invalid file is not 'absent'
    seed_file(&paths, b"oops");
    assert!(!store.ensure(&seed).unwrap());
    assert_eq!(std::fs::read(&paths.file).unwrap(), b"oops");
    // no leftovers of the protocol besides the lock
    assert!(!paths.tmp().exists());
}

// parity: G1-202
// parity: G1-204
#[test]
fn stale_files_of_a_killed_panel_are_harmless() {
    // the restore case: the panel was killed between writing the temporary file and the rename
    let paths = sandbox("dirty");
    seed_file(&paths, &owner_bytes());
    std::fs::write(paths.tmp(), b"[\"half").unwrap();
    std::fs::write(paths.lock(), b"").unwrap();
    let store = Store::new(paths.clone());
    assert_eq!(store.import().list().len(), 8);
    assert_eq!(std::fs::read(&paths.file).unwrap(), owner_bytes(), "start with leftovers writes nothing");
    let c = store.update(|l| launchers::add(l, "applications:z.desktop", &[launchers::NULL_UUID], &[])).unwrap();
    assert!(c.wrote);
    assert_eq!(launchers::loads(&std::fs::read(&paths.file).unwrap()).list().len(), 9);
    assert!(!paths.tmp().exists(), "the stale temporary file was replaced and renamed away");
}

// ---------------------------------------------------------------------------------------------------------------- writers

#[test]
#[ignore = "child process of concurrent_writers"]
fn child_writer() {
    let Ok(spec) = std::env::var("LAUNCHERS_CHILD") else { return };
    let (dir, rest) = spec.split_once('|').unwrap();
    let (id, count) = rest.split_once('|').unwrap();
    let store = Store::new(Paths::new(PathBuf::from(dir).join("sky-desktop").join("launchers.json")));
    store.import();
    for i in 0..count.parse::<usize>().unwrap() {
        let url = format!("applications:p{id}-{i:03}.desktop");
        store.update(|l| launchers::add(l, &url, &[launchers::NULL_UUID], &[])).unwrap();
    }
}

// parity: PJS-010
// parity: DCK-002
#[test]
fn two_processes_pinning_at_once_lose_nothing() {
    let paths = sandbox("concurrent");
    seed_file(&paths, &owner_bytes());
    let dir = paths.file.parent().unwrap().parent().unwrap().to_string_lossy().into_owned();
    let exe = std::env::current_exe().unwrap();
    let n = 25;
    let children: Vec<_> = ["a", "b"]
        .iter()
        .map(|id| {
            Command::new(&exe)
                .args(["--ignored", "--exact", "child_writer", "--nocapture", "--test-threads=1"])
                .env("LAUNCHERS_CHILD", format!("{dir}|{id}|{n}"))
                .spawn()
                .unwrap()
        })
        .collect();
    for mut c in children {
        assert!(c.wait().unwrap().success(), "a child writer failed");
    }
    let State::List(l) = launchers::loads(&std::fs::read(&paths.file).unwrap()) else { panic!("the file must stay a valid list") };
    assert_eq!(l.len(), 8 + 2 * n, "no update lost");
    assert_eq!(&l[..8], launchers::loads(&owner_bytes()).list(), "the owner's entries stay in front, in order");
    for id in ["a", "b"] {
        let mine: Vec<&String> = l.iter().filter(|u| u.starts_with(&format!("applications:p{id}-"))).collect();
        assert_eq!(mine.len(), n);
        assert!(mine.windows(2).all(|w| w[0] < w[1]), "each writer's own order is kept");
    }
}

// parity: PJS-010
#[test]
fn a_writer_that_is_not_ours_is_never_overwritten_from_a_stale_picture() {
    let paths = sandbox("stale");
    seed_file(&paths, &owner_bytes());
    let store = Store::new(paths.clone());
    store.import();
    // somebody else (genmond's mirror) replaces the file with a shorter list
    external_replace(&paths, &launchers::dumps(&list(&["applications:kitty.desktop", "applications:theirs.desktop"])));
    // the whole-list write built from the old picture is refused and the newer content comes back
    let old: Vec<String> = launchers::loads(&owner_bytes()).list().to_vec();
    let mut mine = old.clone();
    mine.reverse();
    match store.set_if_unchanged(&mine) {
        Err(WriteError::Conflict(State::List(now))) => assert_eq!(now, list(&["applications:kitty.desktop", "applications:theirs.desktop"])),
        other => panic!("expected a conflict, got {other:?}"),
    }
    assert_eq!(launchers::loads(&std::fs::read(&paths.file).unwrap()).list().len(), 2, "nothing was written");
    // an operation is applied on top of THEIR content and reports that the file was not what we had seen
    let c: Committed = store.update(|l| launchers::add(l, "applications:mine.desktop", &[launchers::NULL_UUID], &[])).unwrap();
    assert!(c.wrote && c.external);
    assert_eq!(c.list, list(&["applications:kitty.desktop", "applications:theirs.desktop", "applications:mine.desktop"]));
    // after that the picture is current: the whole-list write goes through
    let c = store.set_if_unchanged(&list(&["applications:mine.desktop"])).unwrap();
    assert!(c.wrote && !c.external);
    assert_eq!(std::fs::read_to_string(&paths.file).unwrap(), launchers::dumps(&list(&["applications:mine.desktop"])));
    // the same whole list again: nothing to write
    assert!(!store.set_if_unchanged(&list(&["applications:mine.desktop"])).unwrap().wrote);
}

// parity: G1-203
// parity: G1-205
#[test]
fn the_real_genmond_writer_between_our_writes_is_seen_and_kept() {
    // sky-genmond's own function adopts a dock's list into the shared file (tmp + os.replace, no lock); python3 + PyGObject needed
    let paths = sandbox("genmond");
    seed_file(&paths, &owner_bytes());
    let store = Store::new(paths.clone());
    store.import();
    let rc = paths.file.parent().unwrap().join("appletsrc");
    std::fs::write(
        &rc,
        "[Containments][1]\nplugin=org.kde.panel\nskyRole=main\n[Containments][1][General]\nAppletOrder=2;\n\
         [Containments][1][Applets][2]\nplugin=org.sky.panel.dock\n\
         [Containments][1][Applets][2][Configuration][General]\nlaunchers=applications:genmond.desktop,applications:kitty.desktop\n",
    )
    .unwrap();
    let script = format!(
        "import importlib.machinery, importlib.util, sys\n\
         l = importlib.machinery.SourceFileLoader('g', {GENMOND:?}); s = importlib.util.spec_from_loader('g', l)\n\
         g = importlib.util.module_from_spec(s); l.exec_module(g)\n\
         print(g.sync_shared_launchers(sys.argv[1], sys.argv[2], lambda: None, {{}}, {{}}))\n"
    );
    let out = Command::new("python3").arg("-I").arg("-c").arg(&script).arg(&rc).arg(&paths.file).output().unwrap();
    if !out.status.success() {
        eprintln!("SKIP: sky-genmond cannot be imported here: {}", String::from_utf8_lossy(&out.stderr));
        return;
    }
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "True", "genmond adopted the dock's list");
    assert_eq!(launchers::loads(&std::fs::read(&paths.file).unwrap()).list(), list(&["applications:genmond.desktop", "applications:kitty.desktop"]));
    // our next write sits on genmond's content and says so
    let c = store.update(|l| launchers::add(l, "applications:mine.desktop", &[launchers::NULL_UUID], &[])).unwrap();
    assert!(c.external && c.wrote);
    assert_eq!(c.list, list(&["applications:genmond.desktop", "applications:kitty.desktop", "applications:mine.desktop"]));
    // and genmond's temporary name is not ours
    assert_ne!(paths.tmp(), paths.file.with_extension("json.tmp"));
}

// ---------------------------------------------------------------------------------------------------------------- inotify

fn updates(paths: &Paths) -> (launchers::Handle, Receiver<Update>) {
    let (tx, rx) = channel();
    let h = launchers::spawn(paths.clone(), Box::new(move |u| {
        let _ = tx.send(u);
    }))
    .unwrap();
    (h, rx)
}

fn next(rx: &Receiver<Update>) -> Update {
    rx.recv_timeout(Duration::from_secs(10)).expect("an update within 10 s")
}

// parity: G1-200
// parity: DCK-002
#[test]
fn edits_by_others_arrive_as_updates_and_our_own_writes_do_not() {
    let paths = sandbox("inotify");
    seed_file(&paths, &owner_bytes());
    let (h, rx) = updates(&paths);
    let first = next(&rx);
    assert_eq!(first.origin, Origin::Start);
    assert_eq!(first.state.list().len(), 8);
    // somebody replaces the file (rename)
    external_replace(&paths, &launchers::dumps(&list(&["applications:a.desktop"])));
    let u = next(&rx);
    assert_eq!((u.origin, u.state), (Origin::External, State::List(list(&["applications:a.desktop"]))));
    // an in-place edit (an editor that truncates and writes)
    std::fs::write(&paths.file, launchers::dumps(&list(&["applications:b.desktop", "applications:c.desktop"]))).unwrap();
    let u = next(&rx);
    assert_eq!(u.state, State::List(list(&["applications:b.desktop", "applications:c.desktop"])));
    // our own write through the handle: no update; the lock and the temporary file are in the same directory and say nothing either.
    // The proof is ordering: the NEXT update is the external one that follows, not ours.
    let c = h.add("applications:own.desktop", &[]).unwrap();
    assert!(c.wrote && !c.external);
    std::fs::write(paths.file.with_extension("json.tmp"), b"unrelated").unwrap();
    external_replace(&paths, &launchers::dumps(&list(&["applications:d.desktop"])));
    let u = next(&rx);
    assert_eq!(u.state, State::List(list(&["applications:d.desktop"])), "the update after our own write is the external one");
    // the handle's operations act on the file as it is now
    let c = h.add("applications:e.desktop", &[]).unwrap();
    assert!(!c.external, "the watcher had delivered d, so the picture was current");
    assert_eq!(c.list, list(&["applications:d.desktop", "applications:e.desktop"]));
    let c = h.move_to(0, 1).unwrap();
    assert_eq!(c.list, list(&["applications:e.desktop", "applications:d.desktop"]));
    let c = h.remove("applications:e.desktop", &[]).unwrap();
    assert_eq!(c.list, list(&["applications:d.desktop"]));
    // text that is not a list, then the file removed
    std::fs::write(&paths.file, b"[1,2]").unwrap();
    // owner 11.11 (P3-7): it is kept beside and the default set comes instead, so a pin works at once
    let defaults: Vec<String> = DEFAULT_LAUNCHERS.iter().map(|s| s.to_string()).collect();
    assert_eq!(next(&rx).state, State::List(defaults.clone()));
    assert_eq!(std::fs::read(paths.file.with_file_name("launchers.json.broken")).unwrap(), b"[1,2]");
    let c = h.add("applications:f.desktop", &[]).unwrap();
    assert!(c.wrote && c.list.len() == defaults.len() + 1, "the pin is added to the default set: {:?}", c.list);
    std::fs::remove_file(&paths.file).unwrap();
    assert_eq!(next(&rx).state, State::Absent);
    // from absent a pin creates the file
    let c = h.add("applications:g.desktop", &[]).unwrap();
    assert!(c.wrote && !c.external, "the watcher had delivered 'absent'");
    assert_eq!(std::fs::read_to_string(&paths.file).unwrap(), launchers::dumps(&list(&["applications:g.desktop"])));
    h.stop();
}

// parity: G1-201
#[test]
fn the_worker_starts_on_an_absent_directory_and_sees_the_first_file() {
    let paths = sandbox("late");
    let (h, rx) = updates(&paths);
    assert_eq!(next(&rx).state, State::Absent);
    assert!(paths.file.parent().unwrap().is_dir());
    assert!(!paths.file.exists(), "starting the watcher does not create the list");
    external_replace(&paths, &launchers::dumps(&list(&["applications:a.desktop"])));
    assert_eq!(next(&rx).state, State::List(list(&["applications:a.desktop"])));
    // an editor that deletes and re-creates the file in place: the empty file between `open(O_CREAT)` and the write is not news
    // (the first fact after 'absent' is the finished list, not an 'invalid' empty text)
    std::fs::remove_file(&paths.file).unwrap();
    assert_eq!(next(&rx).state, State::Absent);
    for round in 0..20 {
        let text = launchers::dumps(&list(&[&format!("applications:r{round}.desktop")]));
        std::fs::write(&paths.file, &text).unwrap();
        assert_eq!(next(&rx).state, State::List(list(&[&format!("applications:r{round}.desktop")])), "round {round}");
        std::fs::remove_file(&paths.file).unwrap();
        assert_eq!(next(&rx).state, State::Absent, "round {round}");
    }
    h.stop();
}
