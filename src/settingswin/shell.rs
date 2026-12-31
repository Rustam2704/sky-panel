//! The window's frame: the category list on the left, the page, and the OK / Apply / Cancel row, with the rules of Plasma's
//! `AppletConfiguration.qml` (plasma-desktop `desktoppackage/contents/configuration/`), which hosts the two pages in the original:
//! - categories "Icons" then "Look" (the plasmoids' `config.qml`, `ConfigModel`), the Icons page first (config.qml:6-14);
//! - Apply is enabled once the page signalled a change (`wasConfigurationChangedSignalSent`, :40, :166-170) and is cleared by Apply, OK
//!   and by opening a page (:467, :459, :143);
//! - OK = apply and close (:456-461); Apply = `saveConfig()` (:464-469); when a write was refused since the last of them, OK and the
//!   prompt's Apply leave the window on the page;
//! - Cancel, Escape and the window's close button = `closing()` (:42-49, :80-85): with Apply enabled the "Apply Settings" prompt opens
//!   (Apply / Discard / Cancel, :382-402) and the window stays; otherwise it closes;
//! - choosing another category with Apply enabled asks the same (:287-296); Discard opens the page anyway, the old page's session is closed
//!   and so restores its snapshot (SettingsSession.onDestruction); Apply applies and then does the same as Discard;
//! - Return = OK, Escape = Cancel when no field took the key (:480-481).
//!
//! The window size rule of SkyDialogSize.qml is in `size_rule` below.

use super::geom::Rect;
use super::input::{Ev, Key};
use super::kit::{Align, Gui, T, with_alpha};
use super::pages::{IconsPage, LookPage, icons_min_content_height};
use super::session::Runner;
#[cfg(feature = "update")]
use super::updates::UpdatesPage;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageId {
    Icons,
    Look,
    #[cfg(feature = "update")]
    Updates,
}

impl PageId {
    #[cfg(feature = "update")]
    pub const ALL: [PageId; 3] = [PageId::Icons, PageId::Look, PageId::Updates];
    #[cfg(not(feature = "update"))]
    pub const ALL: [PageId; 2] = [PageId::Icons, PageId::Look];

    pub fn name(self) -> &'static str {
        match self {
            PageId::Icons => "Icons",
            PageId::Look => "Look",
            #[cfg(feature = "update")]
            PageId::Updates => "Updates",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            PageId::Icons => "preferences-desktop-icons",
            PageId::Look => "preferences-desktop-color",
            #[cfg(feature = "update")]
            PageId::Updates => "system-software-update",
        }
    }
}

enum Page {
    Icons(Box<IconsPage>),
    Look(Box<LookPage>),
    #[cfg(feature = "update")]
    Updates(Box<UpdatesPage>),
}

impl Page {
    fn id(&self) -> PageId {
        match self {
            Page::Icons(_) => PageId::Icons,
            Page::Look(_) => PageId::Look,
            #[cfg(feature = "update")]
            Page::Updates(_) => PageId::Updates,
        }
    }

    fn session(&mut self) -> Option<&mut super::session::Session> {
        match self {
            Page::Icons(p) => Some(&mut p.session),
            Page::Look(p) => Some(&mut p.session),
            #[cfg(feature = "update")]
            Page::Updates(_) => None,
        }
    }

    fn modal_open(&self) -> bool {
        match self {
            Page::Icons(p) => p.modal_open(),
            Page::Look(p) => p.modal_open(),
            #[cfg(feature = "update")]
            Page::Updates(p) => p.modal_open(),
        }
    }
}

/// The "Apply Settings" prompt: `Some(target)` while open; the target is the page to open afterwards, or `None` to close the window.
type Prompt = Option<PageId>;

pub struct Shell {
    factory: Box<dyn Fn() -> Runner>,
    waker: super::wl::Waker,
    #[cfg(feature = "update")]
    updates_note: Option<String>,
    /// where the builds are installed: the window follows that folder
    #[cfg(feature = "update")]
    builds: Option<rustam_update::layout::Dirs>,
    /// where the pictures of bar items live (`items::art`); `None`: the window offers no such choice
    art_dir: Option<std::path::PathBuf>,
    page: Page,
    /// the Apply button's enabled state (`wasConfigurationChangedSignalSent`)
    pub apply_enabled: bool,
    /// the count of changes the page's session had when last looked at
    seen_runs: u32,
    /// the count of refused changes the page's session had at the last `apply`
    seen_refusals: u32,
    prompt: Option<Prompt>,
    /// the window should go away
    pub quit: bool,
}

