//! The X11 clipboard of the kit's text fields: the `CLIPBOARD` selection, text only, in UTF-8 (`UTF8_STRING` and
//! `text/plain;charset=utf-8`; a paste falls back to Latin-1 `STRING` when the owner has no UTF-8). A copy makes the runner's own
//! unmapped window the selection's owner and answers every `SelectionRequest` from the copied text (`TARGETS` lists what it
//! offers); a paste asks the owner to convert into a property of that window and reads it when `SelectionNotify` comes, in pieces
//! when the owner sends it `INCR`. Nothing waits: every step is an event of the runner's loop.

use std::rc::Rc;
use std::time::{Duration, Instant};

use x11rb::connection::RequestConnection;
use x11rb::protocol::xproto::{
    self, AtomEnum, ConnectionExt as _, EventMask, PropMode, Property, PropertyNotifyEvent, SelectionClearEvent, SelectionNotifyEvent,
    SelectionRequestEvent,
};
use x11rb::wrapper::ConnectionExt as _;

use super::super::input::Ev;
use super::super::surface::SurfaceId;
use super::X;
use crate::log;

const MAX_PASTE: usize = 16 * 1024 * 1024;

fn fits_paste(existing: usize, chunk: usize, bytes_after: u32) -> bool {
    bytes_after == 0 && existing.checked_add(chunk).is_some_and(|n| n <= MAX_PASTE)
}

/// A paste on its way: the surface it goes to, the type asked for, the pieces of an `INCR` transfer.
pub(super) struct Paste {
    pub(super) id: SurfaceId,
    pub(super) target: xproto::Atom,
    pub(super) time: xproto::Timestamp,
    pub(super) incr: Option<Vec<u8>>,
    pub(super) deadline: Option<Instant>,
}

pub(super) fn incr_expired(deadline: Option<Instant>, now: Instant) -> bool {
    deadline.is_some_and(|at| at <= now)
}

fn matches_paste(p: &Paste, e: &SelectionNotifyEvent, requestor: xproto::Window, selection: xproto::Atom, property: xproto::Atom) -> bool {
    e.requestor == requestor && e.selection == selection && e.target == p.target && e.time == p.time
        && (e.property == property || e.property == x11rb::NONE)
}

