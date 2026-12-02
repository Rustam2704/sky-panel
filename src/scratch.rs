use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

pub(crate) struct ScratchDir(PathBuf);

impl ScratchDir {
    pub(crate) fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("sky-panel-test-{name}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir(&path).expect("create scratch directory");
        Self(path)
    }

    pub(crate) fn path(&self) -> &Path { &self.0 }

    pub(crate) fn as_path(&self) -> &Path { &self.0 }

    pub(crate) fn join<P: AsRef<Path>>(&self, path: P) -> PathBuf { self.0.join(path) }
}

impl std::ops::Deref for ScratchDir {
    type Target = Path;
    fn deref(&self) -> &Path { self.path() }
}

impl AsRef<Path> for ScratchDir {
    fn as_ref(&self) -> &Path { self.path() }
}

impl Drop for ScratchDir {
    fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
}

#[cfg(test)]
mod tests {
    use super::ScratchDir;

    #[test]
    fn removed_on_drop() {
        let dir = ScratchDir::new("drop");
        let path = dir.path().to_path_buf();
        assert!(path.is_dir());
        drop(dir);
        assert!(!path.exists());
    }

    #[test]
    fn same_name_is_unique() {
        let first = ScratchDir::new("same");
        let second = ScratchDir::new("same");
        assert_ne!(first.path(), second.path());
    }
}
