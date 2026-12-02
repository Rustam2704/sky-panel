//! `zwp_text_input_v3`: the panel tells the compositor when the Wi-Fi menu's secret line (a network key or Bluetooth PIN),
//! or the weather menu's plain city search line, is being typed. Without it KWin never wakes the input method: its `InputMethod` goes
//! active only for a client that has ENABLED a text input (`inputmethod.cpp`, `textInputInterfaceV3EnabledChanged`), so in
//! tablet mode the on-screen keyboard (`sky-osk`) did not appear and a key could not be typed (owner's decision 10 of
//! 11.11.2026; bench `osk-wifi-key`).
//!
//! One owner of the state: [`TextInput::sync`] is the only place that sends `enable` / `disable`, from two facts — the
//! compositor says one of our surfaces holds the text focus (`enter` / `leave`), and the menu says a line is being typed.
//! What the input method types comes back as `commit_string` (letters) and is applied at `done`, in the protocol's order;
//! Backspace and Enter of `sky-osk` are key symbols, which KWin delivers as ordinary `wl_keyboard` keys (`forwardKeySym`).
//!
//! Secret lines use `HiddenText | SensitiveData` and `Password`; the city search uses no hints and `Normal`.
//! Not done: a preedit string (text still being composed) is not drawn — `sky-osk` commits whole letters; an input method
//! that composes (pinyin, dead keys of its own) would show its text only when it commits. Surrounding text is never sent,
//! since the active line may be secret.

use smithay_client_toolkit::dispatch2::Dispatch2;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, QueueHandle};
use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_v3::{self, ContentHint, ContentPurpose, ZwpTextInputV3};

use super::app::App;
use crate::log;

/// One edit of the typed line asked by the input method.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// `delete_surrounding_text`: bytes of UTF-8 before and after the cursor.
    Delete { before: u32, after: u32 },
    /// `commit_string`.
    Insert(String),
}

/// What arrived since the last `done`. The events only fill it; `done` applies it.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Pending {
    delete: Option<(u32, u32)>,
    commit: Option<String>,
}

impl Pending {
    pub fn delete(&mut self, before: u32, after: u32) {
        self.delete = Some((before, after));
    }

    pub fn commit(&mut self, text: Option<String>) {
        self.commit = text;
    }

    /// `zwp_text_input_v3.done`: "2. Delete requested surrounding text. 3. Insert commit string with the cursor at its end."
    /// (steps 1 and 4-6 are the preedit string, which this client does not draw). Empties itself.
    pub fn take(&mut self) -> Vec<Change> {
        let mut out = Vec::new();
        if let Some((before, after)) = self.delete.take()
            && (before > 0 || after > 0)
        {
            out.push(Change::Delete { before, after });
        }
        if let Some(text) = self.commit.take()
            && !text.is_empty()
        {
            out.push(Change::Insert(text));
        }
        out
    }
}

/// Is the text input to be enabled: only while one of our surfaces has the text focus AND a line is being typed.
pub fn wanted(focused: bool, typing: bool) -> bool {
    focused && typing
}

/// The line currently accepting input-method text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Typed {
    #[default]
    Nothing,
    Secret,
    Plain,
}

impl Typed {
    fn content_type(self) -> Option<(ContentHint, ContentPurpose)> {
        match self {
            Self::Nothing => None,
            Self::Secret => Some((ContentHint::HiddenText | ContentHint::SensitiveData, ContentPurpose::Password)),
            Self::Plain => Some((ContentHint::None, ContentPurpose::Normal)),
        }
    }
}

fn needs_sync(focused: bool, enabled: bool, current: Typed, typing: Typed) -> bool {
    let want = wanted(focused, typing != Typed::Nothing);
    want != enabled || (want && current != typing)
}

/// The seat's text input object and what the compositor was told.
#[derive(Default)]
pub struct TextInput {
    object: Option<ZwpTextInputV3>,
    /// our surface that holds the text focus (it follows the keyboard focus)
    focus: Option<WlSurface>,
    /// what the compositor was told last (`enable` / `disable` + `commit`)
    enabled: bool,
    /// Content type sent in the most recent enable transaction.
    kind: Typed,
    pending: Pending,
}

impl TextInput {
    /// The keyboard of the seat appeared: its text input object (None: the compositor has no `zwp_text_input_manager_v3`).
    pub fn attach(&mut self, object: Option<ZwpTextInputV3>) {
        self.detach();
        self.object = object;
    }

    /// The keyboard went: the object goes with it, and every fact that hung on it.
    pub fn detach(&mut self) {
        if let Some(o) = self.object.take() {
            o.destroy();
        }
        self.focus = None;
        self.enabled = false;
        self.kind = Typed::Nothing;
        self.pending = Pending::default();
    }