/// The text of a selection property of `kind` (`UTF8_STRING` and the MIME type are UTF-8, `STRING` is Latin-1).
fn decode(bytes: &[u8], latin: bool) -> String {
    if latin {
        bytes.iter().map(|b| char::from(*b)).collect()
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

impl X {
    fn clip_error(&self, error: &str) {
        log::error(&format!("{}-clipboard", self.log_name), &[("error", error)]);
    }

    fn clip_too_large(&self) {
        log::warn(&format!("{}-clipboard", self.log_name), &[("error", "paste exceeds 16 MiB")]);
    }

    /// Ctrl+C / Ctrl+X in a field: the runner's window owns `CLIPBOARD` with `text` from now on.
    pub(super) fn copy(&mut self, text: String) {
        let owner = self.clip_win;
        let set = self.conn.set_selection_owner(owner, self.atoms.CLIPBOARD, self.time);
        let owned = set.ok().and_then(|_| self.conn.get_selection_owner(self.atoms.CLIPBOARD).ok()).and_then(|c| c.reply().ok());
        match owned {
            Some(r) if r.owner == owner => self.copied = Some(text.into_bytes().into()),
            _ => self.clip_error("the selection was not taken"),
        }
    }

    /// Ctrl+V in a field of surface `id`: the text this process copied goes in at once; otherwise the owner is asked for UTF-8.
    pub(super) fn paste(&mut self, id: SurfaceId) {
        if let Some(text) = self.copied.clone() {
            return self.pasted(id, &String::from_utf8_lossy(&text));
        }
        let target = self.atoms.UTF8_STRING;
        if self.request_paste(target).is_some() {
            self.pasting = Some(Paste { id, target, time: self.time, incr: None, deadline: None });
        }
    }

    fn request_paste(&self, target: xproto::Atom) -> Option<()> {
        let asked = self.conn.convert_selection(self.clip_win, self.atoms.CLIPBOARD, target, self.atoms.SKY_CLIP, self.time);
        if let Err(e) = asked {
            self.clip_error(&format!("convert: {e}"));
            return None;
        }
        Some(())
    }

    /// The pasted text for surface `id`: typed into its focused field as `Ev::Text`; a surface that went away gets nothing.
    fn pasted(&mut self, id: SurfaceId, text: &str) {
        if !text.is_empty() && self.index(id).is_some() {
            self.push(id, Ev::Text(text.to_string()));
        }
    }

    /// The owner answered a paste: the property is read (and deleted, which is also the go of an `INCR` transfer); no property =
    /// the owner could not give that type, UTF-8 is tried once more as `STRING`.
    pub(super) fn selection_notify(&mut self, e: &SelectionNotifyEvent) {
        let Some(p) = self.pasting.as_mut() else { return };
        if !matches_paste(p, e, self.clip_win, self.atoms.CLIPBOARD, self.atoms.SKY_CLIP) {
            return;
        }
        if e.property == x11rb::NONE {
            if p.target == self.atoms.UTF8_STRING {
                // the second request carries the time of now (a key release may have moved it): its answer must match that
                p.target = AtomEnum::STRING.into();
                p.time = self.time;
                if self.request_paste(AtomEnum::STRING.into()).is_none() {
                    self.pasting = None;
                }
            } else {
                self.pasting = None;
            }
            return;
        }
        let Some(reply) = self.read_clip_property() else {
            self.pasting = None;
            return;
        };
        if reply.type_ == self.atoms.INCR {
            if let Some(p) = self.pasting.as_mut() {
                p.incr = Some(Vec::new());
                p.deadline = Some(Instant::now() + Duration::from_secs(5));
            }
            return;
        }
        if let Some(p) = self.pasting.take() {
            let text = decode(&reply.value, reply.type_ == u32::from(AtomEnum::STRING));
            self.pasted(p.id, &text);
        }
    }

    /// A piece of an `INCR` paste: appended; the empty piece ends it.
    pub(super) fn clip_property(&mut self, e: &PropertyNotifyEvent) {
        if e.window != self.clip_win || e.atom != self.atoms.SKY_CLIP || e.state != Property::NEW_VALUE {
            return;
        }
        if !self.pasting.as_ref().is_some_and(|p| p.incr.is_some()) {
            return;
        }
        let Some(reply) = self.read_clip_property() else {
            self.pasting = None;
            return;
        };
        let latin = reply.type_ == u32::from(AtomEnum::STRING);
        if reply.value.is_empty() {
            if let Some(Paste { id, incr: Some(bytes), .. }) = self.pasting.take() {
                self.pasted(id, &decode(&bytes, latin));
            }
        } else if let Some(Paste { incr: Some(bytes), .. }) = self.pasting.as_mut() {
            if fits_paste(bytes.len(), reply.value.len(), 0) {
                bytes.extend_from_slice(&reply.value);
                if let Some(p) = self.pasting.as_mut() {
                    p.deadline = Some(Instant::now() + Duration::from_secs(5));
                }
            } else {
                self.pasting = None;
                self.clip_too_large();
            }
        }
    }

    fn read_clip_property(&self) -> Option<xproto::GetPropertyReply> {
        let cookie = self.conn.get_property(true, self.clip_win, self.atoms.SKY_CLIP, AtomEnum::ANY, 0, (MAX_PASTE / 4 + 1) as u32);
        match cookie.map_err(|e| e.to_string()).and_then(|c| c.reply().map_err(|e| e.to_string())) {
            Ok(r) if fits_paste(0, r.value.len(), r.bytes_after) => Some(r),
            Ok(_) => {
                let _ = self.conn.delete_property(self.clip_win, self.atoms.SKY_CLIP);
                self.clip_too_large();
                None
            }
            Err(e) => {
                self.clip_error(&format!("read: {e}"));
                None
            }
        }
    }

    /// Another client reads what this one copied: `TARGETS` = the types offered; a UTF-8 type = the text; anything else is
    /// refused (the property `None`). Text too long for one request is refused too (this runner sends no `INCR`).
    pub(super) fn selection_request(&mut self, e: &SelectionRequestEvent) {
        let property = if e.property == x11rb::NONE { e.target } else { e.property };
        let a = &self.atoms;
        let utf8 = [a.UTF8_STRING, a.TEXT_PLAIN_UTF8, a.TEXT_PLAIN_UTF8_UPPER];
        let answered = match (&self.copied, e.selection == a.CLIPBOARD) {
            (Some(_), true) if e.target == a.TARGETS => {
                let offer = [a.TARGETS, a.UTF8_STRING, a.TEXT_PLAIN_UTF8, a.TEXT_PLAIN_UTF8_UPPER];
                self.conn.change_property32(PropMode::REPLACE, e.requestor, property, AtomEnum::ATOM, &offer).is_ok()
            }
            (Some(text), true) if utf8.contains(&e.target) && text.len() + 64 < self.conn.maximum_request_bytes() => {
                let data: Rc<[u8]> = Rc::clone(text);
                self.conn.change_property8(PropMode::REPLACE, e.requestor, property, e.target, &data).is_ok()
            }
            _ => false,
        };
        let notify = SelectionNotifyEvent {
            response_type: xproto::SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: e.time,
            requestor: e.requestor,
            selection: e.selection,
            target: e.target,
            property: if answered { property } else { x11rb::NONE },
        };
        if let Err(err) = self.conn.send_event(false, e.requestor, EventMask::NO_EVENT, notify) {
            self.clip_error(&format!("notify: {err}"));
        }
    }

    /// Another client took the selection: this one's text is offered no longer.
    pub(super) fn selection_clear(&mut self, e: &SelectionClearEvent) {
        if e.selection == self.atoms.CLIPBOARD {
            self.copied = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incr_deadline_expires_only_after_five_seconds_without_a_chunk() {
        let now = Instant::now();
        let at = now + Duration::from_secs(5);
        assert!(!incr_expired(None, now + Duration::from_secs(10)));
        assert!(!incr_expired(Some(at), now + Duration::from_secs(4)));
        assert!(incr_expired(Some(at), at));
    }

    #[test]
    fn paste_limit_covers_one_property_and_all_incr_chunks() {
        assert!(fits_paste(0, MAX_PASTE, 0));
        assert!(!fits_paste(0, MAX_PASTE + 1, 0));
        assert!(!fits_paste(0, 1, 1));
        assert!(fits_paste(MAX_PASTE - 1, 1, 0));
        assert!(!fits_paste(MAX_PASTE - 1, 2, 0));
    }

    #[test]
    fn selection_notify_must_match_the_pending_request() {
        let p = Paste { id: 1, target: 10, time: 123, incr: None, deadline: None };
        let mut e = SelectionNotifyEvent { response_type: xproto::SELECTION_NOTIFY_EVENT, sequence: 0, time: 123, requestor: 2, selection: 3, target: 10, property: 4 };
        assert!(matches_paste(&p, &e, 2, 3, 4));
        e.time = 122;
        assert!(!matches_paste(&p, &e, 2, 3, 4));
        e.time = 123;
        e.target = 11;
        assert!(!matches_paste(&p, &e, 2, 3, 4));
        e.target = 10;
        e.property = 5;
        assert!(!matches_paste(&p, &e, 2, 3, 4));
        e.property = x11rb::NONE;
        assert!(matches_paste(&p, &e, 2, 3, 4));
    }

    #[test]
    fn a_pasted_property_is_utf8_or_latin1() {
        assert_eq!(decode("абв".as_bytes(), false), "абв");
        assert_eq!(decode(b"caf\xe9", true), "café");
        assert_eq!(decode(b"caf\xe9", false), "caf\u{fffd}");
    }
}