const FOOT_H: f64 = 52.0;

fn minimum_window_size() -> (u32, u32) {
    (560, (icons_min_content_height() + FOOT_H).ceil() as u32)
}

#[cfg(test)]
mod minimum_tests {
    use super::*;

    #[test]
    fn icons_page_sets_minimum_window_height() {
        assert_eq!(minimum_window_size(), (560, 596));
    }
}

/// SkyDialogSize.qml:13-23: the window opens at 900 x 700, at most the screen's available area; a size the owner set by resizing is left
/// alone (the stock rule only changes the stock size, 45 x 35 grid units).
pub fn size_rule(available: Option<(u32, u32)>) -> (u32, u32) {
    match available {
        Some((w, h)) => (900.min(w), 700.min(h)),
        None => (900, 700),
    }
}

impl Shell {
    pub fn new(factory: Box<dyn Fn() -> Runner>) -> Shell {
        Self::with_waker(factory, std::sync::Arc::new(|| {}))
    }

    pub fn with_waker(factory: Box<dyn Fn() -> Runner>, waker: super::wl::Waker) -> Shell {
        Self::with_options(factory, waker, PageId::Icons, None)
    }

    pub fn with_options(factory: Box<dyn Fn() -> Runner>, waker: super::wl::Waker, initial: PageId, note: Option<String>) -> Shell {
        let page = match initial {
            PageId::Icons => Page::Icons(Box::new(IconsPage::open(factory(), factory(), waker.clone()))),
            PageId::Look => Page::Look(Box::new(LookPage::open(factory(), waker.clone()))),
            #[cfg(feature = "update")]
            PageId::Updates => Page::Updates(Box::new(UpdatesPage::open(waker.clone(), note.clone()))),
        };
        #[cfg(not(feature = "update"))]
        let _ = note;
        Shell {
            factory,
            art_dir: None,
            page,
            waker,
            #[cfg(feature = "update")]
            updates_note: note,
            #[cfg(feature = "update")]
            builds: super::updates::installed_builds(),
            apply_enabled: false,
            seen_runs: 0,
            seen_refusals: 0,
            prompt: None,
            quit: false,
        }
    }

    /// A shell that shows `page` over the builds installed in `builds`.
    #[cfg(all(test, feature = "update"))]
    pub(super) fn showing_updates(page: UpdatesPage, builds: rustam_update::layout::Dirs) -> Shell {
        Shell {
            factory: Box::new(super::session::system_runner),
            waker: std::sync::Arc::new(|| {}),
            updates_note: None,
            builds: Some(builds),
            art_dir: None,
            page: Page::Updates(Box::new(page)),
            apply_enabled: false,
            seen_runs: 0,
            seen_refusals: 0,
            prompt: None,
            quit: false,
        }
    }

    /// The Icons page offers the pictures in `dir` for the items that have them there.
    pub fn with_art(mut self, dir: Option<std::path::PathBuf>) -> Shell {
        if let Page::Icons(page) = &mut self.page {
            page.set_art_dir(dir.as_deref());
        }
        self.art_dir = dir;
        self
    }

    pub fn current(&self) -> PageId {
        self.page.id()
    }

    /// `open(item)` (:118-150): the old page goes away (its session restores unsaved changes), the new one starts from the file.
    fn open_page(&mut self, id: PageId) {
        if let Some(session) = self.page.session() { session.close(); }
        self.page = match id {
            PageId::Icons => Page::Icons(Box::new(IconsPage::open((self.factory)(), (self.factory)(), self.waker.clone()))),
            PageId::Look => Page::Look(Box::new(LookPage::open((self.factory)(), self.waker.clone()))),
            #[cfg(feature = "update")]
            PageId::Updates => Page::Updates(Box::new(UpdatesPage::open(self.waker.clone(), self.updates_note.clone()))),
        };
        if let Page::Icons(page) = &mut self.page {
            page.set_art_dir(self.art_dir.as_deref());
        }
        self.apply_enabled = false;
        self.seen_runs = 0;
        self.seen_refusals = 0;
    }

