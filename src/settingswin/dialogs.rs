//! The modal dialogs of the settings window: the colour chooser (`KQuickControls.ColorButton`'s dialog, no alpha channel) and the font
//! chooser (`QtQuick.Dialogs.FontDialog`, family only: the pages take `selectedFont.family`). Both are drawn over a dimmed window.

use super::geom::Rect;
use super::input::{Ev, Key};
use super::kit::{Align, Gui, T, with_alpha};
use super::wl::Waker;
use std::sync::mpsc::{self, Receiver};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogOut {
    None,
    Accept,
    Cancel,
}

fn dialog_key_out(ev: Option<&Ev>, consumed: bool, field_finished: bool, ok_enabled: bool) -> DialogOut {
    match ev {
        Some(Ev::Key(Key::Enter, _)) if ok_enabled && (!consumed || field_finished) => DialogOut::Accept,
        Some(Ev::Key(Key::Escape, _)) if !consumed => DialogOut::Cancel,
        _ => DialogOut::None,
    }
}

#[cfg(test)]
mod key_tests {
    use super::*;
    use super::super::input::Mods;

    #[test]
    fn single_line_enter_accepts_only_with_enabled_ok() {
        let enter = Ev::Key(Key::Enter, Mods::default());
        // The field consumes Enter after reporting that editing finished.
        assert_eq!(dialog_key_out(Some(&enter), true, true, true), DialogOut::Accept);
        assert_eq!(dialog_key_out(Some(&enter), true, true, false), DialogOut::None);
    }

    #[test]
    fn textarea_enter_stays_a_newline() {
        let enter = Ev::Key(Key::Enter, Mods::default());
        assert_eq!(dialog_key_out(Some(&enter), true, false, true), DialogOut::None);
    }
}

