//! The crate's one writer of "replace a file" (S2-6): the whole text goes into a temporary file next to the target, which is then
//! renamed over it, so a reader never sees a half-written target. The temporary file is the writer's own (`<name>.tmp.<pid>.<n>`:
//! the process and a counter of this process), so two writers of the same target - two processes, or two threads of one (the
//! panel's weather menu and `sky-panel weather-locate`, S2-5) - never write into or rename away each other's file; it is removed
//! when the write or the rename failed. Weather coordinates and place share one target, so each rename publishes a complete pair.
//! Which writer's text stays is the order of their renames.
//!
//! A target that is a symbolic link (settings kept in a folder of dotfiles) stays one: the file behind it is replaced, or made when the
//! link names a file that is not there. Whoever watches the folder the link stands in hears of it all the same ([`renew`]).
//!
//! The file that takes a target's place has the target's mode ([`Mode::OfReplaced`]): settings their owner closed to everybody else
//! (0600, in a folder of dotfiles or not) stay closed after the panel wrote them. Its group is the writer's, as of any new file.
//! A file that is to be closed to others also when this writer is the one that makes it is written by [`replace_or_make`].

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Makes the temporary names of one process distinct.
static NEXT: AtomicU64 = AtomicU64::new(0);

/// `Path.write_text` into the writer's own temporary file, `os.replace` over `target`; the temporary file removed on failure.
pub fn replace(target: &Path, bytes: &[u8]) -> io::Result<()> {
    write(target, bytes, Mode::OfReplaced, false)
}

/// Replace a file that is closed to others when this writer is the one that makes it: the file that takes the target's place
/// has the target's mode, and where there was none it has `fresh` from creation.
pub fn replace_or_make(target: &Path, bytes: &[u8], fresh: u32) -> io::Result<()> {
    write(target, bytes, Mode::OfReplacedOr(fresh), false)
}

/// Durably replace a private file. The temporary inode has its final mode before any bytes are written.
pub fn replace_with_mode(target: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    write(target, bytes, Mode::Given(mode), true)
}

/// Replace what stands at `target` itself: a link there gives way to the file, and the file it names is left alone.
pub fn replace_entry(target: &Path, bytes: &[u8]) -> io::Result<()> {
    put(target, bytes, Mode::Fresh, false)
}

/// Remove the file `target` names. A link stays: it names a file that is not there, as it did before that file was made.
pub fn remove(target: &Path) -> io::Result<()> {
    let file = behind_links(target)?;
    fs::remove_file(&file)?;
    if file != target {
        renew(target);
    }
    Ok(())
}

/// The mode of the file that takes a target's place.
#[derive(Clone, Copy)]
enum Mode {
    /// that of the file it replaces; where there is none, [`Mode::Fresh`]
    OfReplaced,
    /// what the umask leaves of 0o666, whatever stood there
    Fresh,
    /// this one, from creation
    Given(u32),
    /// that of the file it replaces; where there is none, this one, from creation
    OfReplacedOr(u32),
}

/// The file that opening `path` comes to: `path` itself, or behind a symbolic link its target, there or not.
fn behind_links(path: &Path) -> io::Result<PathBuf> {
    // as many links as the kernel follows
    const LINKS: usize = 40;
    let mut at = path.to_path_buf();
    for _ in 0..LINKS {
        match fs::read_link(&at) {
            Ok(to) => at = at.parent().unwrap_or_else(|| Path::new("")).join(to),
            // no link, or nothing there
            Err(_) => return Ok(at),
        }
    }
    Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{}: too many symbolic links", path.display())))
}

