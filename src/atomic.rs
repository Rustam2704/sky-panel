//! The crate's one writer of "replace a file" (S2-6): the whole text goes into a temporary file next to the target, which is then
//! renamed over it, so a reader never sees a half-written target. The temporary file is the writer's own (`<name>.tmp.<pid>.<n>`:
//! the process and a counter of this process), so two writers of the same target - two processes, or two threads of one (the
//! panel's weather menu and `sky-panel weather-locate`, S2-5) - never write into or rename away each other's file; it is removed
//! when the write or the rename failed. Weather coordinates and place share one target, so each rename publishes a complete pair.
//! Which writer's text stays is the order of their renames.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// Makes the temporary names of one process distinct.
static NEXT: AtomicU64 = AtomicU64::new(0);

/// `Path.write_text` into the writer's own temporary file, `os.replace` over `target`; the temporary file removed on failure.
pub fn replace(target: &Path, bytes: &[u8]) -> io::Result<()> {
    write(target, bytes, 0o666, false)
}

/// Durably replace a private file. The temporary inode has its final mode before any bytes are written.
pub fn replace_with_mode(target: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    write(target, bytes, mode, true)
}

/// `sync`: wait for the disk. Only a file whose loss is not repaired by the next write is worth that wait.
fn write(target: &Path, bytes: &[u8], mode: u32, sync: bool) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = target.with_file_name(format!("{name}.tmp.{}.{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let result = (|| {
        let mut file = OpenOptions::new().write(true).create_new(true).mode(mode).open(&tmp)?;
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
    fn private_replacement_has_mode_from_creation_and_is_durable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("private");
        let target = dir.join("secret");
        replace_with_mode(&target, b"key", 0o600).unwrap();
        assert_eq!(fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::read(&target).unwrap(), b"key");
    }
}
