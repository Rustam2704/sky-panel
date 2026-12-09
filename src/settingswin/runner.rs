//! What every runner of the kit does the same way, whatever the window system: keys as the kit's events (from xkb keysyms), the
//! popup bookkeeping (what a press outside dismisses, what goes with a surface), the surface diff against [`App::surfaces`], the
//! one deadline timer, the motion-compressed event queue and the theme text. `wl.rs` and `x11.rs` both build on it.

use std::collections::HashMap;
use std::time::Instant;

use xkbcommon::xkb::{self, Keysym};

use super::input::{Ev, Key, Mods};
use super::surface::{SurfaceId, SurfaceSpec};
#[cfg(doc)]
use super::surface::App;

/// The theme text of the windows: the Sky theme file (`theme::theme_path`), else the built-in theme. A machine without a Sky theme
/// (a plain X11 or Wayland session) starts with [`crate::theme::BUILT_IN`] rather than without a window.
pub fn theme_text() -> String {
    let path = crate::theme::theme_path(|k| std::env::var(k).ok());
    let fallback = |path: &str, reason: &str| {
        eprintln!("theme-fallback path={path} reason={reason}");
        crate::theme::BUILT_IN.to_string()
    };
    let Some(path) = path else { return fallback("none", "missing") };
    let name = path.display().to_string();
    match std::fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(_) => text,
            Err(e) => fallback(&name, &format!("invalid json: {e}")),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => fallback(&name, "missing"),
        Err(e) => fallback(&name, &format!("unreadable: {e}")),
    }
}

/// A key as the kit's events: Ctrl+letter is `Key::Char`, named keys are `Key`s, other text is `Ev::Text`.
pub fn key_events(keysym: Keysym, utf8: Option<&str>, mods: Mods) -> Vec<Ev> {
    let named = match keysym {
        Keysym::Left => Some(Key::Left),
        Keysym::Right => Some(Key::Right),
        Keysym::Up => Some(Key::Up),
        Keysym::Down => Some(Key::Down),
        Keysym::Home => Some(Key::Home),
        Keysym::End => Some(Key::End),
        Keysym::Page_Up => Some(Key::PageUp),
        Keysym::Page_Down => Some(Key::PageDown),
        Keysym::BackSpace => Some(Key::Backspace),
        Keysym::Delete => Some(Key::Delete),
        Keysym::Return | Keysym::KP_Enter => Some(Key::Enter),
        Keysym::Escape => Some(Key::Escape),
        Keysym::ISO_Left_Tab => Some(Key::ShiftTab),
        Keysym::Tab => Some(if mods.shift { Key::ShiftTab } else { Key::Tab }),
        Keysym::space => Some(Key::Space),
        _ => None,
    };
    if let Some(k) = named {
        let mut out = vec![Ev::Key(k, mods)];
        // a space is also text for a field that has the focus
        if k == Key::Space && !mods.ctrl && !mods.alt {
            out.push(Ev::Text(" ".to_string()));
        }
        return out;
    }
    if mods.ctrl
        && let Some(c) = keysym.key_char()
    {
        return vec![Ev::Key(Key::Char(c.to_ascii_lowercase()), mods)];
    }
    match utf8 {
        Some(t) if !mods.ctrl && !mods.alt && !t.is_empty() && !t.chars().any(char::is_control) => vec![Ev::Text(t.to_string())],
        _ => Vec::new(),
    }
}

/// The number of a function key F1..F24 (`None` for any other key).
pub fn function_key(keysym: Keysym) -> Option<u8> {
    let (raw, f1) = (keysym.raw(), Keysym::F1.raw());
    (f1..f1 + 24).contains(&raw).then(|| (raw - f1 + 1) as u8)
}

/// A key as the events of [`run_app`](super::wl::run_app): a function key is `Key::F(n)` (with the modifiers), everything else as [`key_events`].
pub fn app_key_events(keysym: Keysym, utf8: Option<&str>, mods: Mods) -> Vec<Ev> {
    match function_key(keysym) {
        Some(n) => vec![Ev::Key(Key::F(n), mods)],
        None => key_events(keysym, utf8, mods),
    }
}

/// The character every key gives in the first layout (xkb layout 0, shift level 0) of the keymap text the compositor sent, by evdev
/// code (the xkb keycode - 8, `KeyEvent::raw_code`): the source of `Gui::phys`. Keys without a printable character are left out; a
/// keymap that does not compile gives an empty table.
pub fn phys_table(keymap_text: &str) -> HashMap<u32, char> {
    let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    let Some(km) = xkb::Keymap::new_from_string(&ctx, keymap_text.to_string(), xkb::KEYMAP_FORMAT_TEXT_V1, xkb::COMPILE_NO_FLAGS) else {
        return HashMap::new();
    };
    let mut out = HashMap::new();
    for code in km.min_keycode().raw().max(8)..=km.max_keycode().raw() {
        let sym = km.key_get_syms_by_level(xkb::Keycode::new(code), 0, 0).first().copied();
        if let Some(c) = sym.and_then(|s| s.key_char())
            && !c.is_control()
        {
            out.insert(code - 8, c);
        }
    }
    out
}