    /// `applyAction`: `saveConfig()`, the button is disabled again. False when a write of the page was refused since the last call, by this
    /// one or before it (a field writes when it loses the focus): the accepted writes are saved, but the page has to stay, with what is
    /// not written. A refusal is answered once: the next call with nothing refused anew is true, though the page still shows the error.
    pub(crate) fn apply(&mut self) -> bool {
        if let Page::Icons(p) = &mut self.page { p.commit_pending_text(); }
        self.apply_enabled = false;
        match self.page.session() {
            Some(session) => {
                session.save();
                let refusals = session.refusals;
                std::mem::replace(&mut self.seen_refusals, refusals) == refusals
            }
            None => true,
        }
    }

    /// `closing()` (:42-49): false when the prompt took over.
    pub fn request_close(&mut self) {
        if self.apply_enabled {
            self.prompt = Some(None);
        } else {
            self.quit = true;
        }
    }

    /// `categories.openCategory(item)` (:287-296)
    fn open_category(&mut self, id: PageId) {
        if id == self.page.id() {
            return;
        }
        if self.apply_enabled {
            self.prompt = Some(Some(id));
        } else {
            self.open_page(id);
        }
    }

    /// The window is going away: unsaved changes of the page's session are restored (`Component.onDestruction`).
    pub fn shutdown(&mut self) {
        if let Some(session) = self.page.session() { session.close(); }
    }

    fn sync_changes(&mut self) {
        if let Page::Icons(p) = &self.page && p.pending_text() { self.apply_enabled = true; }
        if let Some(session) = self.page.session() {
            let runs = session.runs;
            if runs != self.seen_runs {
                self.seen_runs = runs;
                self.apply_enabled = true;
            }
        }
    }

    pub fn frame(&mut self, g: &mut Gui, win: Rect) {
        g.fill(win, 0.0, g.pal.window);
        let blocked = self.prompt.is_some() || self.page.modal_open();
        let side_w = 170.0;
        let foot_h = FOOT_H;
        let content = Rect::new(win.x + side_w + 1.0, win.y, win.w - side_w - 1.0, win.h - foot_h);
        g.blocked = blocked;

        // ---- categories
        for (i, id) in PageId::ALL.iter().enumerate() {
            let r = Rect::new(win.x + 5.0, win.y + 6.0 + i as f64 * 43.0, side_w - 10.0, 40.0);
            if category(g, &format!("cat.{}", id.name()), r, id.icon(), id.name(), *id == self.page.id()) {
                self.open_category(*id);
            }
        }
        g.fill(Rect::new(win.x + side_w, win.y, 1.0, win.h), 0.0, g.pal.border);

        // ---- the page
        match &mut self.page {
            Page::Icons(p) => p.frame(g, content),
            Page::Look(p) => p.frame(g, content),
            #[cfg(feature = "update")]
            Page::Updates(p) => p.frame(g, content),
        }
        self.sync_changes();

        // ---- OK / Apply / Cancel (:404-436)
        g.fill(Rect::new(win.x + side_w + 1.0, win.bottom() - foot_h, win.w - side_w - 1.0, 1.0), 0.0, g.pal.border);
        let by = win.bottom() - foot_h + 11.0;
        let cancel_x = win.right() - 16.0 - 96.0;
        let apply_x = cancel_x - 8.0 - 96.0;
        let ok_x = apply_x - 8.0 - 96.0;
        let ok = g.button("foot.ok", Rect::new(ok_x, by, 96.0, 30.0), Some("dialog-ok"), "OK", true);
        let apply = g.button("foot.apply", Rect::new(apply_x, by, 96.0, 30.0), Some("dialog-ok-apply"), "Apply", self.apply_enabled);
        let cancel = g.button("foot.cancel", Rect::new(cancel_x, by, 96.0, 30.0), Some("dialog-cancel"), "Cancel", true);
        // Keys.onReturnPressed / onEscapePressed (:480-481): only what no widget took
        let mut key_ok = false;
        let mut key_cancel = false;
        if !blocked && !g.consumed_already() {
            match g.ev {
                Some(Ev::Key(Key::Enter, _)) => {
                    key_ok = true;
                    g.consume();
                }
                Some(Ev::Key(Key::Escape, _)) => {
                    key_cancel = true;
                    g.consume();
                }
                _ => {}
            }
        }
        g.blocked = false;
        if ok || key_ok {
            // acceptAction: apply, then close (the session is saved, nothing to restore)
            if self.apply() {
                self.quit = true;
            }
        } else if apply {
            self.apply();
        } else if cancel || key_cancel {
            self.request_close();
        }

        // ---- dialogs of the page (on top of the page, over the dimmed window)
        if self.prompt.is_none() {
            match &mut self.page {
                Page::Icons(p) => p.modal_frame(g, win),
                Page::Look(p) => p.modal_frame(g, win),
                #[cfg(feature = "update")]
                Page::Updates(p) => p.modal_frame(g, win),
            }
        }
        #[cfg(feature = "update")]
        if let Page::Updates(page) = &self.page && page.launch_started() {
            self.quit = true;
        }
        self.sync_changes();
        g.draw_popups();
        if let Some(target) = self.prompt {
            self.prompt_frame(g, win, target);
        }
    }