    fn entered(&mut self, surface: WlSurface) {
        self.focus = Some(surface);
    }

    /// `leave`: "After leave event, compositor must ignore requests from any text input instances until next enter event" —
    /// so nothing is sent; the enabled state is simply gone.
    fn left(&mut self) {
        self.focus = None;
        self.enabled = false;
        self.kind = Typed::Nothing;
        self.pending = Pending::default();
    }

    /// The single writer of the enabled state.
    pub fn sync(&mut self, typing: Typed) {
        let want = wanted(self.focus.is_some(), typing != Typed::Nothing);
        if !needs_sync(self.focus.is_some(), self.enabled, self.kind, typing) {
            return;
        }
        let Some(o) = &self.object else { return };
        if want {
            if !self.enabled { o.enable(); }
            if let Some((hint, purpose)) = typing.content_type() { o.set_content_type(hint, purpose); }
        } else {
            o.disable();
        }
        o.commit();
        self.enabled = want;
        self.kind = if want { typing } else { Typed::Nothing };
        log::info("text-input", &[("state", if want { "enabled" } else { "disabled" })]);
    }
}

/// User data of the text input object.
pub struct TextInputData;

impl Dispatch2<ZwpTextInputV3, App> for TextInputData {
    fn event(&self, app: &mut App, _: &ZwpTextInputV3, event: zwp_text_input_v3::Event, _: &Connection, _: &QueueHandle<App>) {
        match event {
            zwp_text_input_v3::Event::Enter { surface } => {
                app.text_input.entered(surface);
                app.sync_text_input();
            }
            zwp_text_input_v3::Event::Leave { .. } => app.text_input.left(),
            zwp_text_input_v3::Event::CommitString { text } => app.text_input.pending.commit(text),
            zwp_text_input_v3::Event::DeleteSurroundingText { before_length, after_length } => app.text_input.pending.delete(before_length, after_length),
            zwp_text_input_v3::Event::Done { .. } => {
                let changes = app.text_input.pending.take();
                // a text that arrives while nothing is typed (the line closed in between) has nowhere to go
                if app.text_input.enabled && !changes.is_empty() {
                    app.input_method_text(&changes);
                }
            }
            // PreeditString: not drawn (see the module text)
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn done_applies_the_delete_before_the_commit_and_empties_the_batch() {
        let mut p = Pending::default();
        p.commit(Some("ab".into()));
        p.delete(2, 1);
        assert_eq!(p.take(), vec![Change::Delete { before: 2, after: 1 }, Change::Insert("ab".into())]);
        assert_eq!(p.take(), vec![], "a second done without events changes nothing");
    }

    #[test]
    fn an_empty_commit_and_a_zero_delete_are_no_change() {
        let mut p = Pending::default();
        p.commit(Some(String::new()));
        p.delete(0, 0);
        assert_eq!(p.take(), vec![]);
        p.commit(None);
        assert_eq!(p.take(), vec![]);
    }

    #[test]
    fn a_later_event_of_the_same_batch_replaces_the_earlier_one() {
        let mut p = Pending::default();
        p.commit(Some("a".into()));
        p.commit(Some("b".into()));
        assert_eq!(p.take(), vec![Change::Insert("b".into())]);
    }

    #[test]
    fn the_text_input_is_wanted_only_with_the_focus_and_a_typed_line() {
        assert!(wanted(true, true));
        assert!(!wanted(true, false), "the menu is open but no line is typed: no keyboard on the screen");
        assert!(!wanted(false, true), "the line is typed but another window has the keyboard");
        assert!(!wanted(false, false));
    }

    #[test]
    fn without_an_object_nothing_is_claimed_enabled() {
        let mut t = TextInput::default();
        t.sync(Typed::Secret);
        assert!(!t.enabled, "no focus yet");
        t.left();
        t.sync(Typed::Nothing);
        assert!(!t.enabled);
    }

    #[test]
    fn typed_lines_choose_enablement_and_content_type() {
        assert_eq!(Typed::Nothing.content_type(), None);
        assert_eq!(Typed::Secret.content_type(), Some((ContentHint::HiddenText | ContentHint::SensitiveData, ContentPurpose::Password)));
        assert_eq!(Typed::Plain.content_type(), Some((ContentHint::None, ContentPurpose::Normal)));
        assert!(!needs_sync(false, false, Typed::Nothing, Typed::Secret));
        assert!(needs_sync(true, false, Typed::Nothing, Typed::Secret));
        assert!(!needs_sync(true, true, Typed::Secret, Typed::Secret));
        assert!(needs_sync(true, true, Typed::Secret, Typed::Plain), "changing content type needs a commit");
        assert!(needs_sync(true, true, Typed::Plain, Typed::Secret));
        assert!(needs_sync(true, true, Typed::Plain, Typed::Nothing));
    }
}