/// `"#rrggbb"` of a colour (lower case, two digits per channel: `SkyColorField.hex`, QML:20).
pub fn hex_of(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

/// A typed colour: `#rrggbb` or `rrggbb`.
pub fn parse_hex_input(s: &str) -> Option<[u8; 3]> {
    let t = s.trim();
    let t = t.strip_prefix('#').unwrap_or(t);
    if t.len() != 6 || !t.is_ascii() {
        return None;
    }
    let ch = |i: usize| u8::from_str_radix(&t[i..i + 2], 16).ok();
    Some([ch(0)?, ch(2)?, ch(4)?])
}

/// Sorted without regard to case, without repeats (what `fc-list : family | sort -u` gives).
fn sorted_unique(mut v: Vec<String>) -> Vec<String> {
    v.sort_by_key(|s| s.to_lowercase());
    v.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    v
}

/// The family names of `fc-list : family` text (`Family A,Family B` per line: the first name, sorted, without repeats).
#[cfg(test)]
pub fn parse_fc_families(text: &str) -> Vec<String> {
    sorted_unique(text.lines().filter_map(|l| l.split(',').next()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
}

/// The installed font families (fontconfig, the same database the panel's font lookups read).
pub fn installed_families() -> Vec<String> {
    let names = crate::render::text::fc::families(&crate::render::text::fc::FcConfig::current());
    sorted_unique(names.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
}

impl Gui<'_> {
    /// Dims the window, draws the dialog frame of `size` centred in `win` with its title; returns the frame.
    pub fn dialog_frame(&mut self, win: Rect, size: (f64, f64), title: &str) -> Rect {
        self.fill(win, 0.0, [0, 0, 0, 150]);
        let w = size.0.min(win.w - 24.0);
        let h = size.1.min(win.h - 24.0);
        let f = Rect::new(win.x + ((win.w - w) / 2.0).trunc(), win.y + ((win.h - h) / 2.0).trunc(), w, h);
        self.fill(f.inset(-3.0), 8.0, [0, 0, 0, 90]);
        self.fill(f, 6.0, self.pal.window);
        self.stroke(f, 6.0, self.pal.border, 1.0);
        self.text_in(Rect::new(f.x + 16.0, f.y + 10.0, f.w - 32.0, 26.0), title, T::BOLD, Align::Left);
        self.fill(Rect::new(f.x, f.y + 40.0, f.w, 1.0), 0.0, self.pal.border);
        f
    }

    /// OK / Cancel at the bottom of a dialog frame. Enter accepts and Escape cancels when no field took the key.
    pub fn dialog_buttons(&mut self, f: Rect, ok_enabled: bool) -> DialogOut {
        let y = f.bottom() - 42.0;
        let ok = self.button("dlg.ok", Rect::new(f.right() - 16.0 - 96.0 - 8.0 - 96.0, y, 96.0, 30.0), Some("dialog-ok"), "OK", ok_enabled);
        let cancel = self.button("dlg.cancel", Rect::new(f.right() - 16.0 - 96.0, y, 96.0, 30.0), Some("dialog-cancel"), "Cancel", true);
        if ok {
            return DialogOut::Accept;
        }
        if cancel {
            return DialogOut::Cancel;
        }
        DialogOut::None
    }

    /// Escape / Enter of a dialog, to call after its widgets.
    pub fn dialog_keys(&mut self, ok_enabled: bool) -> DialogOut {
        self.dialog_keys_after_field(ok_enabled, false)
    }

    /// Like [`Self::dialog_keys`], with a single-line field's `finished` result from this pass.
    pub fn dialog_keys_after_field(&mut self, ok_enabled: bool, field_finished: bool) -> DialogOut {
        let out = dialog_key_out(self.ev.as_ref(), self.consumed_already(), field_finished, ok_enabled);
        if out != DialogOut::None {
            self.consume();
        }
        out
    }
}

/// The colour chooser.
pub struct ColourDialog {
    pub title: String,
    pub rgb: [u8; 3],
    pub hex: String,
}

impl ColourDialog {
    /// `initial`: `#rrggbb` (the colour set, or the default colour that is shown dimmed).
    pub fn new(title: &str, initial: &str) -> ColourDialog {
        let rgb = parse_hex_input(initial).unwrap_or([0x80, 0x80, 0x80]);
        ColourDialog { title: title.to_string(), rgb, hex: hex_of(rgb) }
    }

    pub fn result(&self) -> String {
        hex_of(self.rgb)
    }

    pub fn frame(&mut self, g: &mut Gui, win: Rect) -> DialogOut {
        let f = g.dialog_frame(win, (380.0, 290.0), &self.title);
        let x = f.x + 16.0;
        let swatch = Rect::new(f.right() - 16.0 - 72.0, f.y + 56.0, 72.0, 72.0);
        g.fill(swatch, 4.0, [self.rgb[0], self.rgb[1], self.rgb[2], 255]);
        g.stroke(swatch, 4.0, g.pal.border, 1.0);
        let names = ["Red", "Green", "Blue"];
        for (i, name) in names.iter().enumerate() {
            let y = f.y + 52.0 + i as f64 * 28.0;
            g.label(Rect::new(x, y, 50.0, 24.0), name, T::NORMAL);
            if let Some(v) = g.slider(&format!("dlg.colour.{i}"), Rect::new(x + 52.0, y, 150.0, 24.0), f64::from(self.rgb[i]), 0.0, 255.0, 1.0) {
                self.rgb[i] = v.round().clamp(0.0, 255.0) as u8;
                self.hex = hex_of(self.rgb);
            }
            g.text_in(Rect::new(x + 206.0, y, 30.0, 24.0), &self.rgb[i].to_string(), T::NORMAL, Align::Right);
        }
        let y = f.y + 52.0 + 3.0 * 28.0 + 12.0;
        g.label(Rect::new(x, y, 50.0, 28.0), "Hex", T::NORMAL);
        let out = g.text_field("dlg.colour.hex", Rect::new(x + 52.0, y, 110.0, 28.0), &mut self.hex, "#rrggbb", true);
        if out.changed
            && let Some(c) = parse_hex_input(&self.hex)
        {
            self.rgb = c;
        }
        if out.finished {
            self.hex = hex_of(self.rgb);
        }
        match g.dialog_buttons(f, true) {
            DialogOut::None => g.dialog_keys_after_field(true, out.finished),
            o => o,
        }
    }
}

/// The font chooser.
pub struct FontDialog {
    pub title: String,
    families: Vec<(String, String)>,
    shown: Vec<usize>,
    shown_filter: String,
    receiver: Option<Receiver<Vec<String>>>,
    pub filter: String,
    pub selected: String,
}

impl FontDialog {
    /// `current`: the family shown selected (the current font, or the application's default font family).
    pub fn new(title: &str, families: Vec<String>, current: &str) -> FontDialog {
        let mut dialog = FontDialog {
            title: title.to_string(), families: Vec::new(), shown: Vec::new(), shown_filter: String::new(), receiver: None,
            filter: String::new(), selected: current.to_string(),
        };
        dialog.set_families(families);
        dialog
    }

    pub fn open_with(title: &str, current: &str, waker: Waker, loader: impl FnOnce() -> Vec<String> + Send + 'static) -> FontDialog {
        let mut dialog = FontDialog::new(title, Vec::new(), current);
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(loader());
            waker();
        });
        dialog.receiver = Some(receiver);
        dialog
    }

    pub fn woken(&mut self) {
        if let Some(receiver) = &self.receiver && let Ok(families) = receiver.try_recv() {
            self.set_families(families);
            self.receiver = None;
        }
    }

    fn set_families(&mut self, families: Vec<String>) {
        self.families = families.into_iter().map(|name| {
            let lower = name.to_lowercase();
            (name, lower)
        }).collect();
        self.rebuild_shown();
    }

    fn rebuild_shown(&mut self) {
        self.shown_filter = self.filter.clone();
        let needle = self.filter.to_lowercase();
        self.shown = self.families.iter().enumerate().filter_map(|(i, (_, lower))| lower.contains(&needle).then_some(i)).collect();
    }

    fn sync_shown(&mut self) -> bool {
        if self.filter == self.shown_filter { return false; }
        self.rebuild_shown();
        true
    }

    pub fn frame(&mut self, g: &mut Gui, win: Rect) -> DialogOut {
        let f = g.dialog_frame(win, (460.0, 460.0), &self.title);
        let x = f.x + 16.0;
        let filter_finished = g.text_field("dlg.font.filter", Rect::new(x, f.y + 52.0, f.w - 32.0, 28.0), &mut self.filter, "Search", true).finished;
        self.sync_shown();
        let list = Rect::new(x, f.y + 90.0, f.w - 32.0, f.h - 90.0 - 56.0);
        let shown = &self.shown;
        let row_h = 26.0;
        let id = g.id("dlg.font.list");
        g.focusable(id, true);
        let off = g.scroll_offset(id ^ 0x11, list, row_h * shown.len() as f64);
        match g.ev.clone() {
            Some(Ev::Down(_, y)) if g.hit(list) => {
                g.consume();
                g.st.focus = Some(id);
                let i = ((y - list.y + off) / row_h).floor();
                if i >= 0.0 && (i as usize) < shown.len() {
                    self.selected = self.families[shown[i as usize]].0.clone();
                }
            }
            Some(Ev::Key(k @ (Key::Up | Key::Down), _)) if g.focused(id) => {
                g.consume();
                let at = shown.iter().position(|&i| self.families[i].0 == self.selected);
                let to = match (k, at) {
                    (Key::Up, Some(i)) => i.saturating_sub(1),
                    (Key::Down, Some(i)) => (i + 1).min(shown.len().saturating_sub(1)),
                    _ => 0,
                };
                if let Some(&i) = shown.get(to) {
                    self.selected = self.families[i].0.clone();
                    // keep the row visible
                    let top = to as f64 * row_h;
                    let cur = g.st.scroll.get(&(id ^ 0x11)).copied().unwrap_or(0.0);
                    if top < cur {
                        g.st.scroll.insert(id ^ 0x11, top);
                    } else if top + row_h > cur + list.h {
                        g.st.scroll.insert(id ^ 0x11, top + row_h - list.h);
                    }
                }
            }
            _ => {}
        }
        g.fill(list, 3.0, g.pal.field);
        g.stroke(list, 3.0, if g.focused(id) { g.pal.accent } else { g.pal.border }, 1.0);
        let hover = g.hit(list).then(|| ((g.st.pointer.1 - list.y + off) / row_h).floor());
        g.clipped(list.inset(1.0), |g| {
            for (i, &index) in shown.iter().enumerate() {
                let s = &self.families[index].0;
                let y = list.y + 1.0 + i as f64 * row_h - off;
                if y + row_h < list.y || y > list.bottom() {
                    continue;
                }
                let row = Rect::new(list.x + 1.0, y, list.w - 2.0, row_h);
                if *s == self.selected {
                    g.fill(row, 0.0, with_alpha(g.pal.accent, 0.6));
                } else if hover == Some(i as f64) {
                    g.fill(row, 0.0, with_alpha(g.pal.accent, 0.2));
                }
                g.text_in(Rect::new(row.x + 8.0, row.y, row.w - 16.0, row.h), s, T::NORMAL, Align::Left);
            }
        });
        match g.dialog_buttons(f, !self.selected.is_empty()) {
            DialogOut::None => g.dialog_keys_after_field(!self.selected.is_empty(), filter_finished),
            o => o,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, mpsc};

    #[test]
    fn hex_round_trip() {
        assert_eq!(hex_of([0x0d, 0x8e, 0xcb]), "#0d8ecb");
        assert_eq!(parse_hex_input("#0D8ECB"), Some([0x0d, 0x8e, 0xcb]));
        assert_eq!(parse_hex_input(" 0d8ecb "), Some([0x0d, 0x8e, 0xcb]));
        assert_eq!(parse_hex_input("#0d8ec"), None);
        assert_eq!(parse_hex_input("#0d8ecg"), None);
        assert_eq!(parse_hex_input("#0d8ecé"), None);
    }

    #[test]
    fn families_come_sorted_and_unique() {
        let text = "Noto Sans,Noto Sans Regular\nDejaVu Sans\nnoto sans\n\nAdobe Source,Source\n";
        assert_eq!(parse_fc_families(text), vec!["Adobe Source", "DejaVu Sans", "Noto Sans"]);
    }

    #[test]
    fn colour_dialog_starts_from_the_given_colour() {
        let d = ColourDialog::new("Accent colour", "#0d8ecb");
        assert_eq!(d.result(), "#0d8ecb");
        let d = ColourDialog::new("x", "");
        assert_eq!(d.result(), "#808080");
    }

    #[test]
    fn dialog_tab_order_starts_with_left_ok_button() {
        let source = include_str!("dialogs.rs");
        let buttons = source.split("pub fn dialog_buttons").nth(1).unwrap_or_default();
        let ok = buttons.find("self.button(\"dlg.ok\"").unwrap_or(usize::MAX);
        let cancel = buttons.find("self.button(\"dlg.cancel\"").unwrap_or(usize::MAX);
        assert!(ok < cancel);
    }

    #[test]
    fn consumed_field_enter_accepts_dialog() {
        let enter = Ev::Key(Key::Enter, Default::default());
        assert_eq!(dialog_key_out(Some(&enter), true, true, true), DialogOut::Accept);
        assert_eq!(dialog_key_out(Some(&enter), true, true, false), DialogOut::None);
    }

    #[test]
    fn font_filter_matches_case_insensitively_and_reuses_shown_indices() {
        let mut dialog = FontDialog::new("Fonts", vec!["Noto Sans".into(), "Fira Code".into(), "Sans Serif".into()], "Noto Sans");
        dialog.filter = "sAnS".into();
        assert!(dialog.sync_shown());
        assert_eq!(dialog.shown, vec![0, 2]);
        let indices = dialog.shown.as_ptr();
        assert!(!dialog.sync_shown());
        assert_eq!(dialog.shown.as_ptr(), indices);
        dialog.filter = "CODE".into();
        assert!(dialog.sync_shown());
        assert_eq!(dialog.shown, vec![1]);
    }

    #[test]
    fn font_worker_result_arrives_on_woken() {
        let (wake_tx, wake_rx) = mpsc::channel();
        let mut dialog = FontDialog::open_with("Fonts", "Current", Arc::new(move || { wake_tx.send(()).unwrap(); }), || vec!["Loaded".into()]);
        assert_eq!(dialog.selected, "Current");
        wake_rx.recv().unwrap();
        assert!(dialog.shown.is_empty());
        dialog.woken();
        assert_eq!(dialog.families[dialog.shown[0]].0, "Loaded");
        assert_eq!(dialog.selected, "Current");
    }
}