    /// `messageDialog` (:382-402)
    fn prompt_frame(&mut self, g: &mut Gui, win: Rect, target: Prompt) {
        let f = g.dialog_frame(win, (440.0, 190.0), "Apply Settings");
        let lines = g.wrap("The current page has unsaved changes. Apply the changes or discard them?", T::NORMAL, f.w - 32.0);
        let lh = g.text_h(T::NORMAL);
        for (i, l) in lines.iter().enumerate() {
            g.text(f.x + 16.0, f.y + 54.0 + i as f64 * lh, l, T::NORMAL);
        }
        let y = f.bottom() - 42.0;
        let cancel_x = f.right() - 16.0 - 96.0;
        let discard_x = cancel_x - 8.0 - 100.0;
        let apply_x = discard_x - 8.0 - 96.0;
        let apply = g.button("prompt.apply", Rect::new(apply_x, y, 96.0, 30.0), Some("dialog-ok-apply"), "Apply", true);
        let discard = g.button("prompt.discard", Rect::new(discard_x, y, 100.0, 30.0), Some("dialog-cancel"), "Discard", true);
        let cancel = g.button("prompt.cancel", Rect::new(cancel_x, y, 96.0, 30.0), Some("dialog-cancel"), "Cancel", true);
        let mut enter = false;
        let mut esc = false;
        if !g.consumed_already() {
            match g.ev {
                Some(Ev::Key(Key::Enter, _)) => {
                    enter = true;
                    g.consume();
                }
                Some(Ev::Key(Key::Escape, _)) => {
                    esc = true;
                    g.consume();
                }
                _ => {}
            }
        }
        let _ = with_alpha;
        let _ = Align::Left;
        if apply || enter {
            // onApplied: applyAction, then discarded(); a refused write goes back to the page, where its error is
            if self.apply() {
                self.discarded(target);
            } else {
                self.prompt = None;
            }
        } else if discard {
            self.discarded(target);
        } else if cancel || esc {
            self.prompt = None;
        }
    }

    /// `onDiscarded` (:392-401)
    fn discarded(&mut self, target: Prompt) {
        self.apply_enabled = false;
        self.prompt = None;
        match target {
            Some(id) => self.open_page(id),
            None => self.quit = true,
        }
    }
}

/// One row of the category list (`ConfigCategoryDelegate`): icon and name, the open page highlighted. True when activated.
fn category(g: &mut Gui, id: &str, r: Rect, icon: &str, name: &str, selected: bool) -> bool {
    let sid = g.id(id);
    g.focusable(sid, true);
    let hit = g.hit(r);
    let mut clicked = false;
    match &g.ev {
        Some(Ev::Down(..)) if hit => {
            g.st.active = Some(sid);
            g.st.focus = Some(sid);
            g.consume();
        }
        Some(Ev::Up(..)) if g.st.active == Some(sid) => {
            clicked = hit;
            g.consume();
        }
        Some(Ev::Key(Key::Enter | Key::Space, _)) if g.focused(sid) => {
            clicked = true;
            g.consume();
        }
        _ => {}
    }
    let pressed = g.pressed(sid) && hit;
    if selected {
        let alpha = if pressed { 0.55 } else { 0.45 };
        g.fill(r, 5.0, with_alpha(g.pal.accent, alpha));
    } else if pressed {
        g.fill(r, 5.0, with_alpha(g.pal.accent, 0.35));
    } else if hit {
        g.fill(r, 5.0, with_alpha(g.pal.accent, 0.15));
    }
    if g.focused(sid) {
        g.stroke(r.inset(2.0), 3.0, g.pal.accent, 2.0);
    }
    g.icon(icon, 24, r.x + 12.0, r.y + (r.h - 24.0) / 2.0, 1.0);
    let label_x = r.x + 12.0 + 24.0 + 10.0;
    g.text_in(Rect::new(label_x, r.y, r.right() - 12.0 - label_x, r.h), name, T::NORMAL, Align::Left);
    clicked
}

