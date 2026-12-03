//! Pure unread-count rules shared by the command and the future badge.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Folder { Main, Archive }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind { User, Group, Channel }

#[derive(Clone, Copy, Debug)]
pub struct Dialog {
    pub folder: Folder,
    pub kind: Kind,
    pub unread_count: i32,
    pub unread_mark: bool,
    pub mute_until: Option<i32>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ScopeDefaults {
    pub users: Option<i32>,
    pub groups: Option<i32>,
    pub channels: Option<i32>,
}

impl ScopeDefaults {
    pub fn for_kind(self, kind: Kind) -> Option<i32> {
        match kind {
            Kind::User => self.users,
            Kind::Group => self.groups,
            Kind::Channel => self.channels,
        }
    }
}

pub fn is_muted(dialog: &Dialog, defaults: ScopeDefaults, now: i32) -> bool {
    dialog.mute_until.or(defaults.for_kind(dialog.kind)).is_some_and(|until| until > now)
}

pub fn contribution(dialog: &Dialog, defaults: ScopeDefaults, now: i32) -> i64 {
    if is_muted(dialog, defaults, now) { return 0; }
    i64::from(dialog.unread_count.max(0)) + i64::from(dialog.unread_count == 0 && dialog.unread_mark)
}

pub fn count(dialogs: impl IntoIterator<Item = Dialog>, defaults: ScopeDefaults, now: i32) -> i64 {
    dialogs.into_iter().map(|d| contribution(&d, defaults, now)).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d() -> Dialog { Dialog { folder: Folder::Main, kind: Kind::User, unread_count: 4, unread_mark: false, mute_until: None } }

    #[test]
    fn own_mute_and_scope_default() {
        let defaults = ScopeDefaults { users: Some(200), ..Default::default() };
        assert_eq!(count([d()], defaults, 100), 0);
        assert_eq!(count([Dialog { mute_until: Some(300), ..d() }], ScopeDefaults::default(), 100), 0);
    }

    #[test]
    fn own_unmute_overrides_scope_and_expired_mute() {
        let defaults = ScopeDefaults { users: Some(200), ..Default::default() };
        assert_eq!(count([Dialog { mute_until: Some(0), ..d() }], defaults, 100), 4);
        assert_eq!(count([Dialog { mute_until: Some(99), ..d() }], defaults, 100), 4);
    }

    #[test]
    fn mark_and_archive_count() {
        let marked = Dialog { folder: Folder::Archive, unread_count: 0, unread_mark: true, ..d() };
        assert_eq!(count([marked, Dialog { folder: Folder::Archive, ..d() }], ScopeDefaults::default(), 100), 5);
        assert_eq!(count([Dialog { unread_mark: true, ..d() }], ScopeDefaults::default(), 100), 4);
    }

    #[test]
    fn silent_does_not_mute() {
        // Silent is intentionally absent from the count input: sound settings do not change unread totals.
        assert_eq!(count([d()], ScopeDefaults::default(), 100), 4);
    }
}