/// Ctrl + a letter of a non-Latin layout (Ctrl+ф on the Russian layout) as the letter of the same key in the first layout (Ctrl+A on
/// us,ru), as GTK and Qt match shortcuts (REGISTER RU-5): a `Key::Char` of a non-ASCII character becomes `Key::Char(phys)` when the
/// first layout gives an ASCII letter there. Everything else, typed text included, is unchanged.
pub fn latin_ctrl(evs: Vec<Ev>, phys: Option<char>) -> Vec<Ev> {
    let latin = phys.filter(char::is_ascii_alphabetic).map(|c| c.to_ascii_lowercase());
    evs.into_iter()
        .map(|ev| match (ev, latin) {
            (Ev::Key(Key::Char(c), m), Some(l)) if !c.is_ascii() => Ev::Key(Key::Char(l), m),
            (ev, _) => ev,
        })
        .collect()
}

/// One live surface as the popup bookkeeping sees it: its parent (popups only) and whether it grabs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Node {
    pub(crate) id: SurfaceId,
    pub(crate) parent: Option<SurfaceId>,
    pub(crate) grab: bool,
}

/// The surfaces to destroy with `roots`: the roots and every popup under them, children before their parents (`tree` is in creation
/// order, where a parent always comes before its popups; a popup is destroyed before the surface it hangs on).
pub(crate) fn close_order(tree: &[Node], roots: &[SurfaceId]) -> Vec<SurfaceId> {
    let mut gone: Vec<SurfaceId> = Vec::new();
    for n in tree {
        if roots.contains(&n.id) || n.parent.is_some_and(|p| gone.contains(&p)) {
            gone.push(n.id);
        }
    }
    gone.reverse();
    gone
}

/// What a press on surface `on` dismisses (in [`close_order`]): every grabbing popup that is neither `on` nor above it in its chain
/// of parents, with the popups under it. A press on a popup's parent popup closes only the popups above that parent.
pub(crate) fn outside_press(tree: &[Node], on: SurfaceId) -> Vec<SurfaceId> {
    let mut chain = vec![on];
    let mut at = on;
    while let Some(p) = tree.iter().find(|n| n.id == at).and_then(|n| n.parent) {
        if chain.contains(&p) {
            break;
        }
        chain.push(p);
        at = p;
    }
    let roots: Vec<SurfaceId> = tree.iter().filter(|n| n.grab && !chain.contains(&n.id)).map(|n| n.id).collect();
    close_order(tree, &roots)
}

/// Keeps a dismissed popup closed while the app still lists it (it learnt of the dismissal in `popup_done` and leaves it out on its
/// next turn): `dismissed` forgets an id the app no longer lists, `want` loses the ids still dismissed.
pub(crate) fn admit(dismissed: &mut Vec<SurfaceId>, want: &mut Vec<SurfaceSpec>) {
    dismissed.retain(|d| want.iter().any(|w| w.id == *d));
    want.retain(|w| !dismissed.contains(&w.id));
}

/// What a runner's `reconcile` does to go from the surfaces that exist (`have`: id and title) to the ones the app wants.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Diff {
    /// ids to destroy
    pub(crate) destroy: Vec<SurfaceId>,
    /// indexes into `want` to create, in the app's order
    pub(crate) create: Vec<usize>,
    /// indexes into `want` of existing surfaces whose title changed
    pub(crate) retitle: Vec<usize>,
}

pub(crate) fn surface_diff(have: &[(SurfaceId, &str)], want: &[SurfaceSpec]) -> Diff {
    let mut d = Diff { destroy: have.iter().map(|h| h.0).filter(|id| !want.iter().any(|w| w.id == *id)).collect(), ..Diff::default() };
    for (i, w) in want.iter().enumerate() {
        // a repeated id counts once (the first spec)
        if want[..i].iter().any(|v| v.id == w.id) {
            continue;
        }
        match have.iter().find(|h| h.0 == w.id) {
            None => d.create.push(i),
            Some(h) if h.1 != w.title => d.retitle.push(i),
            Some(_) => {}
        }
    }
    d
}

/// The timer to arm after a turn of the loop: `Some(new)` when it changes (`Some(None)` = remove the armed one). `armed` = the
/// instant of the armed timer, `fired` = the instant that fired last, `want` = [`App::deadline`].
pub(crate) fn timer_change(armed: Option<Instant>, fired: Option<Instant>, want: Option<Instant>) -> Option<Option<Instant>> {
    let want = want.filter(|w| Some(*w) != fired);
    (want != armed).then_some(want)
}

/// An event for the passes of one surface; `phys` = the key's character in the first layout (`Gui::phys`).
pub(crate) struct Queued {
    pub(crate) id: SurfaceId,
    pub(crate) ev: Ev,
    pub(crate) phys: Option<char>,
}

/// Queues `q`, a pointer move replacing the move it directly follows on the same surface (motion compression, as GDK and Qt do): a
/// pass reads only where the pointer is now (hover, a drag, a selection are all taken from the current position), and a mouse sends
/// hundreds of moves a second, so one logic pass per move fell behind the painting and the hover showed a second late (light-year 06.12).
/// A move after any other event (a press, a release, a leave) is kept: the order of the gestures stays as it came.
pub(crate) fn enqueue(events: &mut Vec<Queued>, q: Queued) {
    if let Ev::Move(..) = q.ev
        && let Some(last) = events.last_mut()
        && last.id == q.id
        && matches!(last.ev, Ev::Move(..))
    {
        *last = q;
        return;
    }
    events.push(q);
}