/// The settings window in the Wayland client (`wl::run`).
impl super::wl::Content for Shell {
    fn spec(&self) -> super::wl::WindowSpec {
        super::wl::WindowSpec { title: "Configure Sky Panel".to_string(), app_id: super::wl::APP_ID, log_name: "settings" }
    }

    fn palette(&self, theme: &str) -> super::kit::Pal {
        super::kit::Pal::from_theme(theme)
    }

    fn size(&self, bounds: Option<(u32, u32)>) -> (u32, u32) {
        size_rule(bounds)
    }

    fn min_size(&mut self, _: &mut crate::wayland::surfaces::Ui, _: u32) -> Option<(u32, u32)> {
        Some(minimum_window_size())
    }

    fn frame(&mut self, g: &mut Gui, win: Rect) {
        Shell::frame(self, g, win);
    }

    fn request_close(&mut self) {
        Shell::request_close(self);
    }

    fn output_devices(&mut self, devices: &[crate::wayland::output_devices::OutputDevice]) {
        if let Page::Icons(page) = &mut self.page {
            page.set_screens(super::models::screen_entries(devices));
        }
    }

    #[cfg(feature = "update")]
    fn follows(&self) -> Option<(std::path::PathBuf, &'static [&'static str])> {
        // whichever page is open now: the one that shows the builds can be opened later
        super::updates::layout_folder(self.builds.as_ref())
    }

    fn woken(&mut self) {
        match &mut self.page {
            Page::Icons(page) => page.woken(),
            Page::Look(page) => page.woken(),
            #[cfg(feature = "update")]
            Page::Updates(page) => page.woken(),
        }
    }

    fn exit_code(&self) -> Option<i32> {
        self.quit.then_some(0)
    }

    fn shutdown(&mut self) {
        Shell::shutdown(self);
    }
}

