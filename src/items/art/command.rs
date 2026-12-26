//! `sky-panel icons`: the collection from a terminal, for the person or the program that makes a set of pictures.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use super::set::{Folder, KINDS, looks, states};
use super::{collection, dir};

const USAGE: &str = "usage: sky-panel icons                    list all sets, the built-in ones and your own\n       sky-panel icons check [<folder>]    say what is wrong with your sets, or with the one in <folder> (.../<item>/<id>)\n       sky-panel icons rules [<item>]      what an item can show: its looks, its pictures, and which of them can move";

/// The rules as a table: what `docs/bar-icons.md` holds a copy of.
pub fn rules(kinds: &[&str]) -> String {
    let mut out = String::new();
    for kind in kinds {
        let _ = writeln!(out, "{kind}");
        for how in looks(kind) {
            let _ = writeln!(out, "  \"how\": \"{}\" - {}", how.word(), how.what());
            for state in states(kind, *how) {
                let marks = match (state.needed, state.moves) {
                    (true, true) => "needed, can move",
                    (true, false) => "needed",
                    (false, true) => "can move",
                    (false, false) => "",
                };
                let _ = writeln!(out, "    {:<9} {marks:<17} {}", state.name, state.what);
            }
        }
    }
    out
}

/// What is wrong with the set in `path`, whose last two parts are the item and the name of the set. The pictures are read as well.
fn check(path: &Path) -> Vec<String> {
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let under = path.parent().and_then(Path::file_name).and_then(|k| k.to_str()).unwrap_or_default();
    let Some(kind) = KINDS.into_iter().find(|k| *k == under) else {
        return vec![format!("lies in the folder `{under}`; a set lies in the folder of its item: {}", KINDS.join(", "))];
    };
    let folder = Folder::at(path, kind);
    match folder.open() {
        Err(wrong) => wrong,
        Ok(_) => super::BarArt::default().take(kind, &folder).err().into_iter().collect(),
    }
}

/// The folders under `dir`, by name.
fn folders(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|f| f.path()).filter(|p| p.is_dir()).collect();
    found.sort();
    found
}

/// Runs the command; the answer is what it prints and its exit code (0 = all is well, 1 = a set breaks the rules, 2 = not understood).
pub fn run(args: &[String], dir: Option<&Path>) -> (String, i32) {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut out = String::new();
    match (words.as_slice(), dir) {
        ([], Some(dir)) => {
            for kind in KINDS {
                let _ = writeln!(out, "{kind}");
                for e in collection(dir, kind, "en") {
                    let of = if e.own { "own" } else { "built in" };
                    let wrong = if e.wrong.is_empty() { String::new() } else { format!("  BROKEN: {}", e.wrong.join("; ")) };
                    let _ = writeln!(out, "  {:<24} {of:<9} {}{wrong}", e.id, e.name);
                }
            }
            let _ = writeln!(out, "your own sets: {}/<item>/<id>/", dir.display());
            (out, 0)
        }
        (["check"], Some(dir)) => {
            let sets: Vec<PathBuf> = folders(dir).iter().flat_map(|item| folders(item)).collect();
            let mut broken = 0;
            for set in &sets {
                for wrong in check(set) {
                    broken += 1;
                    let _ = writeln!(out, "{}: {wrong}", set.strip_prefix(dir).unwrap_or(set).display());
                }
            }
            let _ = writeln!(out, "{} sets in {}: {}", sets.len(), dir.display(), if broken == 0 { "all keep the rules".to_string() } else { format!("{broken} things are wrong") });
            (out, i32::from(broken > 0))
        }
        (["check", folder], _) => {
            let wrong = check(Path::new(folder));
            for line in &wrong {
                let _ = writeln!(out, "{line}");
            }
            if wrong.is_empty() {
                out.push_str("the set keeps the rules\n");
            }
            (out, i32::from(!wrong.is_empty()))
        }
        (["rules"], _) => (rules(&KINDS), 0),
        (["rules", item], _) if KINDS.contains(item) => (rules(&[item]), 0),
        _ => (format!("{USAGE}\n"), 2),
    }
}

pub fn main(args: &[String]) -> i32 {
    let (text, code) = run(args, dir(&|name| std::env::var(name).ok()).as_deref());
    if code == 2 { eprint!("{text}") } else { print!("{text}") }
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_misplaced_set_is_named_with_the_reason_and_the_exit_code_says_so() {
        let shelf = crate::scratch::ScratchDir::new("icons-command");
        let put = |item: &str, id: &str| {
            let folder = shelf.path().join(item).join(id);
            std::fs::create_dir_all(&folder).expect("folder");
            std::fs::write(folder.join("icon.json"), r#"{"for":"audio","how":"fill"}"#).expect("json");
            tiny_skia::Pixmap::new(8, 8).expect("pixmap").save_png(folder.join("full.png")).expect("png");
            folder.display().to_string()
        };
        let ask = |words: &[&str]| run(&words.iter().map(|w| w.to_string()).collect::<Vec<_>>(), Some(shelf.path()));
        let ear = put("audio", "ear");
        assert_eq!(ask(&["check"]).1, 0);
        assert_eq!(ask(&["check", &ear]), ("the set keeps the rules\n".into(), 0));
        let cain = put("memory", "cain");
        let why = "is made for `audio` and lies in the folder of `memory`";
        assert_eq!(ask(&["check", &cain]), (format!("{why}\n"), 1));
        let (text, code) = ask(&["check"]);
        assert!(code == 1 && text.starts_with(&format!("memory/cain: {why}\n")), "{text}");
        let (list, code) = ask(&[]);
        assert!(code == 0 && list.contains(&format!("BROKEN: {why}")) && list.contains("built in"), "{list}");
        assert_eq!((ask(&["rules", "audio"]).1, ask(&["rules", "clock"]).1, ask(&["paint"]).1), (0, 2, 2));
        assert_eq!(check(&shelf.path().join("audio").join("nothing")).len(), 1);
    }
}
