use std::collections::HashMap;

use super::count::{self, Dialog, ScopeDefaults};
use super::scan::Key;

#[derive(Default)]
pub struct Book {
    dialogs: HashMap<Key, Dialog>,
    defaults: ScopeDefaults,
}

impl Book {
    pub fn replace_all(&mut self, dialogs: impl IntoIterator<Item = (Key, Dialog)>) {
        self.dialogs = dialogs.into_iter().collect();
    }

    pub fn put(&mut self, key: Key, dialog: Option<Dialog>) {
        if let Some(dialog) = dialog { self.dialogs.insert(key, dialog); }
        else { self.dialogs.remove(&key); }
    }

    pub fn set_defaults(&mut self, defaults: ScopeDefaults) { self.defaults = defaults; }

    pub fn count(&self, now: i32) -> i64 {
        count::count(self.dialogs.values().copied(), self.defaults, now)
    }

    pub fn next_mute_end(&self, now: i32) -> Option<i32> {
        self.dialogs.values().filter_map(|d| d.mute_until)
            .chain([self.defaults.users, self.defaults.groups, self.defaults.channels].into_iter().flatten())
            .filter(|&until| until > now && until != i32::MAX).min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telegram::count::{Folder, Kind};
    fn dialog(folder: Folder, mute_until: Option<i32>) -> Dialog {
        Dialog { folder, kind: Kind::User, unread_count: 2, unread_mark: false, mute_until }
    }
    #[test]
    fn put_remove_and_folder_move() {
        let mut b = Book::default();
        b.put(Key::User(1), Some(dialog(Folder::Main, None)));
        assert_eq!(b.count(10), 2);
        b.put(Key::User(1), Some(dialog(Folder::Archive, None)));
        assert_eq!(b.dialogs[&Key::User(1)].folder, Folder::Archive);
        assert_eq!(b.count(10), 2);
        b.put(Key::User(1), None);
        assert_eq!(b.count(10), 0);
    }
    #[test]
    fn defaults_replace_and_mute_deadline() {
        let mut b = Book::default();
        b.replace_all([(Key::User(1), dialog(Folder::Main, None)), (Key::Chat(2), dialog(Folder::Archive, Some(i32::MAX)))]);
        b.set_defaults(ScopeDefaults { users: Some(20), groups: Some(30), channels: None });
        assert_eq!(b.count(10), 0);
        assert_eq!(b.next_mute_end(10), Some(20));
        assert_eq!(b.count(20), 2);
        assert_eq!(b.next_mute_end(20), Some(30));
        b.set_defaults(ScopeDefaults::default());
        assert_eq!(b.next_mute_end(10), None);
        b.replace_all([]);
        assert_eq!(b.count(10), 0);
    }
}