#[cfg(all(test, feature = "update"))]
impl Shell {
    pub(super) fn show_updates_for_picture(&mut self, page: UpdatesPage) {
        if let Some(session) = self.page.session() { session.close(); }
        self.page = Page::Updates(Box::new(page));
        self.apply_enabled = false;
        self.seen_runs = 0;
        self.seen_refusals = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::session::system_runner;
    use crate::cli::Outcome;
    use crate::settingswin::input::{Ev, Key, Mods};
    use crate::settingswin::kit::{GuiState, Pal, Pass, id_of};
    use crate::wayland::surfaces::Ui;
    use tiny_skia::Pixmap;

    #[test]
    fn the_window_opens_at_900_by_700_and_fits_small_screens() {
        assert_eq!(size_rule(None), (900, 700));
        assert_eq!(size_rule(Some((2880, 1800))), (900, 700));
        assert_eq!(size_rule(Some((800, 600))), (800, 600));
    }

    #[test]
    fn category_pressed_state_differs_from_hover() {
        let text = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");
        let pal = Pal::from_theme(text);
        let env = |k: &str| std::env::var(k).ok();
        let session = crate::data::sessionconfig::SessionConfig::read(&env);
        let mut ui = Ui::load(&env, text, &session).expect("ui");

        let r = Rect::new(5.0, 6.0, 160.0, 40.0);

        // Hover pass: pointer is inside r, but not down. The row has the focus already: the press gives it the focus, and a focused
        // row has a ring, which alone would tell the two pictures apart whatever the pressed fill does
        let mut pm_hover = Pixmap::new(170, 52).expect("pm");
        let mut gst_hover = GuiState::default();
        gst_hover.focus = Some(id_of("cat.Icons"));
        {
            let mut g = Gui::new(&mut ui, &mut pm_hover, &mut gst_hover, &pal, Pass {
                dpr: 1.0,
                ev: Some(Ev::Move(85.0, 26.0)),
                mods: Mods::default(),
                paint: true,
            });
            category(&mut g, "cat.Icons", r, "preferences-desktop-icons", "Icons", false);
            g.finish();
        }

        // Pressed pass: pointer down on the category
        let mut pm_press = Pixmap::new(170, 52).expect("pm");
        let mut gst_press = GuiState::default();
        {
            let mut g = Gui::new(&mut ui, &mut pm_press, &mut gst_press, &pal, Pass {
                dpr: 1.0,
                ev: Some(Ev::Down(85.0, 26.0)),
                mods: Mods::default(),
                paint: true,
            });
            category(&mut g, "cat.Icons", r, "preferences-desktop-icons", "Icons", false);
            g.finish();
        }

        assert_eq!(gst_hover.focus, gst_press.focus, "both pictures are of a focused row");
        assert_ne!(pm_hover.data(), pm_press.data(), "pressed visual feedback must differ from hover");
    }

    #[test]
    fn prompt_frame_applies_on_enter_key() {
        let mut stand = Stand::new(|_| false);
        stand.type_text();
        stand.shell.request_close();
        assert!(stand.shell.prompt.is_some(), "prompt should be open");

        stand.pass(Some(Ev::Key(Key::Enter, Mods::default())));

        assert!(stand.shell.prompt.is_none(), "prompt should be dismissed on Enter");
        assert!(stand.shell.quit, "shell should quit after Enter applied prompt");
        // Discard answers the two above too, and the typed text is written by then on either answer. Apply alone saves it: the window
        // goes away next, and a session that was not saved undoes its writes then
        assert!(!stand.pending(), "the typed text is written");
        let writes = stand.writes();
        stand.shell.shutdown();
        assert_eq!(stand.writes(), writes, "what Apply wrote stays when the window goes away");
    }

    #[test]
    fn footer_and_prompt_buttons_evaluate_left_to_right_for_tab_order() {
        let text = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");
        let pal = Pal::from_theme(text);
        let env = |k: &str| std::env::var(k).ok();
        let session = crate::data::sessionconfig::SessionConfig::read(&env);
        let mut ui = Ui::load(&env, text, &session).expect("ui");
        let mut pm = Pixmap::new(900, 700).expect("pm");
        let mut gst = GuiState::default();

        let mut shell = Shell::new(Box::new(system_runner));
        shell.apply_enabled = true;

        let win = Rect::new(0.0, 0.0, 900.0, 700.0);
        let mut g = Gui::new(&mut ui, &mut pm, &mut gst, &pal, Pass {
            dpr: 1.0,
            ev: None,
            mods: Mods::default(),
            paint: false,
        });
        shell.frame(&mut g, win);
        g.finish();

        let ok_id = id_of("foot.ok");
        let apply_id = id_of("foot.apply");
        let cancel_id = id_of("foot.cancel");

        let pos_ok = gst.order.iter().position(|&id| id == ok_id).expect("foot.ok in order");
        let pos_apply = gst.order.iter().position(|&id| id == apply_id).expect("foot.apply in order");
        let pos_cancel = gst.order.iter().position(|&id| id == cancel_id).expect("foot.cancel in order");

        assert!(pos_ok < pos_apply, "foot.ok must precede foot.apply in Tab order");
        assert!(pos_apply < pos_cancel, "foot.apply must precede foot.cancel in Tab order");

        shell.request_close();
        assert!(shell.prompt.is_some());

        let mut g2 = Gui::new(&mut ui, &mut pm, &mut gst, &pal, Pass {
            dpr: 1.0,
            ev: None,
            mods: Mods::default(),
            paint: false,
        });
        shell.frame(&mut g2, win);
        g2.finish();

        let p_apply_id = id_of("prompt.apply");
        let p_discard_id = id_of("prompt.discard");
        let p_cancel_id = id_of("prompt.cancel");

        let pos_p_apply = gst.order.iter().position(|&id| id == p_apply_id).expect("prompt.apply in order");
        let pos_p_discard = gst.order.iter().position(|&id| id == p_discard_id).expect("prompt.discard in order");
        let pos_p_cancel = gst.order.iter().position(|&id| id == p_cancel_id).expect("prompt.cancel in order");

        assert!(pos_p_apply < pos_p_discard, "prompt.apply must precede prompt.discard in Tab order");
        assert!(pos_p_discard < pos_p_cancel, "prompt.discard must precede prompt.cancel in Tab order");
    }

    /// Which writes the helper refuses, by their first argument.
    type Refused = fn(&str) -> bool;

    /// A settings window without a screen over one command item.
    struct Stand {
        ui: Ui,
        pal: Pal,
        gst: GuiState,
        shell: Shell,
        /// the commands other than `get` that the helper was given
        writes: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        /// what the helper refuses from now on
        refused: std::sync::Arc<std::sync::Mutex<Refused>>,
    }

    impl Stand {
        fn new(refused: Refused) -> Stand {
            Stand::over(true, refused)
        }

        /// `readable`: the helper answers `get`.
        fn over(readable: bool, refused: Refused) -> Stand {
            let text = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");
            let env = |k: &str| std::env::var(k).ok();
            let session = crate::data::sessionconfig::SessionConfig::read(&env);
            let writes = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let refused = std::sync::Arc::new(std::sync::Mutex::new(refused));
            let (log, refuses) = (writes.clone(), refused.clone());
            let factory = move || {
                let (log, refuses) = (log.clone(), refuses.clone());
                let mut state = serde_json::json!({
                    "items": [{"kind": "command", "id": "one", "color": null, "font": null, "gap": 0, "scale": 1.0, "visible": true}],
                    "look": {},
                });
                // a folder under a file cannot be made: the session's backup is not written anywhere
                Runner::new(std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml/none")), move |cmd: &[String]| {
                    if cmd[0] != "get" {
                        log.lock().expect("log").push(cmd.join(" "));
                    } else if !readable {
                        return Outcome { code: 1, stdout: String::new(), stderr: "unreadable".to_string() };
                    }
                    if cmd[0] == "set" {
                        if refuses.lock().expect("refuses")(&cmd[1]) {
                            return Outcome { code: 1, stdout: String::new(), stderr: "refused".to_string() };
                        }
                        let (path, value) = cmd[1].split_once('=').expect("path=value");
                        state["items"][0][path.rsplit('.').next().expect("a key")] = value.into();
                    }
                    Outcome { code: 0, stdout: state.to_string(), stderr: String::new() }
                })
            };
            let mut stand = Stand {
                ui: Ui::load(&env, text, &session).expect("ui"),
                pal: Pal::from_theme(text),
                gst: GuiState::default(),
                shell: Shell::new(Box::new(factory)),
                writes,
                refused,
            };
            stand.click(260.0, 60.0);
            stand
        }

        fn writes(&self) -> usize {
            self.writes.lock().expect("writes").len()
        }

        fn pass(&mut self, ev: Option<Ev>) {
            let mut pm = Pixmap::new(900, 700).expect("pm");
            let mut g = Gui::new(&mut self.ui, &mut pm, &mut self.gst, &self.pal, Pass { dpr: 1.0, ev, mods: Mods::default(), paint: false });
            self.shell.frame(&mut g, Rect::new(0.0, 0.0, 900.0, 700.0));
            g.finish();
        }

        fn click(&mut self, x: f64, y: f64) {
            self.pass(Some(Ev::Down(x, y)));
            self.pass(Some(Ev::Up(x, y)));
            self.pass(None);
        }

        fn click_ok(&mut self) {
            self.click(628.0, 674.0);
        }

        /// Types into the item's first text field: the widgets get the focus in turn until one of them has text to be written.
        fn type_text(&mut self) {
            for id in self.gst.order.clone() {
                self.gst.focus = Some(id);
                self.pass(None);
                self.pass(Some(Ev::Text("q".to_string())));
                if self.pending() {
                    return;
                }
            }
            panic!("no text field on the page");
        }

        /// Types into every text field of the page: each widget gets the focus in turn, so each field but the last writes on its way.
        fn type_in_every_field(&mut self) {
            for id in self.gst.order.clone() {
                self.gst.focus = Some(id);
                self.pass(None);
                self.pass(Some(Ev::Text("q".to_string())));
            }
        }

        fn pending(&self) -> bool {
            matches!(&self.shell.page, Page::Icons(p) if p.pending_text())
        }

        fn error(&mut self) -> Option<String> {
            self.shell.page.session().and_then(|s| s.error.clone())
        }
    }