/// A temporary name beside `path`, the writer's own.
fn beside(path: &Path) -> PathBuf {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    path.with_file_name(format!("{name}.tmp.{}.{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)))
}

/// Put the same link in its place again. A replaced file shows in its folder as a rename into it, and that is what everybody who follows
/// a settings file watches for; the rename behind a link happens in another folder.
fn renew(link: &Path) {
    let tmp = beside(link);
    let renewed = fs::read_link(link).and_then(|to| std::os::unix::fs::symlink(to, &tmp)).and_then(|()| fs::rename(&tmp, link));
    if renewed.is_err() {
        // the file is written, which was the task; a folder that takes no new link tells its watchers nothing
        let _ = fs::remove_file(&tmp);
    }
}

fn write(target: &Path, bytes: &[u8], mode: Mode, sync: bool) -> io::Result<()> {
    let file = behind_links(target)?;
    put(&file, bytes, mode, sync)?;
    if file != target {
        renew(target);
    }
    Ok(())
}

/// `sync`: wait for the disk. Only a file whose loss is not repaired by the next write is worth that wait.
fn put(target: &Path, bytes: &[u8], mode: Mode, sync: bool) -> io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    const BITS: u32 = 0o7777;
    let tmp = beside(target);
    let result = (|| {
        let made = if let Mode::Given(mode) | Mode::OfReplacedOr(mode) = mode { mode } else { 0o666 };
        let mut file = OpenOptions::new().write(true).create_new(true).mode(made).open(&tmp)?;
        // before any byte is in the file: one closed to others is never readable by them, not for the length of a write. Asked only
        // where the modes differ; a write that cannot keep a file closed fails and leaves the file as it was
        if matches!(mode, Mode::OfReplaced | Mode::OfReplacedOr(_))
            && let Ok(replaced) = fs::metadata(target)
            && replaced.is_file()
        {
            let kept = replaced.permissions().mode() & BITS;
            if file.metadata()?.permissions().mode() & BITS != kept {
                file.set_permissions(fs::Permissions::from_mode(kept))?;
            }
        }
        file.write_all(bytes)?;
        if sync {
            file.sync_all()?;
        }
        fs::rename(&tmp, target)?;
        if sync {
            fs::File::open(target.parent().unwrap_or_else(|| Path::new(".")))?.sync_all()?;
        }
        Ok(())
    })();
    if result.is_err() {
        // a temporary file that cannot be removed has nowhere better to go; the error returned is the write's or the rename's
        let _ = fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> crate::scratch::ScratchDir {
        crate::scratch::ScratchDir::new(tag)
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir).expect("dir").flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    #[test]
    fn two_writers_of_one_file_at_once_never_fail_and_leave_no_temporary() {
        let dir = temp_dir("race");
        let target = dir.join("weather");
        std::thread::scope(|s| {
            for text in ["50.2547 28.6587\n", "49.0 30.0\n"] {
                let target = &target;
                s.spawn(move || for _ in 0..500 { replace(target, text.as_bytes()).expect("a writer failed"); });
            }
        });
        assert_eq!(names(&dir), ["weather"], "a temporary file was left behind");
        let text = fs::read_to_string(&target).expect("target");
        assert!(["50.2547 28.6587\n", "49.0 30.0\n"].contains(&text.as_str()), "{text:?}");
    }

    #[test]
    fn a_failed_rename_removes_the_temporary_and_returns_the_error() {
        let dir = temp_dir("fail");
        // a non-empty directory where the file should be: the rename over it fails
        let target = dir.join("panel.json");
        fs::create_dir_all(target.join("inside")).expect("blocking directory");
        assert!(replace(&target, b"{}\n").is_err());
        assert_eq!(names(&dir), ["panel.json"], "the temporary file was removed");
        assert!(target.is_dir());
    }

    #[test]
    fn a_link_stays_a_link_and_the_file_behind_it_is_replaced() {
        use std::os::unix::fs::symlink;
        let dir = temp_dir("link");
        for folder in ["config", "dotfiles"] {
            fs::create_dir(dir.join(folder)).expect("folder");
        }
        let link = dir.join("config/panel.json");
        // through a second link, both relative
        symlink("../dotfiles/link.json", &link).expect("link");
        symlink("panel.json", dir.join("dotfiles/link.json")).expect("second link");
        // the file behind the links is made, then replaced
        for text in ["{}\n", "{\"items\": []}\n"] {
            replace(&link, text.as_bytes()).expect("replace");
            assert_eq!(fs::read_to_string(dir.join("dotfiles/panel.json")).expect("the file"), text);
            assert_eq!(fs::read_link(&link).expect("still a link"), Path::new("../dotfiles/link.json"));
        }
        assert_eq!(names(&dir.join("config")), ["panel.json"]);
        assert_eq!(names(&dir.join("dotfiles")), ["link.json", "panel.json"]);
        remove(&link).expect("remove");
        assert_eq!(names(&dir.join("dotfiles")), ["link.json"]);
        assert!(fs::symlink_metadata(&link).expect("the link").is_symlink());
        assert!(remove(&link).is_err_and(|e| e.kind() == io::ErrorKind::NotFound));
    }

    #[test]
    fn the_file_that_replaces_one_has_its_mode_also_behind_a_link() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("mode");
        let mode = |path: &Path| fs::metadata(path).expect("the file").permissions().mode() & 0o7777;
        let (file, link) = (dir.join("panel.json"), dir.join("link.json"));
        std::os::unix::fs::symlink("panel.json", &link).expect("link");
        replace(&file, b"{}\n").expect("made");
        let fresh = mode(&file);
        // closed to others, open to the group, read only: whatever the umask of this run, at most one of them is what a new file gets
        for kept in [0o600, 0o640, 0o400] {
            fs::set_permissions(&file, fs::Permissions::from_mode(kept)).expect("chmod");
            for (target, text) in [(&file, "{\"a\": 1}\n"), (&link, "{\"a\": 2}\n")] {
                replace(target, text.as_bytes()).expect("replace");
                assert_eq!((mode(&file), fs::read_to_string(&file).expect("text")), (kept, text.to_owned()), "written to {}", target.display());
            }
        }
        // a link put in place of a file as itself takes no mode from the file it named
        replace_entry(&link, b"copy").expect("entry");
        assert_eq!((mode(&link), mode(&file)), (fresh, 0o400));
        assert_ne!(fresh, 0o400, "no umask leaves a new file read only");
        assert_eq!(names(&dir), ["link.json", "panel.json"]);
    }

    #[test]
    fn an_entry_is_replaced_whole_or_stays_the_link_it_was() {
        let dir = temp_dir("entry");
        let (entry, other) = (dir.join("one.desktop"), dir.join("other"));
        fs::write(&other, "other").expect("other");
        std::os::unix::fs::symlink("other", &entry).expect("link");
        // no temporary file can be made beside a name this long: the write fails before anything is touched
        let long = dir.join("n".repeat(250));
        std::os::unix::fs::symlink("other", &long).expect("long link");
        assert!(replace_entry(&long, b"copy").is_err());
        assert_eq!(fs::read_link(&long).expect("still a link"), Path::new("other"));
        fs::remove_file(&long).expect("rm");
        replace_entry(&entry, b"copy").expect("replace");
        assert!(fs::symlink_metadata(&entry).expect("entry").is_file());
        assert_eq!((fs::read_to_string(&entry).expect("entry"), fs::read_to_string(&other).expect("other")), ("copy".into(), "other".into()));
        assert_eq!(names(&dir), ["one.desktop", "other"]);
    }

    #[test]
    fn a_link_to_itself_is_an_error_and_stays() {
        let dir = temp_dir("loop");
        let link = dir.join("panel.json");
        std::os::unix::fs::symlink("panel.json", &link).expect("link");
        assert!(replace(&link, b"{}").is_err());
        assert_eq!(names(&dir), ["panel.json"]);
    }

    #[test]
    fn a_file_made_has_the_given_mode_and_one_replaced_keeps_its_own() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("or-make");
        let target = dir.join("state");
        let mode = || fs::metadata(&target).expect("the file").permissions().mode() & 0o7777;
        replace_or_make(&target, b"a", 0o600).expect("made");
        assert_eq!(mode(), 0o600);
        fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).expect("chmod");
        replace_or_make(&target, b"b", 0o600).expect("replaced");
        assert_eq!((mode(), fs::read_to_string(&target).expect("text")), (0o640, "b".to_owned()));
        assert_eq!(names(&dir), ["state"]);
    }

    #[test]
    fn private_replacement_has_mode_from_creation_and_is_durable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("private");
        let target = dir.join("secret");
        replace_with_mode(&target, b"key", 0o600).unwrap();
        assert_eq!(fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::read(&target).unwrap(), b"key");
    }
}