    #[test]
    fn ok_closes_the_window_once_the_typed_text_is_written() {
        let mut stand = Stand::new(|_| false);
        stand.type_text();
        stand.click_ok();
        assert!(!stand.pending(), "the text is written");
        assert!(stand.shell.quit);
    }

    #[test]
    fn ok_keeps_the_window_and_the_typed_text_when_the_write_is_refused() {
        let mut stand = Stand::new(|_| true);
        stand.type_text();
        stand.click_ok();
        assert!(!stand.shell.quit, "the window closed over a text that was not written");
        assert!(stand.pending(), "the text stays in its field");
        assert_eq!(stand.error().as_deref(), Some("refused"));
        assert!(stand.shell.apply_enabled, "there is still something to apply");
    }

    #[test]
    fn apply_in_the_question_returns_to_the_page_when_the_write_is_refused() {
        for target in [None, Some(PageId::Look)] {
            let mut stand = Stand::new(|_| true);
            stand.type_text();
            match target {
                None => stand.shell.request_close(),
                Some(id) => stand.shell.open_category(id),
            }
            assert_eq!(stand.shell.prompt, Some(target), "the question is open");
            stand.pass(Some(Ev::Key(Key::Enter, Mods::default())));
            stand.pass(None);
            assert!(!stand.shell.quit, "{target:?}: the window closed over a text that was not written");
            assert_eq!(stand.shell.current(), PageId::Icons, "{target:?}: the page with the text went away");
            assert_eq!(stand.shell.prompt, None, "{target:?}: the page and its error are in sight again");
            assert!(stand.pending(), "{target:?}: the text stays in its field");
            assert_eq!(stand.error().as_deref(), Some("refused"), "{target:?}");
            assert!(stand.shell.apply_enabled, "{target:?}: there is still something to apply");
        }
    }

    /// The number is written, and refused, when the press on OK takes the focus from its box, so OK itself has nothing left to write.
    #[test]
    fn ok_keeps_the_window_when_a_typed_number_is_refused_and_cancel_closes_it() {
        let mut stand = Stand::new(|_| true);
        stand.gst.focus = Some(id_of("icons.gap"));
        stand.pass(None);
        stand.pass(Some(Ev::Text("7".to_string())));
        assert_eq!(stand.error(), None, "nothing is written while the number is typed");
        stand.click_ok();
        assert_eq!(stand.error().as_deref(), Some("refused"));
        assert!(!stand.shell.quit, "the window closed over a number that was not written");
        stand.click(836.0, 674.0);
        assert!(stand.shell.quit, "nothing is left to apply: Cancel closes the window without a question");
    }

    #[test]
    fn ok_closes_a_window_whose_settings_could_not_be_read() {
        let mut stand = Stand::over(false, |_| false);
        assert_eq!(stand.error().as_deref(), Some("unreadable"));
        stand.click_ok();
        assert!(stand.shell.quit, "no write was refused, and the window does not close");
    }

    /// Both texts of the item were refused when they lost the focus; by the time of OK the helper takes the command again, not the click.
    /// OK writes the click first, so the write it ends with is an accepted one.
    #[test]
    fn ok_keeps_the_window_when_the_first_of_its_two_writes_is_refused() {
        let mut stand = Stand::new(|_| true);
        stand.type_in_every_field();
        *stand.refused.lock().expect("refused") = |arg| arg.contains("click");
        let before = stand.writes();
        stand.click_ok();
        let made: Vec<String> = stand.writes.lock().expect("writes")[before..].to_vec();
        assert!(made.len() >= 2 && made[0].contains("click") && made[1].contains("exec"), "OK wrote {made:?}");
        assert_eq!(stand.error(), None, "the write after the refused one was accepted");
        assert!(!stand.shell.quit, "the window closed over a text that was not written");
        assert!(stand.pending(), "the text stays in its field");
    }

    #[test]
    fn ok_after_a_refusal_it_has_answered_closes_the_window() {
        let mut stand = Stand::new(|_| true);
        stand.gst.focus = Some(id_of("icons.gap"));
        stand.pass(None);
        stand.pass(Some(Ev::Text("7".to_string())));
        stand.click_ok();
        assert!(!stand.shell.quit, "the window closed over a number that was not written");
        let writes = stand.writes();
        stand.click_ok();
        assert_eq!(stand.writes(), writes, "the second OK has nothing to write");
        assert!(stand.shell.quit, "nothing was refused since the first OK, and the window does not close");
    }
}
